//! Demand-based PLC polling engine with tag deduplication, global alarm evaluation,
//! Message Library lookup, and multi-client WebSocket snapshot broadcast.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::converter::report_parser::format_unix_iso;
use crate::converter::schema::ProjectSchema;
use crate::drivers::PlcDriver;
use crate::engine::evaluator::{evaluate_expression, evaluate_states, extract_tags};
use crate::engine::logger::HmiLogger;
use crate::json::JsonValue;

pub type ClientSendFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;

struct ClientSub {
    client_id: String,
    page_id: String,
    send_fn: ClientSendFn,
}

#[derive(Debug, Clone)]
struct ActiveAlarmState {
    alarm_id: String,
    code: i32,
    priority: String,
    text: String,
    active: bool,
    acknowledged: bool,
    activated_at: Option<String>,
    acknowledged_at: Option<String>,
    acknowledged_by: Option<String>,
}

struct PollerState {
    latest_values: BTreeMap<String, JsonValue>,
    last_polled_tags: Vec<String>,
    comms_ok: bool,
    comms_reason: String,
    prev_comms_ok: Option<bool>,
    alarm_states: BTreeMap<String, ActiveAlarmState>,
    last_reconnect_attempt: Option<Instant>,
}

pub struct DemandPoller {
    project: Arc<ProjectSchema>,
    driver: Arc<dyn PlcDriver>,
    logger: Arc<HmiLogger>,
    poll_interval: Duration,
    reconnect_delay: Duration,
    page_tags: HashMap<String, BTreeSet<String>>,
    alarm_tags: BTreeSet<String>,
    clients: Mutex<HashMap<String, ClientSub>>,
    state: Mutex<PollerState>,
    running: AtomicBool,
    worker: Mutex<Option<JoinHandle<()>>>,
}

fn utc_now_ms() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let base = format_unix_iso(dur.as_secs());
    let ms = dur.subsec_millis();
    base.replacen("+00:00", &format!(".{:03}+00:00", ms), 1)
}

impl DemandPoller {
    pub fn new(
        project: Arc<ProjectSchema>,
        driver: Arc<dyn PlcDriver>,
        logger: Arc<HmiLogger>,
        poll_interval_ms: u64,
        reconnect_delay_ms: u64,
    ) -> Self {
        let mut alarm_tags = BTreeSet::new();
        let mut alarm_states = BTreeMap::new();
        for alarm in &project.alarms {
            for t in &alarm.tags {
                alarm_tags.insert(t.to_uppercase());
            }
            for t in extract_tags(&alarm.expression) {
                alarm_tags.insert(t);
            }
            alarm_states.insert(
                alarm.id.clone(),
                ActiveAlarmState {
                    alarm_id: alarm.id.clone(),
                    code: alarm.code,
                    priority: alarm.priority.clone(),
                    text: project.resolve_message(alarm.message_id.as_deref(), &alarm.text),
                    active: false,
                    acknowledged: false,
                    activated_at: None,
                    acknowledged_at: None,
                    acknowledged_by: None,
                },
            );
        }

        let mut page_tags = HashMap::new();
        for page in &project.pages {
            let mut tags = BTreeSet::new();
            for tpl in &page.templates {
                for t in &tpl.tags {
                    tags.insert(t.to_uppercase());
                }
                if let Some(ref expr) = tpl.value_expression {
                    for t in extract_tags(expr) {
                        tags.insert(t);
                    }
                }
                if let Some(sec_expr) = tpl
                    .options
                    .get("secondary_value_expression")
                    .and_then(|v| v.as_str())
                {
                    for t in extract_tags(sec_expr) {
                        tags.insert(t);
                    }
                }
                for st in &tpl.states {
                    for t in extract_tags(&st.expression) {
                        tags.insert(t);
                    }
                }
                if let Some(ref act) = tpl.action {
                    if act.action_type.eq_ignore_ascii_case("TOGGLE") {
                        if let Some(ref addr) = act.address {
                            tags.insert(addr.to_uppercase());
                        }
                    }
                }
            }
            page_tags.insert(page.id.clone(), tags);
        }

        Self {
            project,
            driver,
            logger,
            poll_interval: Duration::from_millis(poll_interval_ms.max(20)),
            reconnect_delay: Duration::from_millis(reconnect_delay_ms.max(200)),
            page_tags,
            alarm_tags,
            clients: Mutex::new(HashMap::new()),
            state: Mutex::new(PollerState {
                latest_values: BTreeMap::new(),
                last_polled_tags: Vec::new(),
                comms_ok: false,
                comms_reason: "Initializing PLC connection...".to_string(),
                prev_comms_ok: None,
                alarm_states,
                last_reconnect_attempt: None,
            }),
            running: AtomicBool::new(false),
            worker: Mutex::new(None),
        }
    }

