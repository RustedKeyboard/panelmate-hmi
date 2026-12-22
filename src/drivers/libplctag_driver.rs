//! Battle-tested `libplctag` C-library driver (enabled via `--features libplctag`)
//! for Allen-Bradley ControlLogix `1756-DHRIO` -> DH+ -> PLC-5 (files 0..999) / SLC 500.
//!
//! When built with `PLCTAG_STATIC=1`, `libplctag` is statically linked straight into
//! `PanelMateHMI.exe` so no external DLLs are required on the shop-floor PC.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use plctag::RawTag;

use crate::config::DHPlusDriverConfig;
use crate::drivers::dhrio_pccc::{parse_plc_address, ParsedPlcAddress};
use crate::drivers::{
    resolve_dhrio_routes, split_plc_alias, PlcDriver, ResolvedDhrioRoute, RouteTestResult,
};
use crate::json::JsonValue;

struct LibPlcTagState {
    connected: bool,
    last_error: Option<String>,
    tags: HashMap<String, RawTag>,
}

pub struct LibPlcTagDhrioDriver {
    routes: BTreeMap<String, ResolvedDhrioRoute>,
    default_plc: String,
    timeout_ms: u32,
    read_only: AtomicBool,
    state: Mutex<LibPlcTagState>,
}

impl LibPlcTagDhrioDriver {
    pub fn new(cfg: &DHPlusDriverConfig, read_only: bool) -> Result<Self, String> {
        let (routes, default_plc) = resolve_dhrio_routes(cfg)?;
        let timeout_ms = (cfg.timeout.clamp(0.5, 30.0) * 1000.0) as u32;
        Ok(Self {
            routes,
            default_plc,
            timeout_ms,
            read_only: AtomicBool::new(read_only),
            state: Mutex::new(LibPlcTagState {
                connected: false,
                last_error: None,
                tags: HashMap::new(),
            }),
        })
    }

    fn build_tag_string(route: &ResolvedDhrioRoute, parsed: &ParsedPlcAddress) -> String {
        let gateway = if route.gateway_port != 44818 {
            format!("{}:{}", route.gateway_ip, route.gateway_port)
        } else {
            route.gateway_ip.clone()
        };
        let plc = match route.plc_type.as_str() {
            "slc500" | "slc" => "slc500",
            "controllogix" | "logix" => "controllogix",
            "micrologix" => "micrologix",
            _ => "plc5",
        };
        // Strip bit suffix when addressing the underlying 16-bit word, or let libplctag handle bit addressing directly
        let name = parsed.normalized.as_str();
        format!(
            "protocol=ab-eip&gateway={}&path={}&plc={}&name={}&use_connected_msg=1",
            gateway, route.libplctag_path, plc, name
        )
    }

    fn build_probe_string(route: &ResolvedDhrioRoute) -> String {
        let gateway = if route.gateway_port != 44818 {
            format!("{}:{}", route.gateway_ip, route.gateway_port)
        } else {
            route.gateway_ip.clone()
        };
        let plc = match route.plc_type.as_str() {
            "slc500" | "slc" => "slc500",
            _ => "plc5",
        };
        // S2:0 (Processor Status word 0) exists on every PLC-5 and SLC 500 processor
        format!(
            "protocol=ab-eip&gateway={}&path={}&plc={}&name=S2:0&use_connected_msg=1",
            gateway, route.libplctag_path, plc
        )
    }
}

