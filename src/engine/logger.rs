//! Thread-safe local audit logger (append-only JSONL + fast in-memory ring buffers).
//!
//! Records alarm history, PLC comms faults, and operator write actions to a human-readable
//! `.jsonl` file in the portable `data/` directory with zero external database dependencies.

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::converter::report_parser::format_unix_iso;
use crate::json::JsonValue;

const MAX_RING: usize = 500;

fn utc_now_ms() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let base = format_unix_iso(dur.as_secs());
    let ms = dur.subsec_millis();
    base.replacen("+00:00", &format!(".{:03}+00:00", ms), 1)
}

struct LoggerState {
    next_id: i64,
    alarms: VecDeque<JsonValue>,
    comms: VecDeque<JsonValue>,
    actions: VecDeque<JsonValue>,
}

pub struct HmiLogger {
    path: PathBuf,
    state: Mutex<LoggerState>,
}

impl HmiLogger {
    pub fn new(path: impl AsRef<Path>) -> Self {
        let p = path.as_ref().to_path_buf();
        let mut next_id = 1i64;
        let mut alarms = VecDeque::new();
        let mut comms = VecDeque::new();
        let mut actions = VecDeque::new();

        // Load recent entries from existing JSONL log if present
        if let Ok(content) = fs::read_to_string(&p) {
            for line in content.lines() {
                if let Ok(val) = JsonValue::parse(line) {
                    if let Some(id) = val.get_i64("id") {
                        next_id = next_id.max(id + 1);
                    }
                    match val.get_str("_kind") {
                        Some("alarm") => push_ring(&mut alarms, val),
                        Some("comms") => push_ring(&mut comms, val),
                        Some("action") => push_ring(&mut actions, val),
                        _ => {}
                    }
                }
            }
        }

        Self {
            path: p,
            state: Mutex::new(LoggerState {
                next_id,
                alarms,
                comms,
                actions,
            }),
        }
    }

    pub fn initialize(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
    }

    fn append_disk(&self, record: &JsonValue) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut fh) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = writeln!(fh, "{}", record.to_json_string());
        }
    }

    pub fn log_alarm(
        &self,
        alarm_id: &str,
        code: i32,
        priority: &str,
        text: &str,
        state: &str,
        acknowledged_by: Option<&str>,
    ) {
        let mut guard = self.state.lock().unwrap();
        let id = guard.next_id;
        guard.next_id += 1;
        let rec = JsonValue::from_pairs([
            ("_kind", JsonValue::from("alarm")),
            ("id", JsonValue::Int(id)),
            ("timestamp", JsonValue::String(utc_now_ms())),
            ("alarm_id", JsonValue::from(alarm_id)),
            ("code", JsonValue::Int(code as i64)),
            ("priority", JsonValue::from(priority)),
            ("text", JsonValue::from(text)),
            ("state", JsonValue::from(state)),
            (
                "acknowledged_by",
                acknowledged_by
                    .map(JsonValue::from)
                    .unwrap_or(JsonValue::Null),
            ),
        ]);
        push_ring(&mut guard.alarms, rec.clone());
        drop(guard);
        self.append_disk(&rec);
    }

    pub fn log_comms_event(&self, driver: &str, event: &str, detail: &str) {
        let mut guard = self.state.lock().unwrap();
        let id = guard.next_id;
        guard.next_id += 1;
        let rec = JsonValue::from_pairs([
            ("_kind", JsonValue::from("comms")),
            ("id", JsonValue::Int(id)),
            ("timestamp", JsonValue::String(utc_now_ms())),
            ("driver", JsonValue::from(driver)),
            ("event", JsonValue::from(event)),
            ("detail", JsonValue::from(detail)),
        ]);
        push_ring(&mut guard.comms, rec.clone());
        drop(guard);
        self.append_disk(&rec);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log_operator_action(
        &self,
        client_id: &str,
        page_id: Option<&str>,
        template_id: Option<&str>,
        action_type: &str,
        address: Option<&str>,
        value: Option<&str>,
        success: bool,
        detail: &str,
    ) {
        let mut guard = self.state.lock().unwrap();
        let id = guard.next_id;
        guard.next_id += 1;
        let rec = JsonValue::from_pairs([
            ("_kind", JsonValue::from("action")),
            ("id", JsonValue::Int(id)),
            ("timestamp", JsonValue::String(utc_now_ms())),
            ("client_id", JsonValue::from(client_id)),
            ("page_id", page_id.map(JsonValue::from).unwrap_or(JsonValue::Null)),
            (
                "template_id",
                template_id.map(JsonValue::from).unwrap_or(JsonValue::Null),
            ),
            ("action_type", JsonValue::from(action_type)),
            ("address", address.map(JsonValue::from).unwrap_or(JsonValue::Null)),
            ("value", JsonValue::from(value.unwrap_or(""))),
            ("success", JsonValue::Int(if success { 1 } else { 0 })),
            ("detail", JsonValue::from(detail)),
        ]);
        push_ring(&mut guard.actions, rec.clone());
        drop(guard);
        self.append_disk(&rec);
    }

    pub fn get_alarm_history(&self, limit: usize) -> Vec<JsonValue> {
        let guard = self.state.lock().unwrap();
        guard.alarms.iter().rev().take(limit).cloned().collect()
    }

    pub fn get_comms_faults(&self, limit: usize) -> Vec<JsonValue> {
        let guard = self.state.lock().unwrap();
        guard.comms.iter().rev().take(limit).cloned().collect()
    }

    pub fn get_operator_actions(&self, limit: usize) -> Vec<JsonValue> {
        let guard = self.state.lock().unwrap();
        guard.actions.iter().rev().take(limit).cloned().collect()
    }
}

fn push_ring(q: &mut VecDeque<JsonValue>, item: JsonValue) {
    if q.len() >= MAX_RING {
        q.pop_front();
    }
    q.push_back(item);
}
