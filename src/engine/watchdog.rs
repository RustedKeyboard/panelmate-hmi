//! Fail-safe Momentary Pushbutton Watchdog to prevent stuck PLC bits.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::drivers::PlcDriver;
use crate::engine::logger::HmiLogger;
use crate::json::JsonValue;

#[derive(Debug, Clone)]
struct MomentaryHold {
    client_id: String,
    address: String,
    page_id: Option<String>,
    template_id: Option<String>,
    release_value: JsonValue,
    started_at: Instant,
    last_heartbeat: Instant,
}

pub type ForceReleaseCallback = Arc<dyn Fn(&str, &str, &str) + Send + Sync>;

pub struct MomentaryWatchdog {
    driver: Arc<dyn PlcDriver>,
    logger: Arc<HmiLogger>,
    timeout: Duration,
    check_interval: Duration,
    holds: Arc<Mutex<HashMap<(String, String), MomentaryHold>>>,
    running: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
    on_force_release: Option<ForceReleaseCallback>,
}

impl MomentaryWatchdog {
    pub fn new(
        driver: Arc<dyn PlcDriver>,
        logger: Arc<HmiLogger>,
        timeout_ms: u64,
        check_interval_ms: u64,
        on_force_release: Option<ForceReleaseCallback>,
    ) -> Self {
        Self {
            driver,
            logger,
            timeout: Duration::from_millis(timeout_ms),
            check_interval: Duration::from_millis(check_interval_ms),
            holds: Arc::new(Mutex::new(HashMap::new())),
            running: Arc::new(AtomicBool::new(false)),
            worker: Mutex::new(None),
            on_force_release,
        }
    }

