//! Runtime configuration model (`config.json`) with atomic save and env overrides.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::json::JsonValue;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 8000,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PollingConfig {
    pub interval_ms: u64,
    pub reconnect_delay_ms: u64,
}

impl Default for PollingConfig {
    fn default() -> Self {
        Self {
            interval_ms: 200,
            reconnect_delay_ms: 2000,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WatchdogConfig {
    pub momentary_timeout_ms: u64,
    pub check_interval_ms: u64,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            momentary_timeout_ms: 400,
            check_interval_ms: 50,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MockDriverConfig {
    pub simulate_process: bool,
}

impl Default for MockDriverConfig {
    fn default() -> Self {
        Self {
            simulate_process: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DHPlusPLCRoute {
    pub plc_type: String, // "plc5" or "slc500"
    pub dhplus_node: Option<String>,
    pub dhrio_channel: Option<String>, // "a" or "b"
    pub dhrio_slot: Option<u8>,
    pub dhplus_node_octal: Option<bool>,
    pub path: Option<String>,
    /// Optional read-only diagnostic/connect probe address (e.g. "N7:0"). Defaults to "S2:0".
    pub probe_address: Option<String>,
}

impl Default for DHPlusPLCRoute {
    fn default() -> Self {
        Self {
            plc_type: "plc5".to_string(),
            dhplus_node: None,
            dhrio_channel: None,
            dhrio_slot: None,
            dhplus_node_octal: None,
            path: None,
            probe_address: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DHPlusDriverConfig {
    pub path: String,
    pub plc_type: String,
    pub gateway_ip: Option<String>,
    pub dhrio_slot: u8,
    pub dhrio_channel: String,
    pub dhplus_nodes_octal: bool,
    pub default_plc: String,
    pub plcs: BTreeMap<String, DHPlusPLCRoute>,
    pub init_tags: bool,
    pub timeout: f64,
    /// Driver implementation backend: "auto" (prefers libplctag if compiled in, else native PCCC),
    /// "libplctag", or "native".
    pub backend: String,
    /// Optional default read-only probe address for routes that do not set `probe_address` (fallback: "S2:0").
    pub probe_address: Option<String>,
}

impl Default for DHPlusDriverConfig {
    fn default() -> Self {
        Self {
            path: "192.168.1.10/bp/3/dhrio-a/2".to_string(),
            plc_type: "plc5".to_string(),
            gateway_ip: None,
            dhrio_slot: 3,
            dhrio_channel: "a".to_string(),
            dhplus_nodes_octal: true,
            default_plc: String::new(),
            plcs: BTreeMap::new(),
            init_tags: false,
            timeout: 5.0,
            backend: "auto".to_string(),
            probe_address: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct OpcUaDriverConfig {
    pub endpoint: String,
    pub namespace_index: u16,
    pub topic_prefix: String,
    pub timeout: f64,
}

impl Default for OpcUaDriverConfig {
    fn default() -> Self {
        Self {
            endpoint: "opc.tcp://192.168.1.20:4840".to_string(),
            namespace_index: 2,
            topic_prefix: "[TopicName]".to_string(),
            timeout: 5.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DriverConfig {
    pub driver_type: String, // "mock" | "pycomm3_dhplus" | "dhrio" | "opcua"
    pub mock: MockDriverConfig,
    pub pycomm3_dhplus: DHPlusDriverConfig,
    pub opcua: OpcUaDriverConfig,
}

impl Default for DriverConfig {
    fn default() -> Self {
        Self {
            driver_type: "mock".to_string(),
            mock: MockDriverConfig::default(),
            pycomm3_dhplus: DHPlusDriverConfig::default(),
            opcua: OpcUaDriverConfig::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub project_file: String,
    pub database_path: String,
    pub read_only: bool,
    pub setup_pin: String,
    pub kiosk_fullscreen: bool,
    pub page_change_to_plc: Option<String>,
    pub page_change_from_plc: Option<String>,
    pub server: ServerConfig,
    pub polling: PollingConfig,
    pub watchdog: WatchdogConfig,
    pub driver: DriverConfig,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            project_file: "project.json".to_string(),
            database_path: "hmi_logs.jsonl".to_string(),
            // Default ON for first-run safety during parallel PanelMate shadow testing
            read_only: true,
            setup_pin: String::new(),
            kiosk_fullscreen: false,
            page_change_to_plc: None,
            page_change_from_plc: None,
            server: ServerConfig::default(),
            polling: PollingConfig::default(),
            watchdog: WatchdogConfig::default(),
            driver: DriverConfig::default(),
        }
    }
}

impl RuntimeConfig {
    pub fn from_json(v: &JsonValue) -> Self {
        let mut cfg = Self::default();
        if let Some(s) = v.get_str("project_file") {
            cfg.project_file = s.to_string();
        }
        if let Some(s) = v.get_str("database_path") {
            cfg.database_path = s.to_string();
        }
        if let Some(b) = v.get_bool("read_only") {
            cfg.read_only = b;
        }
        if let Some(s) = v.get_str("setup_pin") {
            cfg.setup_pin = s.to_string();
        }
        if let Some(b) = v.get_bool("kiosk_fullscreen") {
            cfg.kiosk_fullscreen = b;
        }
        if let Some(s) = v.get_str("page_change_to_plc") {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                cfg.page_change_to_plc = Some(trimmed.to_uppercase());
            }
        }
        if let Some(s) = v.get_str("page_change_from_plc") {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                cfg.page_change_from_plc = Some(trimmed.to_uppercase());
            }
        }
        if let Some(srv) = v.get("server") {
            if let Some(h) = srv.get_str("host") {
                cfg.server.host = h.to_string();
            }
            if let Some(p) = srv.get_i64("port") {
                if (1..=65535).contains(&p) {
                    cfg.server.port = p as u16;
                }
            }
        }
        if let Some(poll) = v.get("polling") {
            if let Some(iv) = poll.get_i64("interval_ms") {
                cfg.polling.interval_ms = iv.clamp(50, 10_000) as u64;
            }
            if let Some(rd) = poll.get_i64("reconnect_delay_ms") {
                cfg.polling.reconnect_delay_ms = rd.clamp(200, 60_000) as u64;
            }
        }
        if let Some(wd) = v.get("watchdog") {
            if let Some(t) = wd.get_i64("momentary_timeout_ms") {
                cfg.watchdog.momentary_timeout_ms = t.clamp(150, 5_000) as u64;
            }
            if let Some(c) = wd.get_i64("check_interval_ms") {
                cfg.watchdog.check_interval_ms = c.clamp(10, 500) as u64;
            }
        }
        if let Some(drv) = v.get("driver") {
            if let Some(t) = drv.get_str("type") {
                cfg.driver.driver_type = t.to_string();
            }
            if let Some(m) = drv.get("mock") {
                if let Some(b) = m.get_bool("simulate_process") {
                    cfg.driver.mock.simulate_process = b;
                }
            }
            if let Some(dh) = drv.get("pycomm3_dhplus").or_else(|| drv.get("dhrio")) {
                if let Some(s) = dh.get_str("path") {
                    cfg.driver.pycomm3_dhplus.path = s.to_string();
                }
                if let Some(s) = dh.get_str("plc_type") {
                    cfg.driver.pycomm3_dhplus.plc_type = s.to_lowercase();
                }
                if let Some(s) = dh.get_str("gateway_ip") {
                    if !s.trim().is_empty() {
                        cfg.driver.pycomm3_dhplus.gateway_ip = Some(s.trim().to_string());
                    }
                }
                if let Some(sl) = dh.get_i64("dhrio_slot") {
                    cfg.driver.pycomm3_dhplus.dhrio_slot = sl.clamp(0, 16) as u8;
                }
                if let Some(ch) = dh.get_str("dhrio_channel") {
                    cfg.driver.pycomm3_dhplus.dhrio_channel = ch.trim().to_lowercase();
                }
                if let Some(b) = dh.get_bool("dhplus_nodes_octal") {
                    cfg.driver.pycomm3_dhplus.dhplus_nodes_octal = b;
                }
                if let Some(s) = dh.get_str("default_plc") {
                    cfg.driver.pycomm3_dhplus.default_plc = s.trim().to_uppercase();
                }
                if let Some(b) = dh.get_bool("init_tags") {
                    cfg.driver.pycomm3_dhplus.init_tags = b;
                }
                if let Some(t) = dh.get_f64("timeout") {
                    cfg.driver.pycomm3_dhplus.timeout = t.clamp(0.5, 30.0);
                }
                if let Some(b) = dh.get_str("backend") {
                    cfg.driver.pycomm3_dhplus.backend = b.trim().to_lowercase();
                }
                if let Some(pa) = dh.get_str("probe_address") {
                    if !pa.trim().is_empty() {
                        cfg.driver.pycomm3_dhplus.probe_address = Some(pa.trim().to_uppercase());
                    }
                }
                if let Some(plcs_obj) = dh.get("plcs").and_then(|x| x.as_object()) {
                    let mut map = BTreeMap::new();
                    for (alias, rv) in plcs_obj {
                        let mut route = DHPlusPLCRoute::default();
                        if let Some(pt) = rv.get_str("plc_type") {
                            route.plc_type = pt.trim().to_lowercase();
                        }
                        if let Some(node) = rv.get("dhplus_node") {
                            match node {
                                JsonValue::String(s) if !s.trim().is_empty() => {
                                    route.dhplus_node = Some(s.trim().to_string());
                                }
                                JsonValue::Int(i) => {
                                    route.dhplus_node = Some(i.to_string());
                                }
                                _ => {}
                            }
                        }
                        if let Some(ch) = rv.get_str("dhrio_channel") {
                            if !ch.trim().is_empty() {
                                route.dhrio_channel = Some(ch.trim().to_lowercase());
                            }
                        }
                        if let Some(sl) = rv.get_i64("dhrio_slot") {
                            route.dhrio_slot = Some(sl.clamp(0, 16) as u8);
                        }
                        if let Some(oct) = rv.get_bool("dhplus_node_octal") {
                            route.dhplus_node_octal = Some(oct);
                        }
                        if let Some(p) = rv.get_str("path") {
                            if !p.trim().is_empty() {
                                route.path = Some(p.trim().to_string());
                            }
                        }
                        if let Some(pa) = rv.get_str("probe_address") {
                            if !pa.trim().is_empty() {
                                route.probe_address = Some(pa.trim().to_uppercase());
                            }
                        }
                        map.insert(alias.trim().to_uppercase(), route);
                    }
                    cfg.driver.pycomm3_dhplus.plcs = map;
                }
            }
            if let Some(opc) = drv.get("opcua") {
                if let Some(s) = opc.get_str("endpoint") {
                    cfg.driver.opcua.endpoint = s.to_string();
                }
                if let Some(ns) = opc.get_i64("namespace_index") {
                    cfg.driver.opcua.namespace_index = ns.clamp(0, 65535) as u16;
                }
                if let Some(tp) = opc.get_str("topic_prefix") {
                    cfg.driver.opcua.topic_prefix = tp.to_string();
                }
                if let Some(t) = opc.get_f64("timeout") {
                    cfg.driver.opcua.timeout = t.clamp(0.5, 30.0);
                }
            }
        }
        cfg
    }

    pub fn to_json(&self, include_pin: bool) -> JsonValue {
        let mut plcs_map = BTreeMap::new();
        for (alias, r) in &self.driver.pycomm3_dhplus.plcs {
            let mut r_obj = BTreeMap::new();
            r_obj.insert("plc_type".to_string(), JsonValue::from(r.plc_type.as_str()));
            if let Some(ref n) = r.dhplus_node {
                r_obj.insert("dhplus_node".to_string(), JsonValue::from(n.as_str()));
            }
            if let Some(ref ch) = r.dhrio_channel {
                r_obj.insert("dhrio_channel".to_string(), JsonValue::from(ch.as_str()));
            }
            if let Some(sl) = r.dhrio_slot {
                r_obj.insert("dhrio_slot".to_string(), JsonValue::from(sl as i64));
            }
            if let Some(oct) = r.dhplus_node_octal {
                r_obj.insert("dhplus_node_octal".to_string(), JsonValue::from(oct));
            }
            if let Some(ref p) = r.path {
                r_obj.insert("path".to_string(), JsonValue::from(p.as_str()));
            }
            if let Some(ref pa) = r.probe_address {
                r_obj.insert("probe_address".to_string(), JsonValue::from(pa.as_str()));
            }
            plcs_map.insert(alias.clone(), JsonValue::Object(r_obj));
        }

        let dh = &self.driver.pycomm3_dhplus;
        let mut dh_pairs: Vec<(&str, JsonValue)> = vec![
            ("path", JsonValue::from(dh.path.as_str())),
            ("plc_type", JsonValue::from(dh.plc_type.as_str())),
            ("gateway_ip", JsonValue::from(dh.gateway_ip.clone())),
            ("dhrio_slot", JsonValue::from(dh.dhrio_slot as i64)),
            ("dhrio_channel", JsonValue::from(dh.dhrio_channel.as_str())),
            ("dhplus_nodes_octal", JsonValue::from(dh.dhplus_nodes_octal)),
            ("default_plc", JsonValue::from(dh.default_plc.as_str())),
            ("plcs", JsonValue::Object(plcs_map)),
            ("init_tags", JsonValue::from(dh.init_tags)),
            ("timeout", JsonValue::from(dh.timeout)),
            ("backend", JsonValue::from(dh.backend.as_str())),
        ];
        if let Some(ref pa) = dh.probe_address {
            dh_pairs.push(("probe_address", JsonValue::from(pa.as_str())));
        }
        let dh_obj = JsonValue::from_pairs(dh_pairs);

        let opc = &self.driver.opcua;
        let opc_obj = JsonValue::from_pairs([
            ("endpoint", JsonValue::from(opc.endpoint.as_str())),
            ("namespace_index", JsonValue::from(opc.namespace_index as i64)),
            ("topic_prefix", JsonValue::from(opc.topic_prefix.as_str())),
            ("timeout", JsonValue::from(opc.timeout)),
        ]);

        let drv_obj = JsonValue::from_pairs([
            ("type", JsonValue::from(self.driver.driver_type.as_str())),
            (
                "mock",
                JsonValue::from_pairs([("simulate_process", JsonValue::from(self.driver.mock.simulate_process))]),
            ),
            ("pycomm3_dhplus", dh_obj),
            ("opcua", opc_obj),
        ]);

        let mut root = JsonValue::from_pairs([
            ("project_file", JsonValue::from(self.project_file.as_str())),
            ("database_path", JsonValue::from(self.database_path.as_str())),
            ("read_only", JsonValue::from(self.read_only)),
            ("kiosk_fullscreen", JsonValue::from(self.kiosk_fullscreen)),
            (
                "page_change_to_plc",
                JsonValue::from(self.page_change_to_plc.clone()),
            ),
            (
                "page_change_from_plc",
                JsonValue::from(self.page_change_from_plc.clone()),
            ),
            (
                "server",
                JsonValue::from_pairs([
                    ("host", JsonValue::from(self.server.host.as_str())),
                    ("port", JsonValue::from(self.server.port as i64)),
                ]),
            ),
            (
                "polling",
                JsonValue::from_pairs([
                    ("interval_ms", JsonValue::from(self.polling.interval_ms as i64)),
                    (
                        "reconnect_delay_ms",
                        JsonValue::from(self.polling.reconnect_delay_ms as i64),
                    ),
                ]),
            ),
            (
                "watchdog",
                JsonValue::from_pairs([
                    (
                        "momentary_timeout_ms",
                        JsonValue::from(self.watchdog.momentary_timeout_ms as i64),
                    ),
                    (
                        "check_interval_ms",
                        JsonValue::from(self.watchdog.check_interval_ms as i64),
                    ),
                ]),
            ),
            ("driver", drv_obj),
        ]);

        if include_pin {
            root.insert("setup_pin", JsonValue::from(self.setup_pin.as_str()));
        }
        root
    }
}

/// Load `config.json` from `config_path` (returning clean first-run defaults if absent)
/// and apply optional environment variable overrides.
pub fn load_config(config_path: &Path) -> Result<RuntimeConfig, String> {
    let mut cfg = if config_path.exists() {
        let raw = fs::read_to_string(config_path)
            .map_err(|e| format!("Failed to read {}: {}", config_path.display(), e))?;
        let parsed = JsonValue::parse(&raw)
            .map_err(|e| format!("Invalid JSON in {}: {}", config_path.display(), e))?;
        RuntimeConfig::from_json(&parsed)
    } else {
        RuntimeConfig::default()
    };

    if let Ok(drv) = env::var("HMI_DRIVER") {
        if !drv.trim().is_empty() {
            cfg.driver.driver_type = drv.trim().to_string();
        }
    }
    if let Ok(proj) = env::var("HMI_PROJECT") {
        if !proj.trim().is_empty() {
            cfg.project_file = proj.trim().to_string();
        }
    }
    if let Ok(db) = env::var("HMI_DB") {
        if !db.trim().is_empty() {
            cfg.database_path = db.trim().to_string();
        }
    }
    if let Ok(ro) = env::var("HMI_READ_ONLY") {
        let low = ro.trim().to_lowercase();
        cfg.read_only = matches!(low.as_str(), "1" | "true" | "yes" | "on");
    }

    Ok(cfg)
}

/// Atomically persist `RuntimeConfig` to `config_path` via a temp file + rename.
pub fn save_config(cfg: &RuntimeConfig, config_path: &Path) -> Result<(), String> {
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create config directory {}: {}", parent.display(), e))?;
    }
    let tmp_path: PathBuf = config_path.with_extension("json.tmp");
    let content = cfg.to_json(true).to_pretty_string();
    fs::write(&tmp_path, content.as_bytes())
        .map_err(|e| format!("Failed to write temp config {}: {}", tmp_path.display(), e))?;
    // On Windows fs::rename fails if target exists, so remove target if needed or replace
    #[cfg(target_os = "windows")]
    {
        if config_path.exists() {
            let _ = fs::remove_file(config_path);
        }
    }
    fs::rename(&tmp_path, config_path)
        .map_err(|e| format!("Failed to commit config {}: {}", config_path.display(), e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_save_and_reload_roundtrip() {
        let dir = env::temp_dir().join("panelmate_hmi_cfg_test");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("config.json");

        let mut cfg = RuntimeConfig::default();
        cfg.read_only = true;
        cfg.setup_pin = "4321".to_string();
        cfg.kiosk_fullscreen = true;
        cfg.driver.driver_type = "pycomm3_dhplus".to_string();
        cfg.driver.pycomm3_dhplus.gateway_ip = Some("192.168.10.5".to_string());
        cfg.driver.pycomm3_dhplus.dhrio_slot = 4;
        cfg.driver.pycomm3_dhplus.default_plc = "PLC1".to_string();
        cfg.driver.pycomm3_dhplus.plcs.insert(
            "PLC1".to_string(),
            DHPlusPLCRoute {
                plc_type: "plc5".to_string(),
                dhplus_node: Some("2".to_string()),
                ..Default::default()
            },
        );

        save_config(&cfg, &path).expect("save");
        let loaded = load_config(&path).expect("load");
        assert!(loaded.read_only);
        assert_eq!(loaded.setup_pin, "4321");
        assert!(loaded.kiosk_fullscreen);
        assert_eq!(loaded.driver.pycomm3_dhplus.gateway_ip.as_deref(), Some("192.168.10.5"));
        assert_eq!(loaded.driver.pycomm3_dhplus.dhrio_slot, 4);
        assert_eq!(loaded.driver.pycomm3_dhplus.plcs["PLC1"].plc_type, "plc5");

        let _ = fs::remove_dir_all(&dir);
    }
}
