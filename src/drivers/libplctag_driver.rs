//! Battle-tested `libplctag` C-library driver (enabled via `--features libplctag`)
//! for Allen-Bradley ControlLogix `1756-DHRIO` -> DH+ -> PLC-5 (files 0..999) / SLC 500.
//!
//! When built with `LIBPLCTAG_STATIC=1`, `libplctag` is statically linked straight into
//! `PanelMateHMI.exe` so no external DLLs are required on the shop-floor PC.

use std::collections::{BTreeMap, HashMap};
#[cfg(feature = "libplctag")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "libplctag")]
use std::sync::Mutex;

#[cfg(feature = "libplctag")]
use plctag::RawTag;

#[cfg(feature = "libplctag")]
use crate::config::DHPlusDriverConfig;
use crate::drivers::dhrio_pccc::{parse_plc_address, ParsedPlcAddress};
use crate::drivers::ResolvedDhrioRoute;
#[cfg(feature = "libplctag")]
use crate::drivers::{resolve_dhrio_routes, split_plc_alias, PlcDriver, RouteTestResult};
use crate::json::JsonValue;

/// Default read-only processor status probe address used when a route does not configure `probe_address`.
pub const DEFAULT_PROBE_ADDRESS: &str = "S2:0";

/// Map PanelMate PLC type strings to `libplctag`'s `plc=` parameter.
#[allow(dead_code)]
pub fn libplctag_plc_type(plc_type: &str) -> &'static str {
    match plc_type.trim().to_ascii_lowercase().as_str() {
        "slc500" | "slc" => "slc500",
        "controllogix" | "logix" => "controllogix",
        "micrologix" => "micrologix",
        _ => "plc5",
    }
}

/// Return the explicit PCCC element size (bytes) for a parsed PLC-5 / SLC 500 address:
/// `4` for floating-point (`F`) files, `2` for 16-bit word/int/status/bit files (`N`, `S`, `B`, etc.).
#[allow(dead_code)]
pub fn elem_size_for_address(parsed: &ParsedPlcAddress) -> u8 {
    if parsed.file_type == 'F' {
        4
    } else {
        2
    }
}

/// Resolve the effective read-only probe address for a route (per-route `probe_address` or `"S2:0"`).
#[allow(dead_code)]
pub fn resolve_probe_address(route: &ResolvedDhrioRoute) -> String {
    route
        .probe_address
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_uppercase())
        .unwrap_or_else(|| DEFAULT_PROBE_ADDRESS.to_string())
}

fn format_gateway(route: &ResolvedDhrioRoute) -> String {
    if route.gateway_port != 44818 {
        format!("{}:{}", route.gateway_ip, route.gateway_port)
    } else {
        route.gateway_ip.clone()
    }
}

/// Build a `libplctag` connection string with explicit `elem_size` and `elem_count=1`.
///
/// For `1756-DHRIO` DH+ routes (`path=1,<slot>,A:1:<node>` / `B:1:<node>`), `libplctag`
/// automatically opens a connected CIP session to the DHRIO DH+ Channel Object (`0xA6`),
/// so `use_connected_msg=1` is omitted.
#[allow(dead_code)]
pub fn build_tag_string(route: &ResolvedDhrioRoute, parsed: &ParsedPlcAddress) -> String {
    let gateway = format_gateway(route);
    let plc = libplctag_plc_type(&route.plc_type);
    let elem_size = elem_size_for_address(parsed);
    let name = parsed.normalized.as_str();
    format!(
        "protocol=ab-eip&gateway={}&path={}&plc={}&elem_size={}&elem_count=1&name={}",
        gateway, route.libplctag_path, plc, elem_size, name
    )
}

/// Build a `libplctag` read-only probe string using the route's optional `probe_address`
/// (falling back to `S2:0`) with explicit `elem_size` and `elem_count=1`.
#[allow(dead_code)]
pub fn build_probe_string(route: &ResolvedDhrioRoute) -> String {
    let probe_addr = resolve_probe_address(route);
    if let Ok(parsed) = parse_plc_address(&probe_addr) {
        return build_tag_string(route, &parsed);
    }
    let gateway = format_gateway(route);
    let plc = libplctag_plc_type(&route.plc_type);
    format!(
        "protocol=ab-eip&gateway={}&path={}&plc={}&elem_size=2&elem_count=1&name={}",
        gateway, route.libplctag_path, plc, probe_addr
    )
}

