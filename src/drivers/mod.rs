//! Abstract PLC driver trait, shared 1756-DHRIO route resolution, and driver factory.

pub mod dhrio_pccc;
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
    /// Optional read-only probe address for connect/diagnostics (defaults to `"S2:0"`).
    pub probe_address: Option<String>,
}

/// Convert an Allen-Bradley DH+ node ID (octal `0..77` or decimal `0..63`) into decimal `0..=63`.
///
/// When `octal` is `true`, bare digits are parsed in base-8 (e.g. `"21"` -> `17`, `"22"` -> `18`,
/// `"23"` -> `19`). When `octal` is `false`, bare digits are parsed in base-10.
///
/// Explicit radix prefixes override the `octal` flag:
/// - `0o` / `0O` (e.g. `"0o21"` -> `17`) always parses as octal.
/// - `dec:` / `d:` (case-insensitive, e.g. `"dec:17"`) always parses as decimal.
pub fn parse_dhplus_node(raw: &str, octal: bool) -> Result<u8, String> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let (digits, effective_octal) = if let Some(rest) = lower.strip_prefix("0o") {
        (rest, true)
    } else if let Some(rest) = lower.strip_prefix("dec:") {
        (rest, false)
    } else if let Some(rest) = lower.strip_prefix("d:") {
        (rest, false)
    } else {
        (trimmed, octal)
    };
    let radix = if effective_octal { 8 } else { 10 };
    let val = u32::from_str_radix(digits, radix).map_err(|_| {
        format!(
            "Invalid {} DH+ node address '{}'",
            if effective_octal { "octal" } else { "decimal" },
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

/// Parse a CIP path string like `192.168.1.10/bp/3/dhrio-a/21` or `192.168.1.10/bp/3/a/0o21`.
///
/// The trailing `<node>` segment is interpreted according to `node_is_octal`:
/// - `true`: octal DH+ station (`0..77`, e.g. `21` -> decimal `17`, `22` -> `18`, `23` -> `19`).
/// - `false`: decimal DH+ station (`0..63`).
///
/// Explicit prefixes (`0o` for octal, `dec:` / `d:` for decimal) on the node segment always
/// override `node_is_octal`. Both `display_path` and `libplctag_path` emit the resolved decimal
/// DH+ node value required on the wire by CIP / `libplctag`.
pub fn parse_dhrio_path_string(
    alias: &str,
    path: &str,
    plc_type: &str,
    node_is_octal: bool,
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
    let dhplus_node_dec = parse_dhplus_node(parts[4], node_is_octal)?;
    let display_path = format!(
        "{}/bp/{}/dhrio-{}/{}",
        parts[0], dhrio_slot, channel_name, dhplus_node_dec
    );
    let dhp_ch = channel_name.to_ascii_uppercase();
    // libplctag's match_dhp_addr_segment() requires `<A|B>:<src_node>:<dest_node>` (two colons).
    // `src_node` is ignored on the wire by libplctag; `dest_node` is decimal 0..63.
    let libplctag_path = format!("1,{},{}:1:{}", dhrio_slot, dhp_ch, dhplus_node_dec);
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
        probe_address: None,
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
            let octal = rcfg.dhplus_node_octal.unwrap_or(cfg.dhplus_nodes_octal);
            let probe_address = rcfg
                .probe_address
                .clone()
                .or_else(|| cfg.probe_address.clone());
            let route = if let Some(ref custom_path) = rcfg.path {
                let mut r = parse_dhrio_path_string(&alias, custom_path, &ptype, octal)?;
                r.probe_address = probe_address;
                r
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
                let node_dec = parse_dhplus_node(node_str, octal)?;
                let (gateway_ip, gateway_port) = split_host_port(gw);
                let display_path =
                    format!("{}/bp/{}/dhrio-{}/{}", gw.trim(), slot, channel_name, node_dec);
                let dhp_ch = channel_name.to_ascii_uppercase();
                let libplctag_path = format!("1,{},{}:1:{}", slot, dhp_ch, node_dec);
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
                    probe_address,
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
        let mut route = parse_dhrio_path_string(
            &default_alias,
            &cfg.path,
            &cfg.plc_type,
            cfg.dhplus_nodes_octal,
        )?;
        route.probe_address = cfg.probe_address.clone();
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
        "pycomm3_dhplus" | "dhrio" | "libplctag" | "native_pccc" => {
            let force_native = cfg.driver_type.trim().eq_ignore_ascii_case("native_pccc")
                || matches!(
                    cfg.pycomm3_dhplus.backend.trim().to_ascii_lowercase().as_str(),
                    "native" | "native_pccc"
                );
            #[cfg(feature = "libplctag")]
            {
                if !force_native {
                    let drv = libplctag_driver::LibPlcTagDhrioDriver::new(
                        &cfg.pycomm3_dhplus,
                        read_only,
                    )?;
                    return Ok(Arc::new(drv));
                }
            }
            let _ = force_native;
            let drv = dhrio_pccc::NativeDhrioPcccDriver::new(&cfg.pycomm3_dhplus, read_only)?;
            Ok(Arc::new(drv))
        }
        other => Err(format!(
            "Unsupported driver type '{}'. Supported drivers: 'mock', 'pycomm3_dhplus' (1756-DHRIO), 'libplctag', 'native_pccc'.",
            other
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DHPlusPLCRoute;

    #[test]
    fn maps_octal_dhplus_nodes_21_22_23_to_decimal_17_18_19() {
        assert_eq!(parse_dhplus_node("1", true).unwrap(), 1);
        assert_eq!(parse_dhplus_node("2", true).unwrap(), 2);
        assert_eq!(parse_dhplus_node("21", true).unwrap(), 17);
        assert_eq!(parse_dhplus_node("22", true).unwrap(), 18);
        assert_eq!(parse_dhplus_node("23", true).unwrap(), 19);

        // Explicit radix prefixes override the default flag
        assert_eq!(parse_dhplus_node("0o21", false).unwrap(), 17);
        assert_eq!(parse_dhplus_node("0O23", false).unwrap(), 19);
        assert_eq!(parse_dhplus_node("dec:17", true).unwrap(), 17);
        assert_eq!(parse_dhplus_node("d:21", true).unwrap(), 21);

        // Decimal mode leaves 21/22/23 as decimal
        assert_eq!(parse_dhplus_node("21", false).unwrap(), 21);
        assert_eq!(parse_dhplus_node("22", false).unwrap(), 22);
        assert_eq!(parse_dhplus_node("23", false).unwrap(), 23);

        // Invalid octal digit rejected in octal mode
        assert!(parse_dhplus_node("28", true).is_err());
    }

    #[test]
    fn parse_dhrio_path_string_respects_octal_and_decimal_modes() {
        let r_b = parse_dhrio_path_string("B", "192.168.1.1/bp/5/dhrio-a/21", "slc500", true)
            .unwrap();
        assert_eq!(r_b.dhplus_node_dec, 17);
        assert_eq!(r_b.libplctag_path, "1,5,A:1:17");
        assert_eq!(r_b.display_path, "192.168.1.1/bp/5/dhrio-a/17");

        let r_s = parse_dhrio_path_string("S", "192.168.1.1/bp/5/dhrio-a/22", "slc500", true)
            .unwrap();
        assert_eq!(r_s.dhplus_node_dec, 18);
        assert_eq!(r_s.libplctag_path, "1,5,A:1:18");

        let r_t = parse_dhrio_path_string("T", "192.168.1.1/bp/5/dhrio-a/23", "slc500", true)
            .unwrap();
        assert_eq!(r_t.dhplus_node_dec, 19);
        assert_eq!(r_t.libplctag_path, "1,5,A:1:19");

        // Channel B uses B:1:<node_dec>
        let r_chb = parse_dhrio_path_string("CHB", "192.168.1.1/bp/5/dhrio-b/10", "plc5", true)
            .unwrap();
        assert_eq!(r_chb.dhplus_node_dec, 8);
        assert_eq!(r_chb.libplctag_path, "1,5,B:1:8");

        // Decimal mode preserves literal decimal node
        let r_dec = parse_dhrio_path_string("T", "192.168.1.1/bp/5/dhrio-a/23", "slc500", false)
            .unwrap();
        assert_eq!(r_dec.dhplus_node_dec, 23);
        assert_eq!(r_dec.libplctag_path, "1,5,A:1:23");

        // Explicit 0o prefix overrides decimal mode
        let r_pref =
            parse_dhrio_path_string("T", "192.168.1.1/bp/5/dhrio-a/0o23", "slc500", false).unwrap();
        assert_eq!(r_pref.dhplus_node_dec, 19);
        assert_eq!(r_pref.libplctag_path, "1,5,A:1:19");
    }

    #[test]
    fn resolve_dhrio_routes_propagates_octal_and_probe_address() {
        let mut cfg = DHPlusDriverConfig::default();
        cfg.gateway_ip = Some("192.168.1.1".to_string());
        cfg.dhrio_slot = 5;
        cfg.dhrio_channel = "a".to_string();
        cfg.dhplus_nodes_octal = true;
        cfg.default_plc = "A".to_string();
        cfg.plcs.insert(
            "A".to_string(),
            DHPlusPLCRoute {
                plc_type: "plc5".to_string(),
                dhplus_node: Some("1".to_string()),
                probe_address: Some("N7:0".to_string()),
                ..Default::default()
            },
        );
        cfg.plcs.insert(
            "B".to_string(),
            DHPlusPLCRoute {
                plc_type: "slc500".to_string(),
                path: Some("192.168.1.1/bp/5/dhrio-a/21".to_string()),
                ..Default::default()
            },
        );
        cfg.plcs.insert(
            "S".to_string(),
            DHPlusPLCRoute {
                plc_type: "slc500".to_string(),
                dhplus_node: Some("22".to_string()),
                ..Default::default()
            },
        );
        cfg.plcs.insert(
            "T".to_string(),
            DHPlusPLCRoute {
                plc_type: "slc500".to_string(),
                dhplus_node: Some("23".to_string()),
                ..Default::default()
            },
        );

        let (routes, def) = resolve_dhrio_routes(&cfg).unwrap();
        assert_eq!(def, "A");
        assert_eq!(routes["A"].dhplus_node_dec, 1);
        assert_eq!(routes["A"].libplctag_path, "1,5,A:1:1");
        assert_eq!(routes["A"].probe_address.as_deref(), Some("N7:0"));
        assert_eq!(routes["B"].dhplus_node_dec, 17);
        assert_eq!(routes["B"].libplctag_path, "1,5,A:1:17");
        assert_eq!(routes["S"].dhplus_node_dec, 18);
        assert_eq!(routes["S"].libplctag_path, "1,5,A:1:18");
        assert_eq!(routes["T"].dhplus_node_dec, 19);
        assert_eq!(routes["T"].libplctag_path, "1,5,A:1:19");
    }
}