impl PlcDriver for LibPlcTagDhrioDriver {
    fn driver_name(&self) -> &'static str {
        "pycomm3_dhplus"
    }

    fn is_connected(&self) -> bool {
        self.state.lock().unwrap().connected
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
        st.tags.clear();
        let mut ok_any = false;
        let mut errors = Vec::new();
        for (alias, route) in &self.routes {
            let probe = Self::build_probe_string(route);
            match RawTag::new(probe, self.timeout_ms) {
                Ok(tag) => {
                    let status = tag.read(self.timeout_ms);
                    if status.is_ok() {
                        ok_any = true;
                    } else {
                        errors.push(format!("{}: probe read status {:?}", alias, status));
                    }
                }
                Err(err) => {
                    errors.push(format!("{}: {:?}", alias, err));
                }
            }
        }
        if !ok_any {
            let msg = format!("libplctag connect failed: {}", errors.join("; "));
            st.connected = false;
            st.last_error = Some(msg.clone());
            return Err(msg);
        }
        st.connected = true;
        st.last_error = if errors.is_empty() {
            None
        } else {
            Some(errors.join("; "))
        };
        Ok(())
    }

    fn disconnect(&self) {
        let mut st = self.state.lock().unwrap();
        st.tags.clear();
        st.connected = false;
    }

    fn read(&self, addresses: &[String]) -> Result<BTreeMap<String, JsonValue>, String> {
        let mut st = self.state.lock().unwrap();
        if !st.connected {
            return Err("libplctag 1756-DHRIO driver is not connected".to_string());
        }
        let mut out = BTreeMap::new();
        for raw_addr in addresses {
            let key = raw_addr.trim().to_uppercase();
            let (alias, plc_addr) = split_plc_alias(&key, &self.default_plc);
            let route = self
                .routes
                .get(&alias)
                .ok_or_else(|| format!("Unknown PLC alias '{}' in tag '{}'", alias, key))?;
            let parsed = parse_plc_address(&plc_addr)?;

            if !st.tags.contains_key(&key) {
                let tag_str = Self::build_tag_string(route, &parsed);
                let tag = RawTag::new(tag_str, self.timeout_ms)
                    .map_err(|e| format!("libplctag create '{}' failed: {:?}", key, e))?;
                st.tags.insert(key.clone(), tag);
            }
            let tag = st.tags.get(&key).unwrap();
            let status = tag.read(self.timeout_ms);
            if !status.is_ok() {
                st.tags.remove(&key);
                let msg = format!("libplctag read '{}' failed: {:?}", key, status);
                st.last_error = Some(msg.clone());
                return Err(msg);
            }

            let val = if parsed.bit.is_some() {
                let b = tag
                    .get_bit(0)
                    .map_err(|e| format!("libplctag get_bit '{}' failed: {:?}", key, e))?;
                JsonValue::Int(if b != 0 { 1 } else { 0 })
            } else if parsed.file_type == 'F' {
                let f: f32 = tag
                    .get_f32(0)
                    .map_err(|e| format!("libplctag get_f32 '{}' failed: {:?}", key, e))?;
                JsonValue::Float(f as f64)
            } else {
                let n: i16 = tag
                    .get_i16(0)
                    .map_err(|e| format!("libplctag get_i16 '{}' failed: {:?}", key, e))?;
                JsonValue::Int(n as i64)
            };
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
        if !st.connected {
            return Err("libplctag 1756-DHRIO driver is not connected".to_string());
        }
        let key = address.trim().to_uppercase();
        let (alias, plc_addr) = split_plc_alias(&key, &self.default_plc);
        let route = self
            .routes
            .get(&alias)
            .ok_or_else(|| format!("Unknown PLC alias '{}' in tag '{}'", alias, key))?;
        let parsed = parse_plc_address(&plc_addr)?;

        if !st.tags.contains_key(&key) {
            let tag_str = Self::build_tag_string(route, &parsed);
            let tag = RawTag::new(tag_str, self.timeout_ms)
                .map_err(|e| format!("libplctag create '{}' failed: {:?}", key, e))?;
            st.tags.insert(key.clone(), tag);
        }
        let tag = st.tags.get(&key).unwrap();
        if parsed.bit.is_some() {
            tag.set_bit(0, if value.is_truthy() { 1 } else { 0 })
                .map_err(|e| format!("libplctag set_bit '{}' failed: {:?}", key, e))?;
        } else if parsed.file_type == 'F' {
            tag.set_f32(0, value.as_f64().unwrap_or(0.0) as f32)
                .map_err(|e| format!("libplctag set_f32 '{}' failed: {:?}", key, e))?;
        } else {
            tag.set_i16(0, value.as_i64().unwrap_or(0) as i16)
                .map_err(|e| format!("libplctag set_i16 '{}' failed: {:?}", key, e))?;
        }
        let status = tag.write(self.timeout_ms);
        if !status.is_ok() {
            return Err(format!("libplctag write '{}' failed: {:?}", key, status));
        }
        Ok(true)
    }

    fn get_status(&self) -> JsonValue {
        let st = self.state.lock().unwrap();
        let mut routes_obj = BTreeMap::new();
        for (alias, r) in &self.routes {
            routes_obj.insert(
                alias.clone(),
                JsonValue::from_pairs([
                    ("path", JsonValue::from(r.display_path.as_str())),
                    ("plc_type", JsonValue::from(r.plc_type.as_str())),
                    ("connected", JsonValue::Bool(st.connected)),
                ]),
            );
        }
        JsonValue::from_pairs([
            ("driver", JsonValue::from("pycomm3_dhplus")),
            ("backend", JsonValue::from("libplctag")),
            ("connected", JsonValue::Bool(st.connected)),
            ("read_only", JsonValue::Bool(self.is_read_only())),
            ("default_plc", JsonValue::from(self.default_plc.as_str())),
            ("routes", JsonValue::Object(routes_obj)),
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
        let test_ms = self.timeout_ms.min(3000);
        let mut results = Vec::new();
        for (alias, route) in &self.routes {
            let probe = Self::build_probe_string(route);
            match RawTag::new(probe, test_ms) {
                Ok(tag) => {
                    let status = tag.read(test_ms);
                    if status.is_ok() {
                        results.push(RouteTestResult {
                            alias: alias.clone(),
                            plc_type: route.plc_type.clone(),
                            cip_path: route.display_path.clone(),
                            ok: true,
                            detail: "libplctag 1756-DHRIO probe read S2:0 succeeded".to_string(),
                            backend: "libplctag".to_string(),
                        });
                    } else {
                        results.push(RouteTestResult {
                            alias: alias.clone(),
                            plc_type: route.plc_type.clone(),
                            cip_path: route.display_path.clone(),
                            ok: false,
                            detail: format!("libplctag probe status: {:?}", status),
                            backend: "libplctag".to_string(),
                        });
                    }
                }
                Err(err) => {
                    results.push(RouteTestResult {
                        alias: alias.clone(),
                        plc_type: route.plc_type.clone(),
                        cip_path: route.display_path.clone(),
                        ok: false,
                        detail: format!("libplctag connect error: {:?}", err),
                        backend: "libplctag".to_string(),
                    });
                }
            }
        }
        results
    }
}