/// Compute a deterministic route fingerprint used to invalidate cached `RawTag` handles
/// whenever any route/config parameter changes.
#[allow(dead_code)]
pub fn route_cache_fingerprint(route: &ResolvedDhrioRoute) -> String {
    format!(
        "{}:{}:{}:{}:{}",
        route.alias,
        format_gateway(route),
        route.libplctag_path,
        libplctag_plc_type(&route.plc_type),
        route.dhplus_node_dec
    )
}

#[allow(dead_code)]
struct CachedTagEntry<T> {
    alias: String,
    route_fingerprint: String,
    tag_str: String,
    tag: T,
}

/// Route-aware tag handle cache that automatically invalidates stale entries when
/// a route's gateway, CIP path, DH+ node, PLC type, or tag string changes.
#[allow(dead_code)]
pub struct RouteTagCache<T> {
    entries: HashMap<String, CachedTagEntry<T>>,
}

#[allow(dead_code)]
impl<T> RouteTagCache<T> {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn remove(&mut self, key: &str) -> Option<T> {
        self.entries.remove(key).map(|e| e.tag)
    }

    /// Drop all cached tag handles associated with a PLC alias.
    pub fn invalidate_alias(&mut self, alias: &str) {
        self.entries.retain(|_, v| v.alias != alias);
    }

    /// Return a cached handle only if its route fingerprint and exact `tag_str` still match.
    /// If the cached handle is stale, it is evicted immediately so callers create a fresh one.
    pub fn get_valid_or_evict(
        &mut self,
        key: &str,
        route: &ResolvedDhrioRoute,
        tag_str: &str,
    ) -> Option<&T> {
        let expected_fp = route_cache_fingerprint(route);
        let is_valid = self
            .entries
            .get(key)
            .map(|e| e.route_fingerprint == expected_fp && e.tag_str == tag_str)
            .unwrap_or(false);
        if !is_valid {
            self.entries.remove(key);
            return None;
        }
        self.entries.get(key).map(|e| &e.tag)
    }

    pub fn insert(&mut self, key: String, route: &ResolvedDhrioRoute, tag_str: String, tag: T) {
        self.entries.insert(
            key,
            CachedTagEntry {
                alias: route.alias.clone(),
                route_fingerprint: route_cache_fingerprint(route),
                tag_str,
                tag,
            },
        );
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Per-alias connectivity and last diagnostic error tracked by the driver.
#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct RouteRuntimeStatus {
    pub connected: bool,
    pub last_error: Option<String>,
}

/// Build the structured status JSON for `LibPlcTagDhrioDriver`, reporting per-alias
/// connectivity rather than mirroring the aggregate `connected` boolean onto every route.
#[allow(dead_code)]
pub fn build_status_json(
    routes: &BTreeMap<String, ResolvedDhrioRoute>,
    route_status: &BTreeMap<String, RouteRuntimeStatus>,
    connected: bool,
    read_only: bool,
    default_plc: &str,
    last_error: Option<&str>,
) -> JsonValue {
    let mut routes_obj = BTreeMap::new();
    let mut all_connected = !routes.is_empty();
    for (alias, r) in routes {
        let rs = route_status.get(alias);
        let alias_connected = rs.map(|s| s.connected).unwrap_or(false);
        if !alias_connected {
            all_connected = false;
        }
        let alias_error = rs
            .and_then(|s| s.last_error.as_deref())
            .map(JsonValue::from)
            .unwrap_or(JsonValue::Null);
        routes_obj.insert(
            alias.clone(),
            JsonValue::from_pairs([
                ("path", JsonValue::from(r.display_path.as_str())),
                ("libplctag_path", JsonValue::from(r.libplctag_path.as_str())),
                ("dhplus_node_dec", JsonValue::from(r.dhplus_node_dec as i64)),
                ("plc_type", JsonValue::from(r.plc_type.as_str())),
                ("probe_address", JsonValue::from(resolve_probe_address(r).as_str())),
                ("connected", JsonValue::Bool(alias_connected)),
                ("last_error", alias_error),
            ]),
        );
    }
    JsonValue::from_pairs([
        ("driver", JsonValue::from("libplctag")),
        ("backend", JsonValue::from("libplctag")),
        ("connected", JsonValue::Bool(connected)),
        ("all_routes_connected", JsonValue::Bool(all_connected)),
        ("read_only", JsonValue::Bool(read_only)),
        ("default_plc", JsonValue::from(default_plc)),
        ("routes", JsonValue::Object(routes_obj)),
        (
            "last_error",
            last_error.map(JsonValue::from).unwrap_or(JsonValue::Null),
        ),
    ])
}

#[cfg(feature = "libplctag")]
struct LibPlcTagState {
    connected: bool,
    last_error: Option<String>,
    route_status: BTreeMap<String, RouteRuntimeStatus>,
    tags: RouteTagCache<RawTag>,
}

#[cfg(feature = "libplctag")]
pub struct LibPlcTagDhrioDriver {
    routes: BTreeMap<String, ResolvedDhrioRoute>,
    default_plc: String,
    timeout_ms: u32,
    read_only: AtomicBool,
    state: Mutex<LibPlcTagState>,
}

#[cfg(feature = "libplctag")]
impl LibPlcTagDhrioDriver {
    pub fn new(cfg: &DHPlusDriverConfig, read_only: bool) -> Result<Self, String> {
        let (routes, default_plc) = resolve_dhrio_routes(cfg)?;
        let timeout_ms = (cfg.timeout.clamp(0.5, 30.0) * 1000.0) as u32;
        let mut route_status = BTreeMap::new();
        for alias in routes.keys() {
            route_status.insert(alias.clone(), RouteRuntimeStatus::default());
        }
        Ok(Self {
            routes,
            default_plc,
            timeout_ms,
            read_only: AtomicBool::new(read_only),
            state: Mutex::new(LibPlcTagState {
                connected: false,
                last_error: None,
                route_status,
                tags: RouteTagCache::new(),
            }),
        })
    }

