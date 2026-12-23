//! Battle-tested `libplctag` C-library driver (enabled via `--features libplctag`)
//! for Allen-Bradley ControlLogix `1756-DHRIO` -> DH+ -> PLC-5 (files 0..999) / SLC 500.
//!
//! When built with `LIBPLCTAG_STATIC=1`, `libplctag` is statically linked straight into
//! `PanelMateHMI.exe` so no external DLLs are required on the shop-floor PC.

use std::collections::{BTreeMap, HashMap, HashSet};
#[cfg(feature = "libplctag")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "libplctag")]
use std::sync::Mutex;
use std::time::{Duration, Instant};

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

/// Cooldown duration for quarantining a single PLC tag address rejected by the remote PLC
/// (e.g. `PLCTAG_ERR_REMOTE_ERR` `-29` for a non-existent/out-of-range file element).
#[allow(dead_code)]
pub const BAD_TAG_QUARANTINE_SECS: u64 = 60;

/// Number of consecutive total-failure poll cycles required before declaring the driver disconnected.
/// Prevents a single transient DH+ bus contention timeout from flashing the full-screen disconnect overlay.
#[allow(dead_code)]
pub const MAX_CONSECUTIVE_TOTAL_FAILURES: u32 = 2;

/// Multi-word DH+ block coalescing limits chosen so every coalesced read fits comfortably
/// inside a single DH+ PCCC packet (<= 80 bytes payload) without fragmentation.
#[allow(dead_code)]
pub const BLOCK_MAX_GAP_WORDS: u16 = 8;
#[allow(dead_code)]
pub const BLOCK_MAX_SPAN_WORDS: u16 = 40;
#[allow(dead_code)]
pub const BLOCK_MAX_GAP_FLOATS: u16 = 4;
#[allow(dead_code)]
pub const BLOCK_MAX_SPAN_FLOATS: u16 = 20;

/// Returns `true` when a decoded `libplctag` error represents a per-tag address/PLC rejection
/// (the PLC itself replied, so the route is still online and only this tag address is invalid).
#[allow(dead_code)]
pub fn is_tag_address_error(decoded_status: &str) -> bool {
    let up = decoded_status.to_ascii_uppercase();
    up.contains("REMOTE_ERR")
        || up.contains("NOT_FOUND")
        || up.contains("OUT_OF_BOUNDS")
        || up.contains("BAD_PARAM")
        || up.contains("BAD_DATA")
        || up.contains("UNSUPPORTED")
}

/// Returns `true` when a multi-element block read should fall back to individual single-element reads.
#[allow(dead_code)]
pub fn is_block_rejection_error(decoded_status: &str) -> bool {
    let up = decoded_status.to_ascii_uppercase();
    is_tag_address_error(&up) || up.contains("TOO_LARGE")
}

/// Per-tag quarantine map with TTL so a missing/out-of-range PLC tag (like `F455:28` -> `-29`)
/// is skipped temporarily instead of stalling DH+ polling or taking the entire HMI offline.
#[allow(dead_code)]
pub struct BadTagQuarantine {
    entries: HashMap<String, (Instant, String)>,
}

#[allow(dead_code)]
impl BadTagQuarantine {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn is_quarantined(&mut self, key: &str, now: Instant) -> bool {
        if let Some((until, _)) = self.entries.get(key) {
            if now < *until {
                return true;
            }
            self.entries.remove(key);
        }
        false
    }

    pub fn mark(&mut self, key: String, reason: String, now: Instant, ttl: Duration) {
        self.entries.insert(key, (now + ttl, reason));
    }

    pub fn active_count(&self, now: Instant) -> usize {
        self.entries.values().filter(|(until, _)| now < *until).count()
    }
}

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

/// Coalesce plain 16-bit word bit addresses (`B`, `N`, `S`, `I`, `O` with `sub_element.is_none()`)
/// down to their underlying 16-bit word address so multiple bits in the same word share a single
/// `RawTag` handle and a single DH+ PCCC read.
///
/// Timer/counter sub-elements (`T4:0.DN`, `C5:0.ACC`) and non-bit addresses (`F8:4`, `N7:10`)
/// are returned unchanged with `bit_offset = None`.
#[allow(dead_code)]
pub fn coalesce_read_address(parsed: &ParsedPlcAddress) -> (ParsedPlcAddress, Option<u8>) {
    if let Some(bit) = parsed.bit {
        if parsed.sub_element.is_none()
            && matches!(parsed.file_type, 'B' | 'N' | 'S' | 'I' | 'O')
        {
            if let Some((word_norm, _)) = parsed.normalized.split_once('/') {
                let word_parsed = ParsedPlcAddress {
                    file_type: parsed.file_type,
                    file_number: parsed.file_number,
                    element: parsed.element,
                    sub_element: None,
                    bit: None,
                    normalized: word_norm.to_string(),
                };
                return (word_parsed, Some(bit));
            }
        }
    }
    (parsed.clone(), None)
}

