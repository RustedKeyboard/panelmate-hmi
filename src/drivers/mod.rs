//! Abstract PLC driver trait, shared 1756-DHRIO route resolution, and driver factory.

pub mod dhrio_pccc;
#[cfg(feature = "libplctag")]
pub mod libplctag_driver;
pub mod mock;

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::config::{DHPlusDriverConfig, DriverConfig};
use crate::json::JsonValue;

#[derive(Debug, Clone)]
pub struct RouteTestResult {
    pub alias: String,
    pub plc_type: String,
    pub cip_path: String,
    pub ok: bool,
    pub detail: String,
    pub backend: String,
}

impl RouteTestResult {
    pub fn to_json(&self) -> JsonValue {
        JsonValue::from_pairs([
            ("alias", JsonValue::from(self.alias.as_str())),
            ("plc_type", JsonValue::from(self.plc_type.as_str())),
            ("cip_path", JsonValue::from(self.cip_path.as_str())),
            ("ok", JsonValue::Bool(self.ok)),
            ("detail", JsonValue::from(self.detail.as_str())),
            ("backend", JsonValue::from(self.backend.as_str())),
        ])
    }
}

#[allow(dead_code)]
pub trait PlcDriver: Send + Sync {
    fn driver_name(&self) -> &'static str;
    fn is_connected(&self) -> bool;
    fn last_error(&self) -> Option<String>;
    fn is_read_only(&self) -> bool;
    fn set_read_only(&self, read_only: bool);
    fn connect(&self) -> Result<(), String>;
    fn disconnect(&self);
    fn read(&self, addresses: &[String]) -> Result<BTreeMap<String, JsonValue>, String>;
    fn write(&self, address: &str, value: &JsonValue) -> Result<bool, String>;
    fn get_status(&self) -> JsonValue;
    fn test_routes(&self) -> Vec<RouteTestResult>;

    /// Simulator-only hook (no-op on live PLC drivers).
    fn set_fault_mode(&self, _disconnected: bool, _reason: &str) -> Result<(), String> {
        Err("Fault simulation is only available in mock driver mode.".to_string())
    }
}

/// Resolved 1756-DHRIO route for one logical PLC alias.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ResolvedDhrioRoute {
    pub alias: String,
    pub gateway_ip: String,
    pub gateway_port: u16,
    pub dhrio_slot: u8,
    pub channel_port: u8, // 2 = Channel A, 3 = Channel B
    pub channel_name: String,
    pub dhplus_node_dec: u8,
    pub plc_type: String, // "plc5" or "slc500"
    pub display_path: String,
    pub libplctag_path: String,
}

/// Convert an Allen-Bradley DH+ node ID (octal 0..77 or decimal 0..63) into decimal `0..=63`.
pub fn parse_dhplus_node(raw: &str, octal: bool) -> Result<u8, String> {
    let trimmed = raw.trim();
    let radix = if octal { 8 } else { 10 };
    let val = u32::from_str_radix(trimmed, radix).map_err(|_| {
        format!(
            "Invalid {} DH+ node address '{}'",
            if octal { "octal" } else { "decimal" },
            raw
        )
    })?;
    if val > 63 {
        return Err(format!(
            "DH+ node '{}' (decimal {}) is out of valid range 0..63 (octal 0..77)",
            raw, val
        ));
    }
    Ok(val as u8)
}

/// Split a `host[:port]` string into `(host, port)` defaulting to `44818`.
pub fn split_host_port(raw: &str) -> (String, u16) {
    let s = raw.trim();
    if let Some((h, p)) = s.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return (h.to_string(), port);
        }
    }
    (s.to_string(), 44818)
}