    pub fn build_tag_string(route: &ResolvedDhrioRoute, parsed: &ParsedPlcAddress) -> String {
        self::build_tag_string(route, parsed)
    }

    pub fn build_probe_string(route: &ResolvedDhrioRoute) -> String {
        self::build_probe_string(route)
    }

    fn format_route_failure(
        op: &str,
        alias: &str,
        route: &ResolvedDhrioRoute,
        tag_str: &str,
        reason: &str,
    ) -> String {
        format!(
            "libplctag {} failed for route '{}' (libplctag_path={}, dhplus_node_dec={}, tag='{}'): {}",
            op, alias, route.libplctag_path, route.dhplus_node_dec, tag_str, reason
        )
    }
}

#[cfg(feature = "libplctag")]
impl PlcDriver for LibPlcTagDhrioDriver {
    fn driver_name(&self) -> &'static str {
        "libplctag"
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
        let mut guard = self.state.lock().unwrap();
        let st = &mut *guard;
        st.tags.clear();
        for rs in st.route_status.values_mut() {
            rs.connected = false;
            rs.last_error = None;
        }

        let mut ok_any = false;
        let mut errors = Vec::new();
        for (alias, route) in &self.routes {
            let probe = Self::build_probe_string(route);
            match RawTag::new(probe.clone(), self.timeout_ms) {
                Ok(tag) => {
                    let status = tag.read(self.timeout_ms);
                    if status.is_ok() {
                        ok_any = true;
                        st.route_status.insert(
                            alias.clone(),
                            RouteRuntimeStatus {
                                connected: true,
                                last_error: None,
                            },
                        );
                    } else {
                        let detail = Self::format_route_failure(
                            "connect probe read",
                            alias,
                            route,
                            &probe,
                            &format!("status {:?}", status),
                        );
                        eprintln!("[WARN] {}", detail);
                        st.route_status.insert(
                            alias.clone(),
                            RouteRuntimeStatus {
                                connected: false,
                                last_error: Some(detail.clone()),
                            },
                        );
                        errors.push(detail);
                    }
                }
                Err(err) => {
                    let detail = Self::format_route_failure(
                        "connect probe create",
                        alias,
                        route,
                        &probe,
                        &format!("{:?}", err),
                    );
                    eprintln!("[WARN] {}", detail);
                    st.route_status.insert(
                        alias.clone(),
                        RouteRuntimeStatus {
                            connected: false,
                            last_error: Some(detail.clone()),
                        },
                    );
                    errors.push(detail);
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
        let mut guard = self.state.lock().unwrap();
        let st = &mut *guard;
        st.tags.clear();
        st.connected = false;
        for rs in st.route_status.values_mut() {
            rs.connected = false;
        }
    }

    fn read(&self, addresses: &[String]) -> Result<BTreeMap<String, JsonValue>, String> {
        let mut guard = self.state.lock().unwrap();
        let st = &mut *guard;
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
            let tag_str = Self::build_tag_string(route, &parsed);

            if st.tags.get_valid_or_evict(&key, route, &tag_str).is_none() {
                let tag = RawTag::new(tag_str.clone(), self.timeout_ms).map_err(|e| {
                    let msg = Self::format_route_failure(
                        &format!("create '{}'", key),
                        &alias,
                        route,
                        &tag_str,
                        &format!("{:?}", e),
                    );
                    eprintln!("[WARN] {}", msg);
                    st.route_status.insert(
                        alias.clone(),
                        RouteRuntimeStatus {
                            connected: false,
                            last_error: Some(msg.clone()),
                        },
                    );
                    st.connected = st.route_status.values().any(|r| r.connected);
                    st.last_error = Some(msg.clone());
                    msg
                })?;
                st.tags.insert(key.clone(), route, tag_str.clone(), tag);
            }
            let read_result = {
                let tag = st
                    .tags
                    .get_valid_or_evict(&key, route, &tag_str)
                    .expect("tag just validated or inserted");
                let status = tag.read(self.timeout_ms);
                if !status.is_ok() {
                    Err(format!("status {:?}", status))
                } else if parsed.bit.is_some() {
                    tag.get_bit(0)
                        .map(|b| JsonValue::Int(if b { 1 } else { 0 }))
                        .map_err(|e| format!("get_bit failed: {:?}", e))
                } else if parsed.file_type == 'F' {
                    tag.get_f32(0)
                        .map(|f| JsonValue::Float(f as f64))
                        .map_err(|e| format!("get_f32 failed: {:?}", e))
                } else {
                    tag.get_i16(0)
                        .map(|n| JsonValue::Int(n as i64))
                        .map_err(|e| format!("get_i16 failed: {:?}", e))
                }
            };
            match read_result {
                Ok(val) => {
                    st.route_status.insert(
                        alias.clone(),
                        RouteRuntimeStatus {
                            connected: true,
                            last_error: None,
                        },
                    );
                    out.insert(key, val);
                }
                Err(reason) => {
                    st.tags.remove(&key);
                    let msg = Self::format_route_failure(
                        &format!("read '{}'", key),
                        &alias,
                        route,
                        &tag_str,
                        &reason,
                    );
                    eprintln!("[WARN] {}", msg);
                    st.route_status.insert(
                        alias.clone(),
                        RouteRuntimeStatus {
                            connected: false,
                            last_error: Some(msg.clone()),
                        },
                    );
                    st.connected = st.route_status.values().any(|r| r.connected);
                    st.last_error = Some(msg.clone());
                    return Err(msg);
                }
            }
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
        let mut guard = self.state.lock().unwrap();
        let st = &mut *guard;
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
        let tag_str = Self::build_tag_string(route, &parsed);

        if st.tags.get_valid_or_evict(&key, route, &tag_str).is_none() {
            let tag = RawTag::new(tag_str.clone(), self.timeout_ms).map_err(|e| {
                let msg = Self::format_route_failure(
                    &format!("create '{}'", key),
                    &alias,
                    route,
                    &tag_str,
                    &format!("{:?}", e),
                );
                eprintln!("[WARN] {}", msg);
                msg
            })?;
            st.tags.insert(key.clone(), route, tag_str.clone(), tag);
        }
        let write_result = {
            let tag = st
                .tags
                .get_valid_or_evict(&key, route, &tag_str)
                .expect("tag just validated or inserted");
            let set_res = if parsed.bit.is_some() {
                tag.set_bit(0, value.is_truthy())
                    .map_err(|e| format!("set_bit failed: {:?}", e))
            } else if parsed.file_type == 'F' {
                tag.set_f32(0, value.as_f64().unwrap_or(0.0) as f32)
                    .map_err(|e| format!("set_f32 failed: {:?}", e))
            } else {
                tag.set_i16(0, value.as_i64().unwrap_or(0) as i16)
                    .map_err(|e| format!("set_i16 failed: {:?}", e))
            };
            set_res.and_then(|_| {
                let status = tag.write(self.timeout_ms);
                if status.is_ok() {
                    Ok(())
                } else {
                    Err(format!("status {:?}", status))
                }
            })
        };
        if let Err(reason) = write_result {
            st.tags.remove(&key);
            let msg = Self::format_route_failure(
                &format!("write '{}'", key),
                &alias,
                route,
                &tag_str,
                &reason,
            );
            eprintln!("[WARN] {}", msg);
            return Err(msg);
        }
        Ok(true)
    }

    fn get_status(&self) -> JsonValue {
        let st = self.state.lock().unwrap();
        build_status_json(
            &self.routes,
            &st.route_status,
            st.connected,
            self.is_read_only(),
            &self.default_plc,
            st.last_error.as_deref(),
        )
    }

    fn test_routes(&self) -> Vec<RouteTestResult> {
        let test_ms = self.timeout_ms.min(3000);
        let mut results = Vec::new();
        for (alias, route) in &self.routes {
            let probe_addr = resolve_probe_address(route);
            let probe = Self::build_probe_string(route);
            match RawTag::new(probe.clone(), test_ms) {
                Ok(tag) => {
                    let status = tag.read(test_ms);
                    if status.is_ok() {
                        results.push(RouteTestResult {
                            alias: alias.clone(),
                            plc_type: route.plc_type.clone(),
                            cip_path: route.display_path.clone(),
                            ok: true,
                            detail: format!(
                                "libplctag 1756-DHRIO probe read {} succeeded (path={}, node_dec={})",
                                probe_addr, route.libplctag_path, route.dhplus_node_dec
                            ),
                            backend: "libplctag".to_string(),
                        });
                    } else {
                        let detail = Self::format_route_failure(
                            "test_routes probe read",
                            alias,
                            route,
                            &probe,
                            &format!("status {:?}", status),
                        );
                        eprintln!("[WARN] {}", detail);
                        results.push(RouteTestResult {
                            alias: alias.clone(),
                            plc_type: route.plc_type.clone(),
                            cip_path: route.display_path.clone(),
                            ok: false,
                            detail,
                            backend: "libplctag".to_string(),
                        });
                    }
                }
                Err(err) => {
                    let detail = Self::format_route_failure(
                        "test_routes probe create",
                        alias,
                        route,
                        &probe,
                        &format!("{:?}", err),
                    );
                    eprintln!("[WARN] {}", detail);
                    results.push(RouteTestResult {
                        alias: alias.clone(),
                        plc_type: route.plc_type.clone(),
                        cip_path: route.display_path.clone(),
                        ok: false,
                        detail,
                        backend: "libplctag".to_string(),
                    });
                }
            }
        }
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_route(
        alias: &str,
        plc_type: &str,
        node_dec: u8,
        probe_address: Option<&str>,
    ) -> ResolvedDhrioRoute {
        ResolvedDhrioRoute {
            alias: alias.to_string(),
            gateway_ip: "192.168.1.1".to_string(),
            gateway_port: 44818,
            dhrio_slot: 5,
            channel_port: 2,
            channel_name: "a".to_string(),
            dhplus_node_dec: node_dec,
            plc_type: plc_type.to_string(),
            display_path: format!("192.168.1.1/bp/5/dhrio-a/{}", node_dec),
            libplctag_path: format!("1,5,A:1:{}", node_dec),
            probe_address: probe_address.map(str::to_string),
        }
    }

    #[test]
    fn build_tag_string_sets_explicit_elem_size_for_plc5_and_slc500() {
        let plc5 = sample_route("A", "plc5", 1, None);
        let slc = sample_route("T", "slc500", 19, None);

        let f_addr = parse_plc_address("F8:4").unwrap();
        let n_addr = parse_plc_address("N7:10").unwrap();
        let s_addr = parse_plc_address("S2:0").unwrap();

        assert_eq!(
            build_tag_string(&plc5, &f_addr),
            "protocol=ab-eip&gateway=192.168.1.1&path=1,5,A:1:1&plc=plc5&elem_size=4&elem_count=1&name=F8:4"
        );
        assert_eq!(
            build_tag_string(&plc5, &n_addr),
            "protocol=ab-eip&gateway=192.168.1.1&path=1,5,A:1:1&plc=plc5&elem_size=2&elem_count=1&name=N7:10"
        );
        assert_eq!(
            build_tag_string(&slc, &s_addr),
            "protocol=ab-eip&gateway=192.168.1.1&path=1,5,A:1:19&plc=slc500&elem_size=2&elem_count=1&name=S2:0"
        );
        assert_eq!(
            build_tag_string(&slc, &f_addr),
            "protocol=ab-eip&gateway=192.168.1.1&path=1,5,A:1:19&plc=slc500&elem_size=4&elem_count=1&name=F8:4"
        );
    }

    #[test]
    fn build_probe_string_uses_optional_route_probe_or_defaults_to_s2_0() {
        let plc5_default = sample_route("A", "plc5", 1, None);
        assert_eq!(
            build_probe_string(&plc5_default),
            "protocol=ab-eip&gateway=192.168.1.1&path=1,5,A:1:1&plc=plc5&elem_size=2&elem_count=1&name=S2:0"
        );

        let plc5_custom = sample_route("BOT", "plc5", 2, Some("N7:0"));
        assert_eq!(
            build_probe_string(&plc5_custom),
            "protocol=ab-eip&gateway=192.168.1.1&path=1,5,A:1:2&plc=plc5&elem_size=2&elem_count=1&name=N7:0"
        );

        let slc_float_probe = sample_route("T", "slc500", 19, Some("F8:0"));
        assert_eq!(
            build_probe_string(&slc_float_probe),
            "protocol=ab-eip&gateway=192.168.1.1&path=1,5,A:1:19&plc=slc500&elem_size=4&elem_count=1&name=F8:0"
        );
    }

    #[test]
    fn route_tag_cache_invalidates_when_route_config_changes() {
        let mut cache: RouteTagCache<u32> = RouteTagCache::new();
        let route_v1 = sample_route("B", "slc500", 21, None);
        let parsed = parse_plc_address("N7:0").unwrap();
        let tag_str_v1 = build_tag_string(&route_v1, &parsed);

        cache.insert("B.N7:0".to_string(), &route_v1, tag_str_v1.clone(), 101);
        assert_eq!(
            cache.get_valid_or_evict("B.N7:0", &route_v1, &tag_str_v1),
            Some(&101)
        );

        // Changing DH+ node from decimal 21 -> 17 (octal 21) must evict stale handle
        let route_v2 = sample_route("B", "slc500", 17, None);
        let tag_str_v2 = build_tag_string(&route_v2, &parsed);
        assert_eq!(
            cache.get_valid_or_evict("B.N7:0", &route_v2, &tag_str_v2),
            None
        );
        assert_eq!(cache.len(), 0);

        cache.insert("B.N7:0".to_string(), &route_v2, tag_str_v2.clone(), 202);
        assert_eq!(
            cache.get_valid_or_evict("B.N7:0", &route_v2, &tag_str_v2),
            Some(&202)
        );

        cache.invalidate_alias("B");
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn build_status_json_tracks_per_route_connectivity_and_true_backend() {
        let mut routes = BTreeMap::new();
        routes.insert("A".to_string(), sample_route("A", "plc5", 1, Some("N7:0")));
        routes.insert("BOT".to_string(), sample_route("BOT", "plc5", 2, None));
        routes.insert("T".to_string(), sample_route("T", "slc500", 19, None));

        let mut route_status = BTreeMap::new();
        route_status.insert(
            "A".to_string(),
            RouteRuntimeStatus {
                connected: true,
                last_error: None,
            },
        );
        route_status.insert(
            "BOT".to_string(),
            RouteRuntimeStatus {
                connected: false,
                last_error: Some("STATUS -29: PLCTAG_ERR_REMOTE_ERR".to_string()),
            },
        );
        route_status.insert(
            "T".to_string(),
            RouteRuntimeStatus {
                connected: false,
                last_error: Some("STATUS -6: PLCTAG_ERR_BAD_GATEWAY".to_string()),
            },
        );

        let status = build_status_json(
            &routes,
            &route_status,
            true,
            true,
            "A",
            Some("partial route failures"),
        );

        assert_eq!(status.get_str("driver"), Some("libplctag"));
        assert_eq!(status.get_str("backend"), Some("libplctag"));
        assert_eq!(status.get_bool("connected"), Some(true));
        assert_eq!(status.get_bool("all_routes_connected"), Some(false));

        let routes_json = status.get("routes").unwrap();
        let route_a = routes_json.get("A").unwrap();
        let route_bot = routes_json.get("BOT").unwrap();
        let route_t = routes_json.get("T").unwrap();

        assert_eq!(route_a.get_bool("connected"), Some(true));
        assert_eq!(route_a.get_str("probe_address"), Some("N7:0"));
        assert_eq!(route_a.get_str("libplctag_path"), Some("1,5,A:1:1"));

        assert_eq!(route_bot.get_bool("connected"), Some(false));
        assert_eq!(
            route_bot.get_str("last_error"),
            Some("STATUS -29: PLCTAG_ERR_REMOTE_ERR")
        );
        assert_eq!(route_bot.get_str("probe_address"), Some("S2:0"));

        assert_eq!(route_t.get_bool("connected"), Some(false));
        assert_eq!(route_t.get_i64("dhplus_node_dec"), Some(19));
    }
}