/// Extract a single bit (`0..=15`) from a 16-bit signed word read from the PLC.
#[allow(dead_code)]
pub fn extract_bit_from_word(word_i16: i16, bit: u8) -> JsonValue {
    let w = word_i16 as u16;
    JsonValue::Int(((w >> bit) & 1) as i64)
}

/// One original requested HMI tag mapped inside a planned single-word or multi-word block read.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedTarget {
    pub orig_key: String,
    pub elem_offset: u16,
    pub bit: Option<u8>,
}

/// A planned `libplctag` read operation covering 1 or more contiguous elements in one PLC data file.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct PlannedReadBlock {
    pub cache_key: String,
    pub alias: String,
    pub start_parsed: ParsedPlcAddress,
    pub elem_count: u16,
    pub targets: Vec<PlannedTarget>,
}

/// Returns `true` for dense PLC-5 / SLC-500 data-table files (`B`, `N`, `F`) that can safely
/// be coalesced into multi-element block reads (`elem_count > 1`).
#[allow(dead_code)]
pub fn is_block_coalescable(parsed: &ParsedPlcAddress) -> bool {
    parsed.sub_element.is_none()
        && parsed.bit.is_none()
        && matches!(parsed.file_type, 'B' | 'N' | 'F')
}

/// Coalesce parsed, bit-normalized read items `(orig_key, alias, word_parsed, bit_opt)` into
/// minimal single-packet DH+ block reads (`elem_count <= 40` words / `<= 20` floats).
///
/// Any candidate multi-element block key present in `split_blocks` is automatically split into
/// individual single-element reads so a single out-of-range element never breaks healthy neighbors.
#[allow(dead_code)]
pub fn plan_read_blocks(
    items: &[(String, String, ParsedPlcAddress, Option<u8>)],
    split_blocks: &HashSet<String>,
) -> Vec<PlannedReadBlock> {
    let mut blocks: Vec<PlannedReadBlock> = Vec::new();
    let mut single_index: HashMap<String, usize> = HashMap::new();
    // (alias, file_type, file_number) -> BTreeMap<element, (word_parsed, Vec<(orig_key, bit)>)>
    let mut dense_files: BTreeMap<
        (String, char, u16),
        BTreeMap<u16, (ParsedPlcAddress, Vec<(String, Option<u8>)>)>,
    > = BTreeMap::new();

    for (orig_key, alias, word_parsed, bit_opt) in items {
        if is_block_coalescable(word_parsed) {
            dense_files
                .entry((alias.clone(), word_parsed.file_type, word_parsed.file_number))
                .or_default()
                .entry(word_parsed.element)
                .or_insert_with(|| (word_parsed.clone(), Vec::new()))
                .1
                .push((orig_key.clone(), *bit_opt));
        } else {
            let cache_key = format!("{}::{}", alias, word_parsed.normalized);
            if let Some(&idx) = single_index.get(&cache_key) {
                blocks[idx].targets.push(PlannedTarget {
                    orig_key: orig_key.clone(),
                    elem_offset: 0,
                    bit: *bit_opt,
                });
            } else {
                let idx = blocks.len();
                single_index.insert(cache_key.clone(), idx);
                blocks.push(PlannedReadBlock {
                    cache_key,
                    alias: alias.clone(),
                    start_parsed: word_parsed.clone(),
                    elem_count: 1,
                    targets: vec![PlannedTarget {
                        orig_key: orig_key.clone(),
                        elem_offset: 0,
                        bit: *bit_opt,
                    }],
                });
            }
        }
    }

    for ((alias, ftype, _fnum), elem_map) in dense_files {
        let (max_gap, max_span) = if ftype == 'F' {
            (BLOCK_MAX_GAP_FLOATS, BLOCK_MAX_SPAN_FLOATS)
        } else {
            (BLOCK_MAX_GAP_WORDS, BLOCK_MAX_SPAN_WORDS)
        };

        let entries: Vec<(u16, ParsedPlcAddress, Vec<(String, Option<u8>)>)> = elem_map
            .into_iter()
            .map(|(elem, (parsed, t))| (elem, parsed, t))
            .collect();

        let mut run_start_idx = 0usize;
        while run_start_idx < entries.len() {
            let start_elem = entries[run_start_idx].0;
            let mut run_end_idx = run_start_idx;
            let mut prev_elem = start_elem;

            while run_end_idx + 1 < entries.len() {
                let next_elem = entries[run_end_idx + 1].0;
                let gap = next_elem.saturating_sub(prev_elem).saturating_sub(1);
                let span = next_elem.saturating_sub(start_elem).saturating_add(1);
                if gap <= max_gap && span <= max_span {
                    run_end_idx += 1;
                    prev_elem = next_elem;
                } else {
                    break;
                }
            }

            let elem_count = prev_elem.saturating_sub(start_elem).saturating_add(1);
            let start_parsed = entries[run_start_idx].1.clone();
            let block_key = if elem_count == 1 {
                format!("{}::{}", alias, start_parsed.normalized)
            } else {
                format!("{}::{}[{}]", alias, start_parsed.normalized, elem_count)
            };

            if elem_count > 1 && split_blocks.contains(&block_key) {
                // Previously rejected by PLC as a block; emit safe single-element reads instead.
                for idx in run_start_idx..=run_end_idx {
                    let (_, ref elem_parsed, ref elem_targets) = entries[idx];
                    blocks.push(PlannedReadBlock {
                        cache_key: format!("{}::{}", alias, elem_parsed.normalized),
                        alias: alias.clone(),
                        start_parsed: elem_parsed.clone(),
                        elem_count: 1,
                        targets: elem_targets
                            .iter()
                            .map(|(k, b)| PlannedTarget {
                                orig_key: k.clone(),
                                elem_offset: 0,
                                bit: *b,
                            })
                            .collect(),
                    });
                }
            } else {
                let mut targets = Vec::new();
                for idx in run_start_idx..=run_end_idx {
                    let (elem, _, ref elem_targets) = entries[idx];
                    let elem_offset = elem.saturating_sub(start_elem);
                    for (k, b) in elem_targets {
                        targets.push(PlannedTarget {
                            orig_key: k.clone(),
                            elem_offset,
                            bit: *b,
                        });
                    }
                }
                blocks.push(PlannedReadBlock {
                    cache_key: block_key,
                    alias: alias.clone(),
                    start_parsed,
                    elem_count,
                    targets,
                });
            }

            run_start_idx = run_end_idx + 1;
        }
    }

    blocks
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

/// Build a `libplctag` connection string with explicit `elem_size` and `elem_count`.
///
/// For `1756-DHRIO` DH+ routes (`path=1,<slot>,A:1:<node>` / `B:1:<node>`), `libplctag`
/// automatically opens a connected CIP session to the DHRIO DH+ Channel Object (`0xA6`),
/// so `use_connected_msg=1` is omitted.
#[allow(dead_code)]
pub fn build_block_tag_string(
    route: &ResolvedDhrioRoute,
    start: &ParsedPlcAddress,
    elem_count: u16,
) -> String {
    let gateway = format_gateway(route);
    let plc = libplctag_plc_type(&route.plc_type);
    let elem_size = elem_size_for_address(start);
    let count = elem_count.max(1);
    let name = start.normalized.as_str();
    format!(
        "protocol=ab-eip&gateway={}&path={}&plc={}&elem_size={}&elem_count={}&name={}",
        gateway, route.libplctag_path, plc, elem_size, count, name
    )
}

/// Build a single-element (`elem_count=1`) `libplctag` connection string.
#[allow(dead_code)]
pub fn build_tag_string(route: &ResolvedDhrioRoute, parsed: &ParsedPlcAddress) -> String {
    build_block_tag_string(route, parsed, 1)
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
    bad_tags: BadTagQuarantine,
    split_blocks: HashSet<String>,
    consecutive_total_failures: u32,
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
                bad_tags: BadTagQuarantine::new(),
                split_blocks: HashSet::new(),
                consecutive_total_failures: 0,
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

    fn decode_tag_value(tag: &RawTag, parsed: &ParsedPlcAddress) -> Result<JsonValue, String> {
        if parsed.bit.is_some() {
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
    }

    fn decode_block_values(
        tag: &RawTag,
        block: &PlannedReadBlock,
    ) -> Result<Vec<(String, JsonValue)>, String> {
        let mut decoded = Vec::with_capacity(block.targets.len());
        if block.elem_count == 1 && block.start_parsed.bit.is_some() {
            let val = Self::decode_tag_value(tag, &block.start_parsed)?;
            for t in &block.targets {
                decoded.push((t.orig_key.clone(), val.clone()));
            }
            return Ok(decoded);
        }
        if block.start_parsed.file_type == 'F' {
            for t in &block.targets {
                let byte_offset = (t.elem_offset as u32) * 4;
                let f = tag
                    .get_f32(byte_offset)
                    .map_err(|e| format!("get_f32({}) failed: {:?}", byte_offset, e))?;
                decoded.push((t.orig_key.clone(), JsonValue::Float(f as f64)));
            }
        } else {
            for t in &block.targets {
                let byte_offset = (t.elem_offset as u32) * 2;
                let word = tag
                    .get_i16(byte_offset)
                    .map_err(|e| format!("get_i16({}) failed: {:?}", byte_offset, e))?;
                let val = match t.bit {
                    Some(bit) => extract_bit_from_word(word, bit),
                    None => JsonValue::Int(word as i64),
                };
                decoded.push((t.orig_key.clone(), val));
            }
        }
        Ok(decoded)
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
        st.bad_tags.clear();
        st.split_blocks.clear();
        st.consecutive_total_failures = 0;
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
        st.bad_tags.clear();
        st.split_blocks.clear();
        st.consecutive_total_failures = 0;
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

        let now = Instant::now();
        let quarantine_ttl = Duration::from_secs(BAD_TAG_QUARANTINE_SECS);
        let mut out = BTreeMap::new();
        let mut transport_errors: Vec<(String, String)> = Vec::new();

        let mut pending_items: Vec<(String, String, ParsedPlcAddress, Option<u8>)> =
            Vec::with_capacity(addresses.len());
        let mut items_by_key: HashMap<String, (String, String, ParsedPlcAddress, Option<u8>)> =
            HashMap::with_capacity(addresses.len());

        for raw_addr in addresses {
            let key = raw_addr.trim().to_uppercase();
            if st.bad_tags.is_quarantined(&key, now) {
                continue;
            }
            let (alias, plc_addr) = split_plc_alias(&key, &self.default_plc);
            if !self.routes.contains_key(&alias) {
                let msg = format!("Unknown PLC alias '{}' in tag '{}'", alias, key);
                eprintln!("[WARN] {}", msg);
                st.bad_tags.mark(key, msg, now, quarantine_ttl);
                continue;
            }
            let parsed = match parse_plc_address(&plc_addr) {
                Ok(p) => p,
                Err(err) => {
                    eprintln!("[WARN] Invalid PLC address '{}': {}", key, err);
                    st.bad_tags.mark(key, err, now, quarantine_ttl);
                    continue;
                }
            };
            let (word_parsed, bit_opt) = coalesce_read_address(&parsed);
            let single_key = format!("{}::{}", alias, word_parsed.normalized);
            if st.bad_tags.is_quarantined(&single_key, now) {
                continue;
            }
            let item = (key.clone(), alias, word_parsed, bit_opt);
            items_by_key.insert(key, item.clone());
            pending_items.push(item);
        }

        if pending_items.is_empty() {
            return Ok(out);
        }

        let wait_budget_ms = self.timeout_ms.clamp(3000, 6000) as u64;

        // Pass 0 executes multi-word contiguous block reads (elem_count > 1 for B/N/F).
        // If the PLC rejects any coalesced block, Pass 1 automatically splits only that block
        // into single-element reads so any bad element is quarantined without disturbing neighbors.
        for pass in 0..2 {
            let blocks = plan_read_blocks(&pending_items, &st.split_blocks);
            if blocks.is_empty() {
                break;
            }

            let mut block_routes: Vec<(&ResolvedDhrioRoute, String)> =
                Vec::with_capacity(blocks.len());
            for block in &blocks {
                let route = self
                    .routes
                    .get(&block.alias)
                    .expect("validated route alias in read()");
                let tag_str = build_block_tag_string(route, &block.start_parsed, block.elem_count);
                block_routes.push((route, tag_str));
            }

            let mut split_retry_keys: Vec<String> = Vec::new();
            let mut pending_create: Vec<(usize, RawTag)> = Vec::new();
            let mut ready_indices: Vec<usize> = Vec::new();

            // Phase 1: Async batch creation for uncached/stale block tags.
            for (i, block) in blocks.iter().enumerate() {
                let (route, ref tag_str) = block_routes[i];
                if st
                    .tags
                    .get_valid_or_evict(&block.cache_key, route, tag_str)
                    .is_some()
                {
                    ready_indices.push(i);
                } else {
                    match RawTag::new(tag_str.clone(), 0) {
                        Ok(tag) => pending_create.push((i, tag)),
                        Err(err) => {
                            let decoded = err.decode();
                            let msg = Self::format_route_failure(
                                &format!("create '{}'", block.cache_key),
                                &block.alias,
                                route,
                                tag_str,
                                &format!("{:?}", err),
                            );
                            if pass == 0 && block.elem_count > 1 && is_block_rejection_error(&decoded)
                            {
                                eprintln!(
                                    "[INFO] Splitting DH+ block '{}' (elem_count={}) into single reads after create status {}",
                                    block.cache_key, block.elem_count, decoded
                                );
                                st.split_blocks.insert(block.cache_key.clone());
                                for t in &block.targets {
                                    split_retry_keys.push(t.orig_key.clone());
                                }
                            } else {
                                eprintln!("[WARN] {}", msg);
                                if is_tag_address_error(&decoded) {
                                    st.bad_tags
                                        .mark(block.cache_key.clone(), msg, now, quarantine_ttl);
                                } else {
                                    transport_errors.push((block.alias.clone(), msg));
                                }
                            }
                        }
                    }
                }
            }

            if !pending_create.is_empty() {
                let deadline = Instant::now() + Duration::from_millis(wait_budget_ms);
                let mut still_creating = pending_create;

                loop {
                    let mut next_pending = Vec::new();
                    for (i, tag) in still_creating {
                        let status = tag.status();
                        if status.is_pending() {
                            next_pending.push((i, tag));
                        } else if status.is_ok() {
                            let block = &blocks[i];
                            let (route, ref tag_str) = block_routes[i];
                            st.tags.insert(
                                block.cache_key.clone(),
                                route,
                                tag_str.clone(),
                                tag,
                            );
                            ready_indices.push(i);
                        } else {
                            let block = &blocks[i];
                            let (route, ref tag_str) = block_routes[i];
                            let decoded = status.decode();
                            let msg = Self::format_route_failure(
                                &format!("create '{}'", block.cache_key),
                                &block.alias,
                                route,
                                tag_str,
                                &format!("status {:?}", status),
                            );
                            if pass == 0 && block.elem_count > 1 && is_block_rejection_error(&decoded)
                            {
                                eprintln!(
                                    "[INFO] Splitting DH+ block '{}' (elem_count={}) into single reads after create status {}",
                                    block.cache_key, block.elem_count, decoded
                                );
                                st.split_blocks.insert(block.cache_key.clone());
                                for t in &block.targets {
                                    split_retry_keys.push(t.orig_key.clone());
                                }
                            } else {
                                eprintln!("[WARN] {}", msg);
                                if is_tag_address_error(&decoded) {
                                    st.bad_tags.mark(
                                        block.cache_key.clone(),
                                        msg,
                                        now,
                                        quarantine_ttl,
                                    );
                                } else {
                                    transport_errors.push((block.alias.clone(), msg));
                                }
                            }
                        }
                    }
                    still_creating = next_pending;
                    if still_creating.is_empty() || Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }

                for (i, _timed_out_tag) in still_creating {
                    let block = &blocks[i];
                    let (route, ref tag_str) = block_routes[i];
                    let msg = Self::format_route_failure(
                        &format!("create '{}'", block.cache_key),
                        &block.alias,
                        route,
                        tag_str,
                        "STATUS -32: PLCTAG_ERR_TIMEOUT",
                    );
                    eprintln!("[WARN] {}", msg);
                    transport_errors.push((block.alias.clone(), msg));
                }
            }

            // Phase 2: Async pipelined batch read across all ready blocks.
            let mut in_flight: Vec<usize> = Vec::with_capacity(ready_indices.len());
            for i in ready_indices {
                let block = &blocks[i];
                let (route, ref tag_str) = block_routes[i];
                if let Some(tag) = st.tags.get_valid_or_evict(&block.cache_key, route, tag_str) {
                    let start_status = tag.read(0);
                    if start_status.is_ok() || start_status.is_pending() {
                        in_flight.push(i);
                    } else {
                        let decoded = start_status.decode();
                        st.tags.remove(&block.cache_key);
                        let msg = Self::format_route_failure(
                            &format!("read '{}'", block.cache_key),
                            &block.alias,
                            route,
                            tag_str,
                            &format!("status {:?}", start_status),
                        );
                        if pass == 0 && block.elem_count > 1 && is_block_rejection_error(&decoded) {
                            eprintln!(
                                "[INFO] Splitting DH+ block '{}' (elem_count={}) into single reads after read start status {}",
                                block.cache_key, block.elem_count, decoded
                            );
                            st.split_blocks.insert(block.cache_key.clone());
                            for t in &block.targets {
                                split_retry_keys.push(t.orig_key.clone());
                            }
                        } else {
                            eprintln!("[WARN] {}", msg);
                            if is_tag_address_error(&decoded) {
                                st.bad_tags
                                    .mark(block.cache_key.clone(), msg, now, quarantine_ttl);
                            } else {
                                transport_errors.push((block.alias.clone(), msg));
                            }
                        }
                    }
                }
            }

            if !in_flight.is_empty() {
                let deadline = Instant::now() + Duration::from_millis(wait_budget_ms);

                loop {
                    let mut next_flight = Vec::new();
                    for i in in_flight {
                        let block = &blocks[i];
                        let (route, ref tag_str) = block_routes[i];
                        let poll_res = {
                            let tag = match st
                                .tags
                                .get_valid_or_evict(&block.cache_key, route, tag_str)
                            {
                                Some(t) => t,
                                None => continue,
                            };
                            let status = tag.status();
                            if status.is_pending() {
                                None
                            } else if status.is_ok() {
                                Some(Ok(Self::decode_block_values(tag, block)))
                            } else {
                                Some(Err((status.decode(), format!("status {:?}", status))))
                            }
                        };

                        match poll_res {
                            None => next_flight.push(i),
                            Some(Ok(Ok(pairs))) => {
                                st.route_status.insert(
                                    block.alias.clone(),
                                    RouteRuntimeStatus {
                                        connected: true,
                                        last_error: None,
                                    },
                                );
                                for (orig_key, val) in pairs {
                                    out.insert(orig_key, val);
                                }
                            }
                            Some(Ok(Err(decode_err))) => {
                                st.tags.remove(&block.cache_key);
                                let msg = Self::format_route_failure(
                                    &format!("decode '{}'", block.cache_key),
                                    &block.alias,
                                    route,
                                    tag_str,
                                    &decode_err,
                                );
                                if pass == 0 && block.elem_count > 1 {
                                    eprintln!(
                                        "[INFO] Splitting DH+ block '{}' (elem_count={}) after decode error: {}",
                                        block.cache_key, block.elem_count, decode_err
                                    );
                                    st.split_blocks.insert(block.cache_key.clone());
                                    for t in &block.targets {
                                        split_retry_keys.push(t.orig_key.clone());
                                    }
                                } else {
                                    eprintln!("[WARN] {}", msg);
                                    st.bad_tags.mark(
                                        block.cache_key.clone(),
                                        msg,
                                        now,
                                        quarantine_ttl,
                                    );
                                }
                            }
                            Some(Err((decoded, reason))) => {
                                st.tags.remove(&block.cache_key);
                                let msg = Self::format_route_failure(
                                    &format!("read '{}'", block.cache_key),
                                    &block.alias,
                                    route,
                                    tag_str,
                                    &reason,
                                );
                                if pass == 0
                                    && block.elem_count > 1
                                    && is_block_rejection_error(&decoded)
                                {
                                    // PLC rejected this multi-word range (e.g. one endpoint out of bounds);
                                    // keep route online and retry constituent tags individually in Pass 1.
                                    st.route_status.insert(
                                        block.alias.clone(),
                                        RouteRuntimeStatus {
                                            connected: true,
                                            last_error: None,
                                        },
                                    );
                                    eprintln!(
                                        "[INFO] Splitting DH+ block '{}' (elem_count={}) into single reads after PLC status {}",
                                        block.cache_key, block.elem_count, decoded
                                    );
                                    st.split_blocks.insert(block.cache_key.clone());
                                    for t in &block.targets {
                                        split_retry_keys.push(t.orig_key.clone());
                                    }
                                } else {
                                    eprintln!("[WARN] {}", msg);
                                    if is_tag_address_error(&decoded) {
                                        st.route_status.insert(
                                            block.alias.clone(),
                                            RouteRuntimeStatus {
                                                connected: true,
                                                last_error: None,
                                            },
                                        );
                                        st.bad_tags.mark(
                                            block.cache_key.clone(),
                                            msg,
                                            now,
                                            quarantine_ttl,
                                        );
                                    } else {
                                        transport_errors.push((block.alias.clone(), msg));
                                    }
                                }
                            }
                        }
                    }
                    in_flight = next_flight;
                    if in_flight.is_empty() || Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }

                // Evict only the specific tags that timed out; keep healthy cached handles intact.
                for i in in_flight {
                    let block = &blocks[i];
                    let (route, ref tag_str) = block_routes[i];
                    st.tags.remove(&block.cache_key);
                    let msg = Self::format_route_failure(
                        &format!("read '{}'", block.cache_key),
                        &block.alias,
                        route,
                        tag_str,
                        "STATUS -32: PLCTAG_ERR_TIMEOUT",
                    );
                    eprintln!("[WARN] {}", msg);
                    transport_errors.push((block.alias.clone(), msg));
                }
            }

            if split_retry_keys.is_empty() {
                break;
            }
            pending_items = split_retry_keys
                .into_iter()
                .filter_map(|k| items_by_key.get(&k).cloned())
                .collect();
            if pending_items.is_empty() {
                break;
            }
        }

        // Phase 3: Partial-read and transient-timeout resilience.
        if !out.is_empty() || transport_errors.is_empty() {
            st.consecutive_total_failures = 0;
            if transport_errors.is_empty() {
                st.last_error = None;
            } else {
                st.last_error = Some(transport_errors[0].1.clone());
            }
            return Ok(out);
        }

        st.consecutive_total_failures += 1;
        let first_err = transport_errors[0].1.clone();
        if st.consecutive_total_failures < MAX_CONSECUTIVE_TOTAL_FAILURES {
            eprintln!(
                "[WARN] Transient DH+ poll failure ({}/{}), keeping HMI online for retry: {}",
                st.consecutive_total_failures, MAX_CONSECUTIVE_TOTAL_FAILURES, first_err
            );
            st.last_error = Some(first_err);
            return Ok(out);
        }

        for (alias, msg) in &transport_errors {
            st.route_status.insert(
                alias.clone(),
                RouteRuntimeStatus {
                    connected: false,
                    last_error: Some(msg.clone()),
                },
            );
        }
        st.connected = false;
        st.last_error = Some(first_err.clone());
        Err(first_err)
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
    fn bad_tag_quarantine_isolates_remote_err_without_tripping_on_timeouts() {
        assert!(is_tag_address_error("PLCTAG_ERR_REMOTE_ERR"));
        assert!(is_tag_address_error("PLCTAG_ERR_OUT_OF_BOUNDS"));
        assert!(is_tag_address_error("PLCTAG_ERR_NOT_FOUND"));
        assert!(!is_tag_address_error("PLCTAG_ERR_TIMEOUT"));
        assert!(!is_tag_address_error("PLCTAG_ERR_BAD_GATEWAY"));

        let mut q = BadTagQuarantine::new();
        let t0 = Instant::now();
        assert!(!q.is_quarantined("F455:28", t0));
        q.mark(
            "F455:28".to_string(),
            "PLCTAG_ERR_REMOTE_ERR".to_string(),
            t0,
            Duration::from_secs(60),
        );
        assert!(q.is_quarantined("F455:28", t0 + Duration::from_secs(10)));
        assert_eq!(q.active_count(t0 + Duration::from_secs(10)), 1);
        assert!(!q.is_quarantined("F455:28", t0 + Duration::from_secs(61)));
        assert_eq!(q.active_count(t0 + Duration::from_secs(61)), 0);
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

    #[test]
    fn coalesces_bit_tags_to_shared_word_address() {
        let b1 = parse_plc_address("B81/1").unwrap();
        let b7 = parse_plc_address("B81/7").unwrap();
        let b14 = parse_plc_address("B81/14").unwrap();
        let n_bit = parse_plc_address("N7:5/3").unwrap();
        let o_bit = parse_plc_address("O:0/2").unwrap();
        let f_word = parse_plc_address("F8:4").unwrap();
        let t_dn = parse_plc_address("T4:0.DN").unwrap();

        let (w1, bit1) = coalesce_read_address(&b1);
        let (w7, bit7) = coalesce_read_address(&b7);
        let (w14, bit14) = coalesce_read_address(&b14);
        assert_eq!(w1.normalized, "B81:0");
        assert_eq!(w7.normalized, "B81:0");
        assert_eq!(w14.normalized, "B81:0");
        assert_eq!((bit1, bit7, bit14), (Some(1), Some(7), Some(14)));

        let (wn, bn) = coalesce_read_address(&n_bit);
        assert_eq!(wn.normalized, "N7:5");
        assert_eq!(bn, Some(3));

        let (wo, bo) = coalesce_read_address(&o_bit);
        assert_eq!(wo.normalized, "O:0");
        assert_eq!(bo, Some(2));

        let (wf, bf) = coalesce_read_address(&f_word);
        assert_eq!(wf.normalized, "F8:4");
        assert_eq!(bf, None);

        // Timer sub-element bit stays uncoalesced so libplctag handles timer control offset
        let (wt, bt) = coalesce_read_address(&t_dn);
        assert_eq!(wt.normalized, "T4:0.DN");
        assert_eq!(bt, None);

        // Verify bit extraction including bit 15 (sign bit of i16)
        let word: i16 = (0b1000_0000_1000_0010u16) as i16;
        assert_eq!(extract_bit_from_word(word, 0), JsonValue::Int(0));
        assert_eq!(extract_bit_from_word(word, 1), JsonValue::Int(1));
        assert_eq!(extract_bit_from_word(word, 7), JsonValue::Int(1));
        assert_eq!(extract_bit_from_word(word, 14), JsonValue::Int(0));
        assert_eq!(extract_bit_from_word(word, 15), JsonValue::Int(1));
    }

    #[test]
    fn plans_contiguous_and_gapped_dhplus_read_blocks_with_split_fallback() {
        let raw_items: Vec<(&str, &str)> = vec![
            // Multi-bit word coalescing pattern: B91/96 (B91:6/0), B91/115 (B91:7/3), B91/144 (B91:9/0), B91/175 (B91:10/15)
            // Gap of 1 word (B91:8) -> coalesces into ONE 5-word block T::B91:6[5]
            ("T.B91/96", "T"),
            ("T.B91/115", "T"),
            ("T.B91/144", "T"),
            ("T.B91/175", "T"),
            // Float file with small gap (18, 19, 22, 23 -> 6 floats) and large gap (51 -> separate single float)
            ("T.F95:18", "T"),
            ("T.F95:19", "T"),
            ("T.F95:22", "T"),
            ("T.F95:23", "T"),
            ("T.F95:51", "T"),
            // Non-block-coalescable files stay elem_count=1
            ("A.S2:0", "A"),
            ("A.S2:1", "A"),
            ("A.T4:0.DN", "A"),
        ];

        let items: Vec<(String, String, ParsedPlcAddress, Option<u8>)> = raw_items
            .iter()
            .map(|(k, alias)| {
                let plc_part = k.split_once('.').map(|(_, r)| r).unwrap_or(k);
                let parsed = parse_plc_address(plc_part).unwrap();
                let (word_parsed, bit_opt) = coalesce_read_address(&parsed);
                (k.to_string(), alias.to_string(), word_parsed, bit_opt)
            })
            .collect();

        let empty_splits = HashSet::new();
        let blocks = plan_read_blocks(&items, &empty_splits);

        // Expect: A::S2:0 (1), A::S2:1 (1), A::T4:0.DN (1), T::B91:6[5] (5), T::F95:18[6] (6), T::F95:51 (1) = 6 blocks total (from 12 tags)
        assert_eq!(blocks.len(), 6);

        let b91_blk = blocks.iter().find(|b| b.cache_key == "T::B91:6[5]").unwrap();
        assert_eq!(b91_blk.elem_count, 5);
        assert_eq!(b91_blk.targets.len(), 4);
        assert!(b91_blk
            .targets
            .iter()
            .any(|t| t.orig_key == "T.B91/96" && t.elem_offset == 0 && t.bit == Some(0)));
        assert!(b91_blk
            .targets
            .iter()
            .any(|t| t.orig_key == "T.B91/175" && t.elem_offset == 4 && t.bit == Some(15)));

        let f95_blk = blocks
            .iter()
            .find(|b| b.cache_key == "T::F95:18[6]")
            .unwrap();
        assert_eq!(f95_blk.elem_count, 6);
        assert_eq!(f95_blk.targets.len(), 4);
        assert!(f95_blk
            .targets
            .iter()
            .any(|t| t.orig_key == "T.F95:23" && t.elem_offset == 5 && t.bit.is_none()));

        // Verify build_block_tag_string emits elem_size and elem_count accurately
        let route_t = sample_route("T", "slc500", 19, None);
        let blk_str = build_block_tag_string(&route_t, &f95_blk.start_parsed, f95_blk.elem_count);
        assert!(blk_str.contains("elem_size=4&elem_count=6&name=F95:18"));

        // Verify split_blocks forces a rejected multi-word block back to individual elem_count=1 reads
        let mut splits = HashSet::new();
        splits.insert("T::F95:18[6]".to_string());
        let split_planned = plan_read_blocks(&items, &splits);
        assert!(split_planned.iter().all(|b| b.cache_key != "T::F95:18[6]"));
        for elem in [18, 19, 22, 23] {
            let key = format!("T::F95:{}", elem);
            let single = split_planned.iter().find(|b| b.cache_key == key).unwrap();
            assert_eq!(single.elem_count, 1);
        }
        // Unaffected B91 block remains coalesced
        assert!(split_planned.iter().any(|b| b.cache_key == "T::B91:6[5]"));
    }
}