    pub fn start(self: &Arc<Self>) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = Arc::clone(self);
        let handle = thread::Builder::new()
            .name("demand-poller".to_string())
            .spawn(move || {
                while me.running.load(Ordering::SeqCst) {
                    let t0 = Instant::now();
                    me.poll_once();
                    let elapsed = t0.elapsed();
                    let sleep_for = me
                        .poll_interval
                        .saturating_sub(elapsed)
                        .max(Duration::from_millis(20));
                    // Sleep in small increments so stop() exits rapidly
                    let mut slept = Duration::ZERO;
                    while slept < sleep_for && me.running.load(Ordering::SeqCst) {
                        let step = (sleep_for - slept).min(Duration::from_millis(50));
                        thread::sleep(step);
                        slept += step;
                    }
                }
            })
            .expect("spawn poller thread");
        *self.worker.lock().unwrap() = Some(handle);
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(handle) = self.worker.lock().unwrap().take() {
            let _ = handle.join();
        }
    }

    fn default_page_id(&self) -> String {
        if !self.project.metadata.default_page_id.is_empty()
            && self
                .project
                .get_page(&self.project.metadata.default_page_id)
                .is_some()
        {
            return self.project.metadata.default_page_id.clone();
        }
        self.project
            .pages
            .first()
            .map(|p| p.id.clone())
            .unwrap_or_default()
    }

    pub fn register_client(&self, client_id: &str, page_id: &str, send_fn: ClientSendFn) {
        let valid = if self.project.get_page(page_id).is_some() {
            page_id.to_string()
        } else {
            self.default_page_id()
        };
        self.clients.lock().unwrap().insert(
            client_id.to_string(),
            ClientSub {
                client_id: client_id.to_string(),
                page_id: valid,
                send_fn,
            },
        );
    }

    pub fn set_client_page(&self, client_id: &str, page_id: &str) -> String {
        let valid = if self.project.get_page(page_id).is_some() {
            page_id.to_string()
        } else {
            self.default_page_id()
        };
        if let Some(sub) = self.clients.lock().unwrap().get_mut(client_id) {
            sub.page_id = valid.clone();
        }
        valid
    }

    pub fn unregister_client(&self, client_id: &str) {
        self.clients.lock().unwrap().remove(client_id);
    }

    pub fn connected_client_count(&self) -> usize {
        self.clients.lock().unwrap().len()
    }

    pub fn broadcast_raw(&self, payload_json: &str) {
        let subs: Vec<ClientSendFn> = self
            .clients
            .lock()
            .unwrap()
            .values()
            .map(|s| Arc::clone(&s.send_fn))
            .collect();
        for send in subs {
            let _ = send(payload_json);
        }
    }

    pub fn send_to_client(&self, client_id: &str, payload_json: &str) {
        let send = self
            .clients
            .lock()
            .unwrap()
            .get(client_id)
            .map(|s| Arc::clone(&s.send_fn));
        if let Some(f) = send {
            let _ = f(payload_json);
        }
    }

    pub fn latest_value(&self, addr: &str) -> Option<JsonValue> {
        self.state
            .lock()
            .unwrap()
            .latest_values
            .get(&addr.to_uppercase())
            .cloned()
    }

    pub fn comms_snapshot(&self) -> (bool, String, Vec<String>, usize) {
        let st = self.state.lock().unwrap();
        let active_alarms = st.alarm_states.values().filter(|a| a.active).count();
        (
            st.comms_ok,
            st.comms_reason.clone(),
            st.last_polled_tags.clone(),
            active_alarms,
        )
    }

    pub fn compute_demand_tags(&self) -> Vec<String> {
        let viewed_pages: Vec<String> = self
            .clients
            .lock()
            .unwrap()
            .values()
            .map(|s| s.page_id.clone())
            .collect();
        let mut demand = self.alarm_tags.clone();
        for pid in viewed_pages {
            if let Some(set) = self.page_tags.get(&pid) {
                for t in set {
                    demand.insert(t.clone());
                }
            }
        }
        demand.into_iter().collect()
    }

    pub fn acknowledge_alarm(&self, alarm_id: Option<&str>, operator: &str) -> usize {
        let mut count = 0usize;
        let now = utc_now_ms();
        let mut logged: Vec<(String, i32, String, String)> = Vec::new();
        {
            let mut st = self.state.lock().unwrap();
            for (id, alarm) in st.alarm_states.iter_mut() {
                if let Some(target) = alarm_id {
                    if id != target {
                        continue;
                    }
                }
                if alarm.active && !alarm.acknowledged {
                    alarm.acknowledged = true;
                    alarm.acknowledged_at = Some(now.clone());
                    alarm.acknowledged_by = Some(operator.to_string());
                    count += 1;
                    logged.push((
                        alarm.alarm_id.clone(),
                        alarm.code,
                        alarm.priority.clone(),
                        alarm.text.clone(),
                    ));
                }
            }
        }
        for (aid, code, prio, txt) in logged {
            self.logger
                .log_alarm(&aid, code, &prio, &txt, "ACKNOWLEDGED", Some(operator));
        }
        count
    }

    fn active_alarms_json(alarm_states: &BTreeMap<String, ActiveAlarmState>) -> Vec<JsonValue> {
        let mut active: Vec<&ActiveAlarmState> =
            alarm_states.values().filter(|a| a.active).collect();
        active.sort_by_key(|a| {
            let p = match a.priority.as_str() {
                "critical" => 0,
                "high" => 1,
                "medium" => 2,
                "low" => 3,
                _ => 9,
            };
            (p, a.code)
        });
        active
            .into_iter()
            .map(|a| {
                JsonValue::from_pairs([
                    ("id", JsonValue::from(a.alarm_id.as_str())),
                    ("code", JsonValue::Int(a.code as i64)),
                    ("priority", JsonValue::from(a.priority.as_str())),
                    ("text", JsonValue::from(a.text.as_str())),
                    ("active", JsonValue::Bool(a.active)),
                    ("acknowledged", JsonValue::Bool(a.acknowledged)),
                    (
                        "activated_at",
                        a.activated_at
                            .as_deref()
                            .map(JsonValue::from)
                            .unwrap_or(JsonValue::Null),
                    ),
                    (
                        "acknowledged_at",
                        a.acknowledged_at
                            .as_deref()
                            .map(JsonValue::from)
                            .unwrap_or(JsonValue::Null),
                    ),
                ])
            })
            .collect()
    }

    pub fn evaluate_page_snapshot(&self, page_id: &str) -> JsonValue {
        let st = self.state.lock().unwrap();
        let mut templates_out = BTreeMap::new();

        if let Some(page) = self.project.get_page(page_id) {
            for tpl in &page.templates {
                let mut matched_state =
                    evaluate_states(&tpl.states, &st.latest_values, &self.project.messages);
                let value: JsonValue = if let Some(ref expr) = tpl.value_expression {
                    evaluate_expression(expr, &st.latest_values)
                        .map(|v| v.to_json())
                        .unwrap_or(JsonValue::Null)
                } else if let Some(first_tag) = tpl.tags.first() {
                    st.latest_values
                        .get(&first_tag.to_uppercase())
                        .cloned()
                        .unwrap_or(JsonValue::Null)
                } else {
                    JsonValue::Null
                };

                let secondary_value: JsonValue = tpl
                    .options
                    .get("secondary_value_expression")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|expr| {
                        evaluate_expression(expr, &st.latest_values)
                            .map(|v| v.to_json())
                            .unwrap_or(JsonValue::Null)
                    })
                    .unwrap_or(JsonValue::Null);

                if tpl
                    .options
                    .get("message_display")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    if let Some(msg_num) = value.as_i64() {
                        let msg_key = msg_num.to_string();
                        if let Some(msg_txt) = self.project.messages.get(&msg_key) {
                            let style = self.project.message_styles.get(&msg_key);
                            let fg = style
                                .and_then(|s| s.get("fg"))
                                .map(String::as_str)
                                .unwrap_or("#f1f5f9");
                            let bg = style
                                .and_then(|s| s.get("bg"))
                                .map(String::as_str)
                                .unwrap_or("#0f172a");
                            matched_state = Some(JsonValue::from_pairs([
                                ("index", JsonValue::Int(0)),
                                ("label", JsonValue::from(msg_txt.as_str())),
                                ("fg", JsonValue::from(fg)),
                                ("bg", JsonValue::from(bg)),
                                ("blink", JsonValue::Bool(false)),
                                (
                                    "expression",
                                    JsonValue::from(
                                        tpl.value_expression.as_deref().unwrap_or(""),
                                    ),
                                ),
                            ]));
                        }
                    }
                }

                templates_out.insert(
                    tpl.id.clone(),
                    JsonValue::from_pairs([
                        ("state", matched_state.unwrap_or(JsonValue::Null)),
                        ("value", value),
                        ("secondary_value", secondary_value),
                    ]),
                );
            }
        }

        let mut page_tag_subset = BTreeMap::new();
        if let Some(tag_set) = self.page_tags.get(page_id) {
            for t in tag_set {
                if let Some(val) = st.latest_values.get(t) {
                    page_tag_subset.insert(t.clone(), val.clone());
                }
            }
        }

        JsonValue::from_pairs([
            ("type", JsonValue::from("state_update")),
            ("timestamp", JsonValue::String(utc_now_ms())),
            ("page_id", JsonValue::from(page_id)),
            (
                "comms",
                JsonValue::from_pairs([
                    ("connected", JsonValue::Bool(st.comms_ok)),
                    ("driver", JsonValue::from(self.driver.driver_name())),
                    ("reason", JsonValue::from(st.comms_reason.as_str())),
                ]),
            ),
            ("polled_tag_count", JsonValue::Int(st.last_polled_tags.len() as i64)),
            ("templates", JsonValue::Object(templates_out)),
            ("tags", JsonValue::Object(page_tag_subset)),
            ("alarms", JsonValue::Array(Self::active_alarms_json(&st.alarm_states))),
        ])
    }

    pub fn poll_once(&self) {
        // Attempt reconnect when disconnected
        if !self.driver.is_connected() {
            let should_try = {
                let mut st = self.state.lock().unwrap();
                let due = match st.last_reconnect_attempt {
                    None => true,
                    Some(prev) => prev.elapsed() >= self.reconnect_delay,
                };
                if due {
                    st.last_reconnect_attempt = Some(Instant::now());
                }
                due
            };
            if should_try {
                if let Err(err) = self.driver.connect() {
                    self.record_comms_state(false, &err);
                    self.broadcast_all();
                    return;
                }
            }
        }

        if !self.driver.is_connected() {
            let reason = self
                .driver
                .last_error()
                .unwrap_or_else(|| format!("PLC driver '{}' disconnected", self.driver.driver_name()));
            self.record_comms_state(false, &reason);
            self.broadcast_all();
            return;
        }

        let demand_tags = self.compute_demand_tags();
        {
            self.state.lock().unwrap().last_polled_tags = demand_tags.clone();
        }

        let values = if demand_tags.is_empty() {
            BTreeMap::new()
        } else {
            match self.driver.read(&demand_tags) {
                Ok(map) => map,
                Err(err) => {
                    self.record_comms_state(false, &err);
                    self.broadcast_all();
                    return;
                }
            }
        };

        let alarm_events = {
            let mut st = self.state.lock().unwrap();
            for (k, v) in values {
                st.latest_values.insert(k.to_uppercase(), v);
            }
            let now = utc_now_ms();
            let mut events: Vec<(String, i32, String, String, &'static str)> = Vec::new();
            let latest_ref = st.latest_values.clone();
            for alarm in &self.project.alarms {
                let is_active = evaluate_expression(&alarm.expression, &latest_ref)
                    .map(|v| v.as_bool())
                    .unwrap_or(false);
                if let Some(ast) = st.alarm_states.get_mut(&alarm.id) {
                    if is_active && !ast.active {
                        ast.active = true;
                        ast.acknowledged = false;
                        ast.activated_at = Some(now.clone());
                        ast.acknowledged_at = None;
                        ast.acknowledged_by = None;
                        events.push((
                            ast.alarm_id.clone(),
                            ast.code,
                            ast.priority.clone(),
                            ast.text.clone(),
                            "ACTIVE",
                        ));
                    } else if !is_active && ast.active {
                        ast.active = false;
                        ast.acknowledged = false;
                        events.push((
                            ast.alarm_id.clone(),
                            ast.code,
                            ast.priority.clone(),
                            ast.text.clone(),
                            "CLEARED",
                        ));
                    }
                }
            }
            events
        };

        for (aid, code, prio, txt, ev) in alarm_events {
            self.logger.log_alarm(&aid, code, &prio, &txt, ev, None);
        }

        self.record_comms_state(true, "OK");
        self.broadcast_all();
    }

    fn record_comms_state(&self, connected: bool, reason: &str) {
        let should_log = {
            let mut st = self.state.lock().unwrap();
            st.comms_ok = connected;
            st.comms_reason = reason.to_string();
            if st.prev_comms_ok != Some(connected) {
                st.prev_comms_ok = Some(connected);
                true
            } else {
                false
            }
        };
        if should_log {
            let event = if connected { "CONNECTED" } else { "DISCONNECTED" };
            self.logger
                .log_comms_event(self.driver.driver_name(), event, reason);
        }
    }

    fn broadcast_all(&self) {
        let subs: Vec<(String, String, ClientSendFn)> = self
            .clients
            .lock()
            .unwrap()
            .values()
            .map(|s| (s.client_id.clone(), s.page_id.clone(), Arc::clone(&s.send_fn)))
            .collect();
        if subs.is_empty() {
            return;
        }
        let mut snapshots: HashMap<String, String> = HashMap::new();
        let mut dead: Vec<String> = Vec::new();
        for (cid, pid, send_fn) in subs {
            let json_str = snapshots
                .entry(pid.clone())
                .or_insert_with(|| self.evaluate_page_snapshot(&pid).to_json_string());
            if !send_fn(json_str) {
                dead.push(cid);
            }
        }
        if !dead.is_empty() {
            let mut clients = self.clients.lock().unwrap();
            for cid in dead {
                clients.remove(&cid);
            }
        }
    }
}