/// Parse a CIP path string like `192.168.1.10/bp/3/dhrio-a/2` or `192.168.1.10/bp/3/a/2`.
pub fn parse_dhrio_path_string(
    alias: &str,
    path: &str,
    plc_type: &str,
) -> Result<ResolvedDhrioRoute, String> {
    let parts: Vec<&str> = path.trim().split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() < 5 {
        return Err(format!(
            "Invalid 1756-DHRIO CIP path '{}' (expected <gateway_ip>/bp/<slot>/dhrio-<a|b>/<node>)",
            path
        ));
    }
    let (gateway_ip, gateway_port) = split_host_port(parts[0]);
    let dhrio_slot: u8 = parts[2]
        .parse::<u8>()
        .map_err(|_| format!("Invalid DHRIO slot '{}' in path '{}'", parts[2], path))?;
    let ch_low = parts[3].to_lowercase();
    let (channel_port, channel_name) = match ch_low.as_str() {
        "a" | "dhrio-a" | "dhp-a" | "ch-a" | "2" => (2u8, "a".to_string()),
        "b" | "dhrio-b" | "dhp-b" | "ch-b" | "3" => (3u8, "b".to_string()),
        _ => {
            return Err(format!(
                "Invalid 1756-DHRIO channel '{}' in path '{}' (use dhrio-a or dhrio-b)",
                parts[3], path
            ))
        }
    };
    let dhplus_node_dec = parse_dhplus_node(parts[4], false)?;
    let display_path = format!(
        "{}/bp/{}/dhrio-{}/{}",
        parts[0], dhrio_slot, channel_name, dhplus_node_dec
    );
    let libplctag_path = format!("1,{},{},{}", dhrio_slot, channel_port, dhplus_node_dec);
    Ok(ResolvedDhrioRoute {
        alias: alias.to_uppercase(),
        gateway_ip,
        gateway_port,
        dhrio_slot,
        channel_port,
        channel_name,
        dhplus_node_dec,
        plc_type: plc_type.to_lowercase(),
        display_path,
        libplctag_path,
    })
}

/// Resolve all configured 1756-DHRIO PLC routes and the default PLC alias.
pub fn resolve_dhrio_routes(
    cfg: &DHPlusDriverConfig,
) -> Result<(BTreeMap<String, ResolvedDhrioRoute>, String), String> {
    let mut routes = BTreeMap::new();
    if !cfg.plcs.is_empty() {
        for (raw_alias, rcfg) in &cfg.plcs {
            let alias = raw_alias.trim().to_uppercase();
            let ptype = if rcfg.plc_type.is_empty() {
                cfg.plc_type.clone()
            } else {
                rcfg.plc_type.to_lowercase()
            };
            let route = if let Some(ref custom_path) = rcfg.path {
                parse_dhrio_path_string(&alias, custom_path, &ptype)?
            } else {
                let gw = cfg.gateway_ip.as_deref().ok_or_else(|| {
                    format!("PLC route '{}' requires 'gateway_ip' or explicit 'path'", alias)
                })?;
                let node_str = rcfg.dhplus_node.as_deref().ok_or_else(|| {
                    format!("PLC route '{}' requires 'dhplus_node' or explicit 'path'", alias)
                })?;
                let slot = rcfg.dhrio_slot.unwrap_or(cfg.dhrio_slot);
                let ch = rcfg
                    .dhrio_channel
                    .as_deref()
                    .unwrap_or(&cfg.dhrio_channel)
                    .trim()
                    .to_lowercase();
                let (channel_port, channel_name) = match ch.as_str() {
                    "a" | "dhrio-a" | "2" => (2u8, "a".to_string()),
                    "b" | "dhrio-b" | "3" => (3u8, "b".to_string()),
                    _ => return Err(format!("1756-DHRIO channel must be 'a' or 'b', got '{}'", ch)),
                };
                let octal = rcfg.dhplus_node_octal.unwrap_or(cfg.dhplus_nodes_octal);
                let node_dec = parse_dhplus_node(node_str, octal)?;
                let (gateway_ip, gateway_port) = split_host_port(gw);
                let display_path =
                    format!("{}/bp/{}/dhrio-{}/{}", gw.trim(), slot, channel_name, node_dec);
                let libplctag_path = format!("1,{},{},{}", slot, channel_port, node_dec);
                ResolvedDhrioRoute {
                    alias: alias.clone(),
                    gateway_ip,
                    gateway_port,
                    dhrio_slot: slot,
                    channel_port,
                    channel_name,
                    dhplus_node_dec: node_dec,
                    plc_type: ptype,
                    display_path,
                    libplctag_path,
                }
            };
            routes.insert(alias, route);
        }
        let default_alias = if !cfg.default_plc.trim().is_empty() {
            let def = cfg.default_plc.trim().to_uppercase();
            if !routes.contains_key(&def) {
                return Err(format!(
                    "default_plc '{}' is not present in configured plcs",
                    def
                ));
            }
            def
        } else {
            routes.keys().next().cloned().unwrap_or_else(|| "DEFAULT".to_string())
        };
        Ok((routes, default_alias))
    } else {
        let default_alias = if cfg.default_plc.trim().is_empty() {
            "DEFAULT".to_string()
        } else {
            cfg.default_plc.trim().to_uppercase()
        };
        let route = parse_dhrio_path_string(&default_alias, &cfg.path, &cfg.plc_type)?;
        routes.insert(default_alias.clone(), route);
        Ok((routes, default_alias))
    }
}

