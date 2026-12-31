//! Demand-based PLC polling engine with tag deduplication, global alarm evaluation,
//! Message Library lookup, and multi-client WebSocket snapshot broadcast.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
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
    active_page_id: Option<String>,
    last_reported_page_num: Option<i32>,
    last_plc_page_cmd: Option<i64>,
    last_poll_ms: u64,
}

pub struct DemandPoller {
    project: Arc<ProjectSchema>,
    driver: Arc<dyn PlcDriver>,
    logger: Arc<HmiLogger>,
    poll_interval: Duration,
    reconnect_delay: Duration,
    page_tags: HashMap<String, BTreeSet<String>>,
    alarm_tags: BTreeSet<String>,
    page_change_to_plc: Option<String>,
    page_change_from_plc: Option<String>,
    clients: Mutex<HashMap<String, ClientSub>>,
    state: Mutex<PollerState>,
    running: AtomicBool,
    worker: Mutex<Option<JoinHandle<()>>>,
    wake_lock: Mutex<bool>,
    wake_cond: Condvar,
    poll_lock: Mutex<()>,
}

fn clean_register_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_uppercase())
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

        let page_change_to_plc = clean_register_opt(project.metadata.page_change_to_plc.as_deref());
        let page_change_from_plc =
            clean_register_opt(project.metadata.page_change_from_plc.as_deref());

        Self {
            project,
            driver,
            logger,
            poll_interval: Duration::from_millis(poll_interval_ms.max(20)),
            reconnect_delay: Duration::from_millis(reconnect_delay_ms.max(200)),
            page_tags,
            alarm_tags,
            page_change_to_plc,
            page_change_from_plc,
            clients: Mutex::new(HashMap::new()),
            state: Mutex::new(PollerState {
                latest_values: BTreeMap::new(),
                last_polled_tags: Vec::new(),
                comms_ok: false,
                comms_reason: "Initializing PLC connection...".to_string(),
                prev_comms_ok: None,
                alarm_states,
                last_reconnect_attempt: None,
                active_page_id: None,
                last_reported_page_num: None,
                last_plc_page_cmd: None,
                last_poll_ms: 0,
            }),
            running: AtomicBool::new(false),
            worker: Mutex::new(None),
            wake_lock: Mutex::new(false),
            wake_cond: Condvar::new(),
            poll_lock: Mutex::new(()),
        }
    }

    /// Apply optional config-level overrides for PanelMate Page Change Registers.
    /// Non-empty overrides take precedence over values parsed into `project.json`.
    pub fn with_page_registers(
        mut self,
        to_plc_override: Option<&str>,
        from_plc_override: Option<&str>,
    ) -> Self {
        if let Some(reg) = clean_register_opt(to_plc_override) {
            self.page_change_to_plc = Some(reg);
        }
        if let Some(reg) = clean_register_opt(from_plc_override) {
            self.page_change_from_plc = Some(reg);
        }
        self
    }

    pub fn page_registers(&self) -> (Option<String>, Option<String>) {
        (
            self.page_change_to_plc.clone(),
            self.page_change_from_plc.clone(),
        )
    }

    pub fn last_poll_ms(&self) -> u64 {
        self.state.lock().unwrap().last_poll_ms
    }

    /// Wake the background demand-poller thread immediately without blocking the caller.
    pub fn trigger_poll(&self) {
        let mut pending = self.wake_lock.lock().unwrap();
        *pending = true;
        self.wake_cond.notify_all();
    }

    /// Immediately push the latest cached/evaluated snapshot for `page_id` to one client
    /// without waiting for a new PLC poll round-trip.
    pub fn send_page_snapshot(&self, client_id: &str, page_id: &str) {
        let json_str = self.evaluate_page_snapshot(page_id).to_json_string();
        self.send_to_client(client_id, &json_str);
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
                    let mut remaining = me
                        .poll_interval
                        .saturating_sub(elapsed)
                        .max(Duration::from_millis(20));
                    // Wait on condvar so page switches / actions wake the poller immediately
                    while remaining > Duration::ZERO && me.running.load(Ordering::SeqCst) {
                        let wake = me.wake_lock.lock().unwrap();
                        if *wake {
                            let mut w = wake;
                            *w = false;
                            break;
                        }
                        let step = remaining.min(Duration::from_millis(50));
                        let (mut guard, _) = me.wake_cond.wait_timeout(wake, step).unwrap();
                        if *guard {
                            *guard = false;
                            break;
                        }
                        remaining = remaining.saturating_sub(step);
                    }
                }
            })
            .expect("spawn poller thread");
        *self.worker.lock().unwrap() = Some(handle);
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        self.wake_cond.notify_all();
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
                page_id: valid.clone(),
                send_fn,
            },
        );
        self.state.lock().unwrap().active_page_id = Some(valid);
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
        self.state.lock().unwrap().active_page_id = Some(valid.clone());
        valid
    }

    pub fn client_page(&self, client_id: &str) -> Option<String> {
        self.clients
            .lock()
            .unwrap()
            .get(client_id)
            .map(|s| s.page_id.clone())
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
        if let Some(ref from_reg) = self.page_change_from_plc {
            demand.insert(from_reg.clone());
        }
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
                            let source_plc_addr = tpl
                                .value_expression
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .or_else(|| tpl.tags.first().cloned());
                            let custom_plc_addr = self
                                .project
                                .message_addresses
                                .get(&msg_key)
                                .map(|s| s.trim())
                                .filter(|s| !s.is_empty());
                            let plc_addr = custom_plc_addr
                                .map(JsonValue::from)
                                .or_else(|| {
                                    source_plc_addr.as_deref().map(JsonValue::from)
                                })
                                .unwrap_or(JsonValue::Null);
                            let source_plc_addr_json = source_plc_addr
                                .as_deref()
                                .map(JsonValue::from)
                                .unwrap_or(JsonValue::Null);
                            matched_state = Some(JsonValue::from_pairs([
                                ("index", JsonValue::Int(0)),
                                ("label", JsonValue::from(msg_txt.as_str())),
                                ("message_id", JsonValue::from(msg_key.as_str())),
                                ("plc_address", plc_addr),
                                ("source_plc_address", source_plc_addr_json),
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
            ("poll_ms", JsonValue::Int(st.last_poll_ms as i64)),
            ("templates", JsonValue::Object(templates_out)),
            ("tags", JsonValue::Object(page_tag_subset)),
            ("alarms", JsonValue::Array(Self::active_alarms_json(&st.alarm_states))),
        ])
    }

    fn resolve_active_page_number(&self) -> Option<(String, i32)> {
        let active_id = self
            .state
            .lock()
            .unwrap()
            .active_page_id
            .clone()
            .unwrap_or_else(|| self.default_page_id());
        self.project
            .get_page(&active_id)
            .map(|p| (p.id.clone(), p.number))
    }

    /// Write the currently displayed PanelMate page number to `Page Change Register to PLC`
    /// whenever the page changes (or after a PLC reconnect). Skipped in Read-Only Shadow Mode.
    fn sync_current_page_to_plc(&self) {
        let reg = match &self.page_change_to_plc {
            Some(r) => r,
            None => return,
        };
        if !self.driver.is_connected() || self.driver.is_read_only() {
            return;
        }
        let (page_id, page_num) = match self.resolve_active_page_number() {
            Some(v) => v,
            None => return,
        };
        let needs_write = {
            let st = self.state.lock().unwrap();
            st.last_reported_page_num != Some(page_num)
        };
        if !needs_write {
            return;
        }

        let val = JsonValue::Int(page_num as i64);
        match self.driver.write(reg, &val) {
            Ok(true) => {
                self.state.lock().unwrap().last_reported_page_num = Some(page_num);
                let val_str = page_num.to_string();
                self.logger.log_operator_action(
                    "system",
                    Some(&page_id),
                    None,
                    "REPORT_PAGE",
                    Some(reg),
                    Some(&val_str),
                    true,
                    "page_change_to_plc",
                );
            }
            Ok(false) => {
                eprintln!(
                    "[WARN] Page report write to {} (page {}) returned false; will retry",
                    reg, page_num
                );
            }
            Err(err) => {
                eprintln!(
                    "[WARN] Failed to report current page {} to {}: {}",
                    page_num, reg, err
                );
            }
        }
    }

    /// Check `Page Change Register from PLC` for a new PLC-commanded page number.
    /// Captures the initial value on first read so stale data never hijacks the startup page;
    /// subsequent changes to a valid project page number navigate all connected clients.
    fn check_plc_page_command(&self) {
        let from_reg = match &self.page_change_from_plc {
            Some(r) => r.clone(),
            None => return,
        };
        let cmd_val = {
            let st = self.state.lock().unwrap();
            st.latest_values.get(&from_reg).and_then(|v| v.as_i64())
        };
        let cmd_num = match cmd_val {
            Some(n) => n,
            None => return,
        };

        let target_page = {
            let mut st = self.state.lock().unwrap();
            match st.last_plc_page_cmd {
                None => {
                    st.last_plc_page_cmd = Some(cmd_num);
                    return;
                }
                Some(prev) if prev == cmd_num => return,
                Some(_) => {
                    st.last_plc_page_cmd = Some(cmd_num);
                    self.project
                        .pages
                        .iter()
                        .find(|p| p.number == cmd_num as i32)
                        .map(|p| (p.id.clone(), p.number))
                }
            }
        };

        if let Some((target_id, target_num)) = target_page {
            {
                let mut clients = self.clients.lock().unwrap();
                for sub in clients.values_mut() {
                    sub.page_id = target_id.clone();
                }
            }
            {
                let mut st = self.state.lock().unwrap();
                st.active_page_id = Some(target_id.clone());
            }
            let nav_msg = JsonValue::from_pairs([
                ("type", JsonValue::from("navigate")),
                ("page_id", JsonValue::String(target_id.clone())),
            ])
            .to_json_string();
            self.broadcast_raw(&nav_msg);
            let num_str = target_num.to_string();
            self.logger.log_operator_action(
                "plc",
                Some(&target_id),
                None,
                "PLC_PAGE_CHANGE",
                Some(&from_reg),
                Some(&num_str),
                true,
                "page_change_from_plc",
            );
            // Echo the new page back to `page_change_to_plc` and fetch its tags immediately
            self.sync_current_page_to_plc();
            self.trigger_poll();
        }
    }

    pub fn poll_once(&self) {
        let _poll_guard = self.poll_lock.lock().unwrap();
        // Attempt reconnect when disconnected
        if !self.driver.is_connected() {
            let should_try = {
                let mut st = self.state.lock().unwrap();
                st.last_reported_page_num = None;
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

        // Report active page number to PLC before polling page tags so PLC page-dependent logic updates first
        self.sync_current_page_to_plc();

        let demand_tags = self.compute_demand_tags();
        {
            self.state.lock().unwrap().last_polled_tags = demand_tags.clone();
        }

        let read_t0 = Instant::now();
        let values = if demand_tags.is_empty() {
            BTreeMap::new()
        } else {
            match self.driver.read(&demand_tags) {
                Ok(map) => map,
                Err(err) => {
                    self.state.lock().unwrap().last_reported_page_num = None;
                    self.record_comms_state(false, &err);
                    self.broadcast_all();
                    return;
                }
            }
        };
        let poll_ms = read_t0.elapsed().as_millis() as u64;

        let alarm_events = {
            let mut st = self.state.lock().unwrap();
            st.last_poll_ms = poll_ms;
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

        self.check_plc_page_command();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::converter::schema::{PageDef, ProjectMetadata};
    use crate::drivers::mock::MockDriver;
    use std::path::PathBuf;

    #[test]
    fn trigger_poll_wakes_worker_and_sends_snapshot_without_blocking() {
        let project = Arc::new(ProjectSchema {
            schema_version: "1.0".to_string(),
            metadata: ProjectMetadata {
                name: "Test".to_string(),
                default_page_id: "page_1".to_string(),
                ..Default::default()
            },
            pages: vec![PageDef {
                id: "page_1".to_string(),
                number: 1,
                title: "Main".to_string(),
                layout_mode: "pixel".to_string(),
                canvas_width: 640,
                canvas_height: 464,
                grid_cols: 12,
                grid_rows: 8,
                background_color: "#081b4d".to_string(),
                primitives: vec![],
                templates: vec![],
            }],
            alarms: vec![],
            messages: BTreeMap::new(),
            message_styles: BTreeMap::new(),
            message_addresses: BTreeMap::new(),
        });
        let driver: Arc<dyn PlcDriver> = Arc::new(MockDriver::new(false, true));
        driver.connect().unwrap();

        let log_path: PathBuf = std::env::temp_dir().join(format!(
            "pm_poller_test_{}.jsonl",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&log_path);
        let logger = Arc::new(HmiLogger::new(&log_path));

        // Use a long 5000ms poll interval so we prove trigger_poll() wakes the thread early
        let poller = Arc::new(DemandPoller::new(project, driver, logger, 5000, 1000));
        let received = Arc::new(Mutex::new(Vec::<String>::new()));
        let recv_cb = Arc::clone(&received);
        poller.register_client(
            "c1",
            "page_1",
            Arc::new(move |msg: &str| {
                recv_cb.lock().unwrap().push(msg.to_string());
                true
            }),
        );

        // Immediate cached snapshot arrives synchronously without running a PLC read
        poller.send_page_snapshot("c1", "page_1");
        assert_eq!(received.lock().unwrap().len(), 1);

        poller.start();
        // Wait briefly for initial poll_once broadcast, then clear and test trigger_poll wakeup
        thread::sleep(Duration::from_millis(80));
        received.lock().unwrap().clear();

        let t0 = Instant::now();
        poller.trigger_poll();
        while received.lock().unwrap().is_empty() && t0.elapsed() < Duration::from_millis(800) {
            thread::sleep(Duration::from_millis(10));
        }
        let wake_elapsed = t0.elapsed();
        poller.stop();
        let _ = std::fs::remove_file(&log_path);

        assert!(
            !received.lock().unwrap().is_empty(),
            "trigger_poll() should wake poller well before 5000ms interval"
        );
        assert!(
            wake_elapsed < Duration::from_millis(800),
            "poller wakeup took too long: {:?}",
            wake_elapsed
        );
    }

    fn make_two_page_project(
        to_plc: Option<&str>,
        from_plc: Option<&str>,
    ) -> Arc<ProjectSchema> {
        Arc::new(ProjectSchema {
            schema_version: "1.0".to_string(),
            metadata: ProjectMetadata {
                name: "PageRegTest".to_string(),
                default_page_id: "page_0".to_string(),
                page_change_to_plc: to_plc.map(str::to_string),
                page_change_from_plc: from_plc.map(str::to_string),
                ..Default::default()
            },
            pages: vec![
                PageDef {
                    id: "page_0".to_string(),
                    number: 0,
                    title: "Main Menu".to_string(),
                    layout_mode: "pixel".to_string(),
                    canvas_width: 640,
                    canvas_height: 464,
                    grid_cols: 12,
                    grid_rows: 8,
                    background_color: "#081b4d".to_string(),
                    primitives: vec![],
                    templates: vec![],
                },
                PageDef {
                    id: "page_12".to_string(),
                    number: 12,
                    title: "Spiral Overlay".to_string(),
                    layout_mode: "pixel".to_string(),
                    canvas_width: 640,
                    canvas_height: 464,
                    grid_cols: 12,
                    grid_rows: 8,
                    background_color: "#081b4d".to_string(),
                    primitives: vec![],
                    templates: vec![],
                },
            ],
            alarms: vec![],
            messages: BTreeMap::new(),
            message_styles: BTreeMap::new(),
            message_addresses: BTreeMap::new(),
        })
    }

    #[test]
    fn reports_current_page_to_plc_and_respects_read_only() {
        let project = make_two_page_project(Some("N452:0"), None);
        let driver = Arc::new(MockDriver::new(false, false));
        driver.connect().unwrap();
        // Seed register with sentinel 99 so we prove page 0 is actively written
        driver.write("N452:0", &JsonValue::Int(99)).unwrap();

        let log_path = std::env::temp_dir().join(format!(
            "pm_page_report_test_{}.jsonl",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&log_path);
        let logger = Arc::new(HmiLogger::new(&log_path));

        let drv_trait: Arc<dyn PlcDriver> = driver.clone();
        let poller = DemandPoller::new(project, drv_trait, logger, 200, 1000);
        poller.register_client("c1", "page_0", Arc::new(|_| true));

        // Startup poll writes page 0
        poller.poll_once();
        let val = driver.read(&["N452:0".to_string()]).unwrap();
        assert_eq!(val.get("N452:0").and_then(|v| v.as_i64()), Some(0));

        // Page switch to page_12 writes 12
        poller.set_client_page("c1", "page_12");
        poller.poll_once();
        let val = driver.read(&["N452:0".to_string()]).unwrap();
        assert_eq!(val.get("N452:0").and_then(|v| v.as_i64()), Some(12));

        // Reconnect clears reported cache and re-writes active page 12
        driver.write("N452:0", &JsonValue::Int(77)).unwrap();
        driver.disconnect();
        poller.poll_once(); // reconnects and re-writes 12
        let val = driver.read(&["N452:0".to_string()]).unwrap();
        assert_eq!(val.get("N452:0").and_then(|v| v.as_i64()), Some(12));

        // Read-only mode blocks page report writes without failing poll
        driver.set_read_only(true);
        poller.set_client_page("c1", "page_0");
        poller.poll_once();
        let val = driver.read(&["N452:0".to_string()]).unwrap();
        assert_eq!(val.get("N452:0").and_then(|v| v.as_i64()), Some(12));

        let _ = std::fs::remove_file(&log_path);
    }

    #[test]
    fn navigates_clients_when_page_change_from_plc_changes() {
        let project = make_two_page_project(Some("N452:0"), Some("N453:0"));
        let driver = Arc::new(MockDriver::new(false, false));
        driver.connect().unwrap();
        // Pre-populate stale value 12 before startup to prove baseline capture does not hijack startup page 0
        driver.write("N453:0", &JsonValue::Int(12)).unwrap();

        let log_path = std::env::temp_dir().join(format!(
            "pm_page_from_plc_test_{}.jsonl",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&log_path);
        let logger = Arc::new(HmiLogger::new(&log_path));

        let drv_trait: Arc<dyn PlcDriver> = driver.clone();
        let poller = DemandPoller::new(project, drv_trait, logger, 200, 1000);
        let received = Arc::new(Mutex::new(Vec::<String>::new()));
        let recv_cb = Arc::clone(&received);
        poller.register_client(
            "c1",
            "page_0",
            Arc::new(move |msg: &str| {
                recv_cb.lock().unwrap().push(msg.to_string());
                true
            }),
        );

        // First poll captures baseline 12 without navigating away from page_0
        poller.poll_once();
        assert_eq!(poller.client_page("c1").as_deref(), Some("page_0"));

        // PLC changes N453:0 to 0 then 12 -> HMI navigates to page_12 and echoes 12 to N452:0
        driver.write("N453:0", &JsonValue::Int(0)).unwrap();
        poller.poll_once();
        received.lock().unwrap().clear();

        driver.write("N453:0", &JsonValue::Int(12)).unwrap();
        poller.poll_once();
        assert_eq!(poller.client_page("c1").as_deref(), Some("page_12"));
        assert!(
            received
                .lock()
                .unwrap()
                .iter()
                .any(|m| m.contains(r#""type":"navigate""#) && m.contains(r#""page_id":"page_12""#)),
            "expected navigate broadcast to page_12"
        );
        let echoed = driver.read(&["N452:0".to_string()]).unwrap();
        assert_eq!(echoed.get("N452:0").and_then(|v| v.as_i64()), Some(12));

        let _ = std::fs::remove_file(&log_path);
    }

    #[test]
    fn message_display_snapshot_includes_message_id_and_plc_address() {
        use crate::converter::schema::TemplateDef;
        let mut messages = BTreeMap::new();
        messages.insert("10".to_string(), "Master E-Stop Not Reset".to_string());
        messages.insert("11".to_string(), "Safety Mat Tripped".to_string());
        let mut message_addresses = BTreeMap::new();
        message_addresses.insert("10".to_string(), "B353/223".to_string());
        let mut opts = BTreeMap::new();
        opts.insert("message_display".to_string(), JsonValue::Bool(true));

        let project = Arc::new(ProjectSchema {
            schema_version: "1.0".to_string(),
            metadata: ProjectMetadata {
                name: "AlarmAddrTest".to_string(),
                default_page_id: "page_32".to_string(),
                ..Default::default()
            },
            messages,
            message_styles: BTreeMap::new(),
            message_addresses,
            alarms: vec![],
            pages: vec![PageDef {
                id: "page_32".to_string(),
                number: 32,
                title: "Alarm Screen".to_string(),
                layout_mode: "pixel".to_string(),
                templates: vec![
                    TemplateDef {
                        id: "row_1".to_string(),
                        tpl_type: "indicator".to_string(),
                        name: "Alarm Row 1".to_string(),
                        x: 4,
                        y: 20,
                        w: 592,
                        h: 16,
                        z_index: 1,
                        tags: vec!["N453:60".to_string()],
                        value_expression: Some("N453:60+10".to_string()),
                        states: vec![],
                        action: None,
                        options: opts.clone(),
                    },
                    TemplateDef {
                        id: "row_2".to_string(),
                        tpl_type: "indicator".to_string(),
                        name: "Alarm Row 2".to_string(),
                        x: 4,
                        y: 40,
                        w: 592,
                        h: 16,
                        z_index: 2,
                        tags: vec!["N453:61".to_string()],
                        value_expression: Some("N453:61+10".to_string()),
                        states: vec![],
                        action: None,
                        options: opts,
                    },
                ],
                ..Default::default()
            }],
        });

        let driver = Arc::new(MockDriver::new(false, false));
        driver.connect().unwrap();
        driver.write("N453:60", &JsonValue::Int(0)).unwrap(); // 0 + 10 = 10 -> has B353/223
        driver.write("N453:61", &JsonValue::Int(1)).unwrap(); // 1 + 10 = 11 -> no addr

        let log_path = std::env::temp_dir().join(format!(
            "pm_msg_addr_test_{}.jsonl",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&log_path);
        let logger = Arc::new(HmiLogger::new(&log_path));
        let drv_trait: Arc<dyn PlcDriver> = driver.clone();
        let poller = DemandPoller::new(project, drv_trait, logger, 200, 1000);
        poller.register_client("c1", "page_32", Arc::new(|_| true));
        poller.poll_once();

        let snap = poller.evaluate_page_snapshot("page_32");
        let r1 = snap.get("templates").unwrap().get("row_1").unwrap().get("state").unwrap();
        assert_eq!(r1.get_str("label"), Some("Master E-Stop Not Reset"));
        assert_eq!(r1.get_str("message_id"), Some("10"));
        assert_eq!(r1.get_str("plc_address"), Some("B353/223"));
        assert_eq!(r1.get_str("source_plc_address"), Some("N453:60+10"));

        let r2 = snap.get("templates").unwrap().get("row_2").unwrap().get("state").unwrap();
        assert_eq!(r2.get_str("label"), Some("Safety Mat Tripped"));
        assert_eq!(r2.get_str("message_id"), Some("11"));
        assert_eq!(r2.get_str("plc_address"), Some("N453:61+10"));
        assert_eq!(r2.get_str("source_plc_address"), Some("N453:61+10"));

        let _ = std::fs::remove_file(&log_path);
    }
}
