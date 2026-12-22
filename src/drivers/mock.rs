//! In-memory Mock PLC simulator with realistic process dynamics, fault injection,
//! and strict hardware-safe `read_only` enforcement.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use crate::drivers::{normalize_shorthand_bit_address, PlcDriver, RouteTestResult};
use crate::json::JsonValue;

struct MockState {
    connected: bool,
    fault_mode: bool,
    last_error: Option<String>,
    regs: BTreeMap<String, JsonValue>,
    started_at: Instant,
}

pub struct MockDriver {
    simulate_process: bool,
    read_only: AtomicBool,
    state: Mutex<MockState>,
}

impl MockDriver {
    pub fn new(simulate_process: bool, read_only: bool) -> Self {
        let mut regs = BTreeMap::new();
        // Default demo registers matching sample_project.json
        regs.insert("B3:0/0".to_string(), JsonValue::Int(1));
        regs.insert("B3:0/1".to_string(), JsonValue::Int(0));
        regs.insert("B3:0/2".to_string(), JsonValue::Int(1));
        regs.insert("B3:0/3".to_string(), JsonValue::Int(0));
        regs.insert("B3:0/7".to_string(), JsonValue::Int(0));
        regs.insert("B3:0/9".to_string(), JsonValue::Int(0));
        regs.insert("N7:10".to_string(), JsonValue::Int(1));
        regs.insert("N7:11".to_string(), JsonValue::Int(1200));
        regs.insert("N7:12".to_string(), JsonValue::Int(62));
        regs.insert("F8:0".to_string(), JsonValue::Float(42.5));
        regs.insert("F8:1".to_string(), JsonValue::Float(185.0));
        regs.insert("F8:2".to_string(), JsonValue::Float(54.0));
        regs.insert("T4:0.ACC".to_string(), JsonValue::Int(12));

        Self {
            simulate_process,
            read_only: AtomicBool::new(read_only),
            state: Mutex::new(MockState {
                connected: false,
                fault_mode: false,
                last_error: None,
                regs,
                started_at: Instant::now(),
            }),
        }
    }

    fn tick_simulation(st: &mut MockState) {
        let t = st.started_at.elapsed().as_secs_f64();
        let running = st
            .regs
            .get("B3:0/0")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            != 0;
        let estop = st
            .regs
            .get("B3:0/7")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            != 0;
        if running && !estop {
            let speed = 1200.0 + (t * 0.7).sin() * 45.0;
            let temp = 185.0 + (t * 0.25).sin() * 4.2;
            let pressure = 42.5 + (t * 0.5).cos() * 2.1;
            st.regs.insert("N7:11".to_string(), JsonValue::Int(speed.round() as i64));
            st.regs
                .insert("F8:1".to_string(), JsonValue::Float((temp * 10.0).round() / 10.0));
            st.regs
                .insert("F8:0".to_string(), JsonValue::Float((pressure * 10.0).round() / 10.0));
            st.regs.insert("T4:0.ACC".to_string(), JsonValue::Int((t as i64) % 600));
        }
    }
}

impl PlcDriver for MockDriver {
    fn driver_name(&self) -> &'static str {
        "mock"
    }

    fn is_connected(&self) -> bool {
        let st = self.state.lock().unwrap();
        st.connected && !st.fault_mode
    }

    fn last_error(&self) -> Option<String> {
        self.state.lock().unwrap().last_error.clone()
    }

    fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    fn set_read_only(&self, read_only: bool) {
        self.read_only.store(read_only, Ordering::SeqCst);
    }

    fn connect(&self) -> Result<(), String> {
        let mut st = self.state.lock().unwrap();
        if st.fault_mode {
            let msg = st
                .last_error
                .clone()
                .unwrap_or_else(|| "Simulated PLC link loss".to_string());
            return Err(msg);
        }
        st.connected = true;
        st.last_error = None;
        Ok(())
    }

    fn disconnect(&self) {
        let mut st = self.state.lock().unwrap();
        st.connected = false;
    }

    fn read(&self, addresses: &[String]) -> Result<BTreeMap<String, JsonValue>, String> {
        let mut st = self.state.lock().unwrap();
        if !st.connected || st.fault_mode {
            let msg = st
                .last_error
                .clone()
                .unwrap_or_else(|| "Mock PLC is disconnected".to_string());
            return Err(msg);
        }
        if self.simulate_process {
            Self::tick_simulation(&mut st);
        }
        let mut out = BTreeMap::new();
        for addr in addresses {
            let key = addr.trim().to_uppercase();
            let norm = normalize_shorthand_bit_address(&key);
            let val = st
                .regs
                .get(&key)
                .or_else(|| st.regs.get(&norm))
                .cloned()
                .unwrap_or_else(|| {
                    if key.contains("F8:") || key.starts_with('F') || key.contains(".F") {
                        JsonValue::Float(0.0)
                    } else {
                        JsonValue::Int(0)
                    }
                });
            out.insert(key, val);
        }
        Ok(out)
    }

    fn write(&self, address: &str, value: &JsonValue) -> Result<bool, String> {
        if self.is_read_only() {
            return Err(format!(
                "Read-only shadow mode is enabled; blocked write to {}",
                address.to_uppercase()
            ));
        }
        let mut st = self.state.lock().unwrap();
        if !st.connected || st.fault_mode {
            return Err("Mock PLC is disconnected".to_string());
        }
        let key = address.trim().to_uppercase();
        let norm = normalize_shorthand_bit_address(&key);
        st.regs.insert(key.clone(), value.clone());
        if norm != key {
            st.regs.insert(norm, value.clone());
        }
        Ok(true)
    }

    fn get_status(&self) -> JsonValue {
        let st = self.state.lock().unwrap();
        JsonValue::from_pairs([
            ("driver", JsonValue::from("mock")),
            ("connected", JsonValue::Bool(st.connected && !st.fault_mode)),
            ("read_only", JsonValue::Bool(self.is_read_only())),
            ("simulate_process", JsonValue::Bool(self.simulate_process)),
            (
                "last_error",
                st.last_error
                    .as_deref()
                    .map(JsonValue::from)
                    .unwrap_or(JsonValue::Null),
            ),
        ])
    }

    fn test_routes(&self) -> Vec<RouteTestResult> {
        vec![RouteTestResult {
            alias: "MOCK_SIM".to_string(),
            plc_type: "simulator".to_string(),
            cip_path: "in-memory".to_string(),
            ok: true,
            detail: "In-memory Mock PLC simulator ready".to_string(),
            backend: "mock".to_string(),
        }]
    }

    fn set_fault_mode(&self, disconnected: bool, reason: &str) -> Result<(), String> {
        let mut st = self.state.lock().unwrap();
        st.fault_mode = disconnected;
        if disconnected {
            st.last_error = Some(reason.to_string());
        } else {
            st.connected = true;
            st.last_error = None;
        }
        Ok(())
    }
}