/// Normalize shorthand binary addresses (`B10/33` -> `B10:2/1`).
pub fn normalize_shorthand_bit_address(address: &str) -> String {
    let addr = address.trim().to_uppercase();
    let bytes = addr.as_bytes();
    if bytes.len() >= 4 && (bytes[0] == b'B' || bytes[0] == b'N') && !addr.contains(':') {
        if let Some((left, right)) = addr[1..].split_once('/') {
            if !left.is_empty()
                && left.chars().all(|c| c.is_ascii_digit())
                && !right.is_empty()
                && right.chars().all(|c| c.is_ascii_digit())
            {
                if let Ok(bit_pos) = right.parse::<u32>() {
                    let word = bit_pos / 16;
                    let bit = bit_pos % 16;
                    return format!("{}{}:{}/{}", bytes[0] as char, left, word, bit);
                }
            }
        }
    }
    addr
}

/// Split an optional logical PLC alias prefix (`AUX.F8:4` -> `("AUX", "F8:4")`).
/// Timer/counter sub-fields (`T4:0.ACC`) are NOT split because their prefix contains `:`.
pub fn split_plc_alias(address: &str, default_alias: &str) -> (String, String) {
    let addr = address.trim().to_uppercase();
    if let Some((prefix, rest)) = addr.split_once('.') {
        if !prefix.is_empty() && !prefix.contains(':') && !prefix.contains('/') {
            return (prefix.to_string(), rest.to_string());
        }
    }
    (default_alias.to_string(), addr)
}

/// Report which DHRIO backend is compiled into this binary.
pub fn compiled_dhrio_backend() -> &'static str {
    #[cfg(feature = "libplctag")]
    {
        "libplctag"
    }
    #[cfg(not(feature = "libplctag"))]
    {
        "native_pccc"
    }
}

/// Factory returning the configured `PlcDriver` instance.
pub fn create_driver(cfg: &DriverConfig, read_only: bool) -> Result<Arc<dyn PlcDriver>, String> {
    match cfg.driver_type.trim().to_lowercase().as_str() {
        "mock" => Ok(Arc::new(mock::MockDriver::new(
            cfg.mock.simulate_process,
            read_only,
        ))),
        "pycomm3_dhplus" | "dhrio" | "libplctag" => {
            #[cfg(feature = "libplctag")]
            {
                if cfg.pycomm3_dhplus.backend != "native" {
                    let drv = libplctag_driver::LibPlcTagDhrioDriver::new(
                        &cfg.pycomm3_dhplus,
                        read_only,
                    )?;
                    return Ok(Arc::new(drv));
                }
            }
            let drv = dhrio_pccc::NativeDhrioPcccDriver::new(&cfg.pycomm3_dhplus, read_only)?;
            Ok(Arc::new(drv))
        }
        other => Err(format!(
            "Unsupported driver type '{}'. Supported drivers: 'mock', 'pycomm3_dhplus' (1756-DHRIO).",
            other
        )),
    }
}