    pub fn start(self: &Arc<Self>) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = Arc::clone(self);
        let handle = thread::Builder::new()
            .name("momentary-watchdog".to_string())
            .spawn(move || {
                while me.running.load(Ordering::SeqCst) {
                    thread::sleep(me.check_interval);
                    me.check_timeouts();
                }
            })
            .expect("spawn watchdog thread");
        *self.worker.lock().unwrap() = Some(handle);
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(handle) = self.worker.lock().unwrap().take() {
            let _ = handle.join();
        }
        self.release_all("server_shutdown");
    }

    pub fn press(
        &self,
        client_id: &str,
        address: &str,
        press_value: JsonValue,
        release_value: JsonValue,
        page_id: Option<&str>,
        template_id: Option<&str>,
    ) -> bool {
        let norm_addr = address.trim().to_uppercase();
        let now = Instant::now();
        let val_str = press_value.to_json_string();
        let res = self.driver.write(&norm_addr, &press_value);
        match res {
            Ok(ok) => {
                if ok {
                    let hold = MomentaryHold {
                        client_id: client_id.to_string(),
                        address: norm_addr.clone(),
                        page_id: page_id.map(str::to_string),
                        template_id: template_id.map(str::to_string),
                        release_value,
                        started_at: now,
                        last_heartbeat: now,
                    };
                    self.holds
                        .lock()
                        .unwrap()
                        .insert((client_id.to_string(), norm_addr.clone()), hold);
                }
                self.logger.log_operator_action(
                    client_id,
                    page_id,
                    template_id,
                    "MOMENTARY_PRESS",
                    Some(&norm_addr),
                    Some(&val_str),
                    ok,
                    "hold_started",
                );
                ok
            }
            Err(err) => {
                self.logger.log_operator_action(
                    client_id,
                    page_id,
                    template_id,
                    "MOMENTARY_PRESS",
                    Some(&norm_addr),
                    Some(&val_str),
                    false,
                    &err,
                );
                false
            }
        }
    }

    pub fn heartbeat(&self, client_id: &str, address: &str) -> bool {
        let norm_addr = address.trim().to_uppercase();
        let mut holds = self.holds.lock().unwrap();
        if let Some(h) = holds.get_mut(&(client_id.to_string(), norm_addr)) {
            h.last_heartbeat = Instant::now();
            true
        } else {
            false
        }
    }

    pub fn release(&self, client_id: &str, address: &str, reason: &str) -> bool {
        let norm_addr = address.trim().to_uppercase();
        let hold = self
            .holds
            .lock()
            .unwrap()
            .remove(&(client_id.to_string(), norm_addr.clone()));
        let release_val = hold
            .as_ref()
            .map(|h| h.release_value.clone())
            .unwrap_or(JsonValue::Int(0));
        let page_id = hold.as_ref().and_then(|h| h.page_id.as_deref());
        let tpl_id = hold.as_ref().and_then(|h| h.template_id.as_deref());
        let val_str = release_val.to_json_string();

        let (ok, detail) = match self.driver.write(&norm_addr, &release_val) {
            Ok(ok) => (ok, reason.to_string()),
            Err(err) => (false, format!("{}: {}", reason, err)),
        };

        self.logger.log_operator_action(
            client_id,
            page_id,
            tpl_id,
            "MOMENTARY_RELEASE",
            Some(&norm_addr),
            Some(&val_str),
            ok,
            &detail,
        );
        ok
    }

    pub fn release_client(&self, client_id: &str, reason: &str) -> usize {
        let removed: Vec<MomentaryHold> = {
            let mut holds = self.holds.lock().unwrap();
            let keys: Vec<(String, String)> = holds
                .keys()
                .filter(|(cid, _)| cid == client_id)
                .cloned()
                .collect();
            keys.into_iter().filter_map(|k| holds.remove(&k)).collect()
        };
        let count = removed.len();
        for hold in removed {
            let val_str = hold.release_value.to_json_string();
            let (ok, detail) = match self.driver.write(&hold.address, &hold.release_value) {
                Ok(ok) => (ok, reason.to_string()),
                Err(err) => (false, format!("{}: {}", reason, err)),
            };
            self.logger.log_operator_action(
                &hold.client_id,
                hold.page_id.as_deref(),
                hold.template_id.as_deref(),
                "MOMENTARY_WATCHDOG_RELEASE",
                Some(&hold.address),
                Some(&val_str),
                ok,
                &detail,
            );
        }
        count
    }

    pub fn release_all(&self, reason: &str) -> usize {
        let removed: Vec<MomentaryHold> = {
            let mut holds = self.holds.lock().unwrap();
            holds.drain().map(|(_, v)| v).collect()
        };
        let count = removed.len();
        for hold in removed {
            let val_str = hold.release_value.to_json_string();
            let ok = self
                .driver
                .write(&hold.address, &hold.release_value)
                .unwrap_or(false);
            self.logger.log_operator_action(
                &hold.client_id,
                hold.page_id.as_deref(),
                hold.template_id.as_deref(),
                "MOMENTARY_WATCHDOG_RELEASE",
                Some(&hold.address),
                Some(&val_str),
                ok,
                reason,
            );
        }
        count
    }

    pub fn active_holds(&self) -> Vec<JsonValue> {
        let now = Instant::now();
        let holds = self.holds.lock().unwrap();
        holds
            .values()
            .map(|h| {
                JsonValue::from_pairs([
                    ("client_id", JsonValue::from(h.client_id.as_str())),
                    ("address", JsonValue::from(h.address.as_str())),
                    ("age_ms", JsonValue::Int(now.duration_since(h.started_at).as_millis() as i64)),
                    (
                        "since_heartbeat_ms",
                        JsonValue::Int(now.duration_since(h.last_heartbeat).as_millis() as i64),
                    ),
                ])
            })
            .collect()
    }

    pub fn check_timeouts(&self) -> Vec<String> {
        let now = Instant::now();
        let expired: Vec<MomentaryHold> = {
            let mut holds = self.holds.lock().unwrap();
            let keys: Vec<(String, String)> = holds
                .iter()
                .filter(|(_, h)| now.duration_since(h.last_heartbeat) > self.timeout)
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter().filter_map(|k| holds.remove(&k)).collect()
        };

        let mut released = Vec::new();
        for hold in expired {
            let elapsed_ms = now.duration_since(hold.last_heartbeat).as_millis();
            let base_detail = format!("heartbeat_timeout_{}ms", elapsed_ms);
            let val_str = hold.release_value.to_json_string();
            let (ok, detail) = match self.driver.write(&hold.address, &hold.release_value) {
                Ok(ok) => (ok, base_detail),
                Err(err) => (false, format!("{}: {}", base_detail, err)),
            };
            released.push(hold.address.clone());
            self.logger.log_operator_action(
                &hold.client_id,
                hold.page_id.as_deref(),
                hold.template_id.as_deref(),
                "MOMENTARY_WATCHDOG_TIMEOUT",
                Some(&hold.address),
                Some(&val_str),
                ok,
                &detail,
            );
            if let Some(ref cb) = self.on_force_release {
                cb(&hold.client_id, &hold.address, &detail);
            }
        }
        released
    }
}
