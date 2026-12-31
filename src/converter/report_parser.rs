//! Exact Rust port of the PanelMate Power Pro Configuration Report plain-text parser,
//! plus `extract_report_comm_hints()` for auto-populating the Setup Wizard PLC table.
//!
//! Handles Windows Generic / Text Only printouts including deterministic stair-step
//! column de-interleaving, CP1252 `¬¬` line breaks, 256-color index palette,
//! Message Library styles, Control Definitions, Bargraph calibration, and Target Word Addresses.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::converter::schema::{
    BackgroundPrimitive, PageDef, ProjectMetadata, ProjectSchema, StateCondition, TemplateDef,
    WriteAction,
};
use crate::engine::evaluator::extract_tags;
use crate::json::JsonValue;

const KNOWN_CONTROL_TYPES: &[&str] = &[
    "Normaly Open, Momentary",
    "Normaly Open, Maintained",
    "Normaly Closed, Momentary",
    "Normaly Closed, Maintained",
    "Normally Open, Momentary",
    "Normally Open, Maintained",
    "Normally Closed, Momentary",
    "Normally Closed, Maintained",
    "Page Change",
    "Momentary",
    "Maintained",
    "Toggle",
    "Set",
    "Reset",
];

#[derive(Debug, Clone)]
pub struct PlcCommHint {
    pub name: String,
    pub model: String,
    pub plc_type: String, // "plc5" or "slc500"
    pub dhplus_node: String,
}

#[derive(Debug, Clone, Default)]
pub struct CommHints {
    pub default_plc: String,
    pub device: String,
    pub local_id: String,
    pub plcs: Vec<PlcCommHint>,
}

impl CommHints {
    pub fn to_json(&self) -> JsonValue {
        let plcs_arr: Vec<JsonValue> = self
            .plcs
            .iter()
            .map(|p| {
                JsonValue::from_pairs([
                    ("name", JsonValue::from(p.name.as_str())),
                    ("model", JsonValue::from(p.model.as_str())),
                    ("plc_type", JsonValue::from(p.plc_type.as_str())),
                    ("dhplus_node", JsonValue::from(p.dhplus_node.as_str())),
                ])
            })
            .collect();
        JsonValue::from_pairs([
            ("default_plc", JsonValue::from(self.default_plc.as_str())),
            ("device", JsonValue::from(self.device.as_str())),
            ("local_id", JsonValue::from(self.local_id.as_str())),
            ("plcs", JsonValue::Array(plcs_arr)),
        ])
    }
}

/// Map a PanelMate 0..255 color index to a CSS hex color or `"none"`.
pub fn color_index_to_hex(index: i32, default: &str) -> String {
    let exact = match index {
        0 => Some("#000000"),
        1 => Some("#145ad8"),
        2 => Some("#16a34a"),
        3 => Some("#0ed1b2"),
        4 => Some("#dc2626"),
        5 => Some("#9333ea"),
        6 => Some("#facc15"),
        7 => Some("#f1f5f9"),
        8 => Some("#475569"),
        9 => Some("#3b82f6"),
        10 => Some("#22c55e"),
        11 => Some("#22d3ee"),
        12 => Some("#ef4444"),
        13 => Some("#e879f9"),
        14 => Some("#fde047"),
        15 => Some("#ffffff"),
        16 => Some("#0f172a"),
        17 => Some("#1e293b"),
        18 => Some("#cbd5e1"),
        19 => Some("#94a3b8"),
        101 => Some("#334155"),
        105 => Some("#0f2a5c"),
        112 => Some("#081b4d"),
        255 => Some("none"),
        _ => None,
    };
    if let Some(hex) = exact {
        return hex.to_string();
    }
    if (16..=231).contains(&index) {
        let v = index - 16;
        let r = (v / 36) * 51;
        let g = ((v / 6) % 6) * 51;
        let b = (v % 6) * 51;
        return format!("#{:02x}{:02x}{:02x}", r, g, b);
    }
    if (232..=254).contains(&index) {
        let gray = 8 + (index - 232) * 10;
        return format!("#{:02x}{:02x}{:02x}", gray, gray, gray);
    }
    default.to_string()
}

fn font_size_for(font_upper: &str) -> i32 {
    match font_upper {
        "NORMAL" => 11,
        "DOUBLE HIGH" => 16,
        "DOUBLE WIDE" => 14,
        "QUAD" => 22,
        _ => 11,
    }
}

/// Detect whether text is a real PanelMate Power Pro Configuration Report printout.
pub fn is_panelmate_print_report(text: &str) -> bool {
    let head: String = text.chars().take(8000).collect();
    let markers = [
        "Configuration Information",
        "Configuration Name:",
        "Directory of Selected Configuration Pages",
        "Variable-Sized Control Button Template(s)",
        "Static Graphic Data",
    ];
    let count = markers.iter().filter(|m| head.contains(**m)).count();
    count >= 2 || (text.contains("Template Data") && text.contains("Variable-Sized"))
}

fn is_footer_line(raw: &str) -> bool {
    let trimmed = raw.trim_start();
    // Example: "12/20/26 02:02:40   Page 1   Configuration: EXAMPLE.PPS"
    let mut parts = trimmed.split_whitespace();
    let date = match parts.next() {
        Some(d) => d,
        None => return false,
    };
    let time = match parts.next() {
        Some(t) => t,
        None => return false,
    };
    if !is_date_token(date) || !is_time_token(time) {
        return false;
    }
    let page_kw = match parts.next() {
        Some(p) => p,
        None => return false,
    };
    let page_num = match parts.next() {
        Some(n) => n,
        None => return false,
    };
    let cfg_kw = match parts.next() {
        Some(c) => c,
        None => return false,
    };
    page_kw.eq_ignore_ascii_case("Page")
        && page_num.chars().all(|c| c.is_ascii_digit())
        && cfg_kw.to_ascii_lowercase().starts_with("configuration:")
}

fn is_date_token(s: &str) -> bool {
    let segs: Vec<&str> = s.split('/').collect();
    segs.len() == 3
        && segs[0].len() >= 1
        && segs[0].len() <= 2
        && segs[1].len() >= 1
        && segs[1].len() <= 2
        && (segs[2].len() == 2 || segs[2].len() == 4)
        && segs.iter().all(|p| p.chars().all(|c| c.is_ascii_digit()))
}

fn is_time_token(s: &str) -> bool {
    let segs: Vec<&str> = s.split(':').collect();
    segs.len() == 3
        && segs[0].len() >= 1
        && segs[0].len() <= 2
        && segs[1].len() == 2
        && segs[2].len() == 2
        && segs.iter().all(|p| p.chars().all(|c| c.is_ascii_digit()))
}

fn leading_spaces(s: &str) -> usize {
    s.bytes().take_while(|&b| b == b' ').count()
}

/// Match right-aligned page title header: `^\s{30,}(\d+)\s*-\s*(.+?)\s*$`
fn match_page_title_header(raw: &str) -> Option<(i32, String)> {
    let indent = leading_spaces(raw);
    if indent < 30 {
        return None;
    }
    let rest = raw[indent..].trim_end();
    let num_end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if num_end == 0 {
        return None;
    }
    let pnum = rest[..num_end].parse::<i32>().ok()?;
    let after_num = rest[num_end..].trim_start();
    let after_dash = after_num.strip_prefix('-')?;
    let title = after_dash.trim();
    if title.is_empty() {
        return None;
    }
    Some((pnum, title.to_string()))
}

fn flatten_block_chars(block_lines: &[String]) -> Vec<(usize, usize, char)> {
    let mut chars: Vec<(usize, usize, char)> = Vec::new();
    for (li, line) in block_lines.iter().enumerate() {
        let s = line.trim_end();
        if s.is_empty() {
            continue;
        }
        let mut started = false;
        for (col, ch) in s.chars().enumerate() {
            if !started && ch == ' ' {
                continue;
            }
            started = true;
            chars.push((col, li, ch));
        }
    }
    chars.sort_by_key(|&(col, li, _)| (col, li));
    chars
}

fn consume_seq(
    chars: &[(usize, usize, char)],
    used: &[bool],
    literal: &str,
    start_idx: usize,
    max_gap: usize,
) -> Option<Vec<usize>> {
    let lbl_ns: Vec<char> = literal.chars().filter(|&c| c != ' ').collect();
    let mut matched: Vec<usize> = Vec::with_capacity(lbl_ns.len());
    let mut idx = start_idx;
    for target in lbl_ns {
        let mut found: Option<usize> = None;
        for k in idx..chars.len() {
            if !used[k] && chars[k].2 == target {
                if let Some(&prev_k) = matched.last() {
                    if chars[k].0.saturating_sub(chars[prev_k].0) > max_gap {
                        continue;
                    }
                }
                found = Some(k);
                break;
            }
        }
        let k = found?;
        matched.push(k);
        idx = k + 1;
    }
    Some(matched)
}

fn extract_labeled_fields(block_lines: &[String], labels: &[&str]) -> BTreeMap<String, String> {
    let chars = flatten_block_chars(block_lines);
    let mut used = vec![false; chars.len()];
    let mut label_spans: Vec<(&str, usize, usize)> = Vec::new();
    let mut search_start = 0usize;

    for &lbl in labels {
        if let Some(matched) = consume_seq(&chars, &used, lbl, search_start, 6) {
            for &k in &matched {
                used[k] = true;
            }
            let sc = chars[matched[0]].0;
            let ec = chars[*matched.last().unwrap()].0;
            label_spans.push((lbl, sc, ec));
            search_start = matched[0];
        }
    }

    let mut result = BTreeMap::new();
    for (i, &(lbl, _sc, ec)) in label_spans.iter().enumerate() {
        let next_ec = if i + 1 < label_spans.len() {
            label_spans[i + 1].2
        } else {
            usize::MAX
        };
        let mut val = String::new();
        for (k, &(col, _, ch)) in chars.iter().enumerate() {
            if !used[k] && col >= ec && col < next_ec {
                val.push(ch);
            }
        }
        result.insert(lbl.to_string(), val.trim().to_string());
    }
    result
}

fn extract_control_type_block(block_lines: &[String]) -> (String, String, String) {
    let chars = flatten_block_chars(block_lines);
    let mut used = vec![false; chars.len()];

    if let Some(m0) = consume_seq(&chars, &used, "Control Type:", 0, 4) {
        for &k in &m0 {
            used[k] = true;
        }
    }

    let mut ref_lbl = String::new();
    let mut ref_ec = 0usize;
    let s_idx = chars.iter().position(|c| c.0 >= 18).unwrap_or(0);
    for cand_lbl in ["Reference:", "Expression:"] {
        if let Some(m) = consume_seq(&chars, &used, cand_lbl, s_idx, 3) {
            for &k in &m {
                used[k] = true;
            }
            ref_lbl = cand_lbl.trim_end_matches(':').to_string();
            ref_ec = chars[*m.last().unwrap()].0;
            break;
        }
    }

    let mut ct_found = String::new();
    for &cand in KNOWN_CONTROL_TYPES {
        if let Some(m) = consume_seq(&chars, &used, cand, 0, 4) {
            for &k in &m {
                used[k] = true;
            }
            ct_found = cand.to_string();
            break;
        }
    }

    let mut val = String::new();
    for (k, &(col, _, ch)) in chars.iter().enumerate() {
        if !used[k] && col >= ref_ec {
            val.push(ch);
        }
    }
    (ct_found, ref_lbl, val.trim().to_string())
}

fn collect_stairstep_block(lines: &[String], start_idx: usize) -> (Vec<String>, usize) {
    let mut blk = vec![lines[start_idx].clone()];
    let mut idx = start_idx + 1;
    while idx < lines.len() {
        let line = &lines[idx];
        if line.trim().is_empty() {
            break;
        }
        if leading_spaces(line) > 6 {
            blk.push(line.clone());
            idx += 1;
        } else {
            break;
        }
    }
    (blk, idx)
}

/// Convert PanelMate bracketed references like `[AUX,B3/6]` or `[N7:24]/100` to canonical form.
pub fn normalize_panelmate_expression(expr: &str, default_plc: &str) -> String {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let default_upper = default_plc.trim().to_uppercase();

    // Separate division '/' immediately following ']' (e.g. `[N7:24]/100` -> `[N7:24] / 100`)
    let mut spaced = String::with_capacity(trimmed.len() + 8);
    let chars: Vec<char> = trimmed.chars().collect();
    let mut ci = 0;
    while ci < chars.len() {
        if chars[ci] == ']' {
            spaced.push(']');
            let mut look = ci + 1;
            while look < chars.len() && chars[look].is_ascii_whitespace() {
                look += 1;
            }
            if look < chars.len() && chars[look] == '/' {
                look += 1;
                while look < chars.len() && chars[look].is_ascii_whitespace() {
                    look += 1;
                }
                spaced.push_str(" / ");
                ci = look;
                continue;
            }
            ci += 1;
        } else {
            spaced.push(chars[ci]);
            ci += 1;
        }
    }

    let open_count = spaced.chars().filter(|&c| c == '[').count();
    let close_count = spaced.chars().filter(|&c| c == ']').count();
    if open_count > close_count {
        for _ in 0..(open_count - close_count) {
            spaced.push(']');
        }
    }

    // Replace `[inner]` references
    let mut out = String::with_capacity(spaced.len());
    let mut rest = spaced.as_str();
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find(']') {
            let inner_raw = &after_open[..close];
            if !inner_raw.contains('[') {
                let inner = inner_raw.trim().replace(';', ":");
                if let Some((plc_name, addr)) = inner.split_once(',') {
                    let plc_u = plc_name.trim().to_uppercase();
                    let addr_u = addr.trim().to_uppercase();
                    if !default_upper.is_empty() && plc_u == default_upper {
                        out.push_str(&addr_u);
                    } else {
                        out.push_str(&plc_u);
                        out.push('.');
                        out.push_str(&addr_u);
                    }
                } else {
                    out.push_str(&inner.to_uppercase());
                }
                rest = &after_open[close + 1..];
                continue;
            }
        }
        out.push('[');
        rest = after_open;
    }
    out.push_str(rest);
    out
}

fn parse_int_safe(val: Option<&str>, default: i32) -> i32 {
    let s = match val {
        Some(v) => v,
        None => return default,
    };
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let is_neg = bytes[i] == b'-' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit();
        if is_neg || bytes[i].is_ascii_digit() {
            let start = i;
            if is_neg {
                i += 1;
            }
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if let Ok(n) = s[start..i].parse::<i32>() {
                return n;
            }
        }
        i += 1;
    }
    default
}

/// Extract PLC communication hints (`default_plc`, `device`, `local_id`, `plcs`)
/// from the `PLC Name and Port Table` header of a PanelMate Power Pro `.txt` report.
///
/// Used ONLY to pre-populate the Setup Wizard UI — never persisted in `project.json`.
pub fn extract_report_comm_hints(text: &str) -> CommHints {
    let mut hints = CommHints::default();
    let mut in_plc_table = false;
    let mut saw_plc_header_row = false;

    for raw_line in split_report_lines(text) {
        let raw = raw_line.as_str();
        let stripped = raw.trim();
        if stripped == "Template Data" || stripped.starts_with("Directory of Selected Configuration Pages") {
            break;
        }
        if is_footer_line(raw) {
            continue;
        }
        if stripped.starts_with("Default PLC Name:") {
            hints.default_plc = stripped
                .split_once(':')
                .map(|(_, v)| v.trim().to_uppercase())
                .unwrap_or_default();
            in_plc_table = false;
            continue;
        }
        if stripped.starts_with("PLC Name and Port Table") {
            in_plc_table = true;
            continue;
        }
        if !in_plc_table {
            continue;
        }
        if stripped.starts_with("Device:") {
            let after = stripped.strip_prefix("Device:").unwrap_or("").trim();
            if let Some((dev, lid)) = after.split_once("Local Id:") {
                hints.device = dev.trim().to_string();
                hints.local_id = lid.trim().to_string();
            } else {
                hints.device = after.to_string();
            }
            continue;
        }
        if stripped.starts_with("PLC Name:") {
            saw_plc_header_row = true;
            continue;
        }
        if saw_plc_header_row && !stripped.is_empty() {
            let tokens: Vec<&str> = stripped.split_whitespace().collect();
            // Typical row: `PLC1  PLC5/60  2  I/O  N/A  N/A  N/A  N/A`
            if tokens.len() >= 3 {
                let name = tokens[0].trim().to_uppercase();
                let model = tokens[1].trim().to_string();
                let node = tokens[2].trim().to_string();
                let model_u = model.to_uppercase();
                let is_ab_model = model_u.starts_with("PLC5")
                    || model_u.starts_with("PLC-5")
                    || model_u.starts_with("SLC")
                    || model_u.starts_with("MLGX")
                    || model_u.starts_with("CLGX");
                let node_numeric = !node.is_empty() && node.chars().all(|c| c.is_ascii_digit());
                if is_ab_model && node_numeric {
                    let plc_type = if model_u.contains("SLC") || model_u.contains("MLGX") {
                        "slc500".to_string()
                    } else {
                        "plc5".to_string()
                    };
                    if !hints.plcs.iter().any(|p| p.name == name) {
                        hints.plcs.push(PlcCommHint {
                            name,
                            model,
                            plc_type,
                            dhplus_node: node,
                        });
                    }
                }
            }
        }
    }
    hints
}

fn clean_panelmate_multiline(raw: &str, collapse_spaces: bool) -> String {
    let mut parts = Vec::new();
    for seg in raw.split('\u{00ac}') {
        // PanelMate uses `¬¬` (`\u00ac\u00ac`); splitting on `\u00ac` produces an empty string between consecutive `¬`
        let mut cleaned = String::with_capacity(seg.len());
        for ch in seg.chars() {
            if (' '..='~').contains(&ch) {
                cleaned.push(ch);
            } else {
                cleaned.push(' ');
            }
        }
        let s = if collapse_spaces {
            cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            cleaned.trim().to_string()
        };
        if !s.is_empty() {
            parts.push(s);
        }
    }
    parts.join("\n")
}

/// Parse a page directory row:
/// `^\s*(\d+)\s+(?:None|Password\s+[AB]|Key)\s+(.+?)\s+(?:Yes|No)\s+(?:Yes|No)\s+`
fn parse_page_directory_row(raw: &str) -> Option<(i32, String)> {
    let s = raw.trim_start();
    let num_end = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if num_end == 0 {
        return None;
    }
    let pnum = s[..num_end].parse::<i32>().ok()?;
    let mut rest = s[num_end..].trim_start();

    if let Some(after) = rest.strip_prefix("None") {
        if after.starts_with(char::is_whitespace) {
            rest = after.trim_start();
        } else {
            return None;
        }
    } else if let Some(after) = rest.strip_prefix("Key") {
        if after.starts_with(char::is_whitespace) {
            rest = after.trim_start();
        } else {
            return None;
        }
    } else if let Some(after) = rest.strip_prefix("Password") {
        let after_pw = after.trim_start();
        if let Some(after_lvl) = after_pw.strip_prefix('A').or_else(|| after_pw.strip_prefix('B')) {
            if after_lvl.starts_with(char::is_whitespace) {
                rest = after_lvl.trim_start();
            } else {
                return None;
            }
        } else {
            return None;
        }
    } else {
        return None;
    }

    // Find trailing `<Yes|No> <Yes|No> <Protection>`
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.len() < 4 {
        return None;
    }
    // Scan for the first `<Yes|No>` followed by `<Yes|No>` from the right
    for idx in (1..tokens.len().saturating_sub(2)).rev() {
        let a = tokens[idx];
        let b = tokens[idx + 1];
        if (a == "Yes" || a == "No") && (b == "Yes" || b == "No") {
            // Reconstruct exact spacing of title up to token idx by scanning original `rest`
            // Find the position of token `idx` after skipping `idx` tokens from `rest`
            if let Some(title) = extract_prefix_before_yes_no_pair(rest) {
                return Some((pnum, title));
            }
            return Some((pnum, tokens[..idx].join(" ")));
        }
    }
    None
}

fn extract_prefix_before_yes_no_pair(rest: &str) -> Option<String> {
    // Walk tokens with their byte spans in `rest`
    let mut spans: Vec<(usize, usize, &str)> = Vec::new();
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if start < i {
            spans.push((start, i, &rest[start..i]));
        }
    }
    for k in 1..spans.len().saturating_sub(2) {
        let a = spans[k].2;
        let b = spans[k + 1].2;
        if (a == "Yes" || a == "No") && (b == "Yes" || b == "No") {
            let title = rest[..spans[k].0].trim();
            if !title.is_empty() {
                return Some(title.to_string());
            }
        }
    }
    None
}

/// Parse a Message Library row:
/// `^\s*(\d+)\s+(?:Screen|Printer|Both)\s+(Normal|Double High|Double Wide|Quad)\s+(\d+)\s+(\d+)\s*(.*)$`
fn parse_message_lib_row(raw: &str) -> Option<(String, i32, i32, String)> {
    let s = raw.trim_start();
    let num_end = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if num_end == 0 {
        return None;
    }
    let mid = s[..num_end].to_string();
    let mut rest = s[num_end..].trim_start();

    let mut matched_dest = false;
    for dest in ["Screen", "Printer", "Both"] {
        if let Some(after) = rest.strip_prefix(dest) {
            if after.starts_with(char::is_whitespace) {
                rest = after.trim_start();
                matched_dest = true;
                break;
            }
        }
    }
    if !matched_dest {
        return None;
    }

    let mut matched_font = false;
    for font in ["Double High", "Double Wide", "Normal", "Quad"] {
        if let Some(after) = rest.strip_prefix(font) {
            if after.starts_with(char::is_whitespace) {
                rest = after.trim_start();
                matched_font = true;
                break;
            }
        }
    }
    if !matched_font {
        return None;
    }

    let fg_end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if fg_end == 0 {
        return None;
    }
    let fg = rest[..fg_end].parse::<i32>().ok()?;
    rest = rest[fg_end..].trim_start();

    let bg_end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if bg_end == 0 {
        return None;
    }
    let bg = rest[..bg_end].parse::<i32>().ok()?;
    let msg_text = rest[bg_end..].trim().to_string();
    Some((mid, fg, bg, msg_text))
}

/// Parse an Allen-Bradley PLC-5 / SLC-500 address starting at byte 0 of `s` and return its length.
/// Supports `I:012/4`, `O:013/5`, `B353/223`, `B3:0/7`, `N7:10/0`, `T4:0.DN`, `F8:2`.
fn match_plc_addr_body(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let lead = bytes[0].to_ascii_uppercase();
    let is_io = matches!(lead, b'I' | b'O');
    if !is_io && !matches!(lead, b'B' | b'N' | b'F' | b'S' | b'T' | b'C') {
        return None;
    }
    let mut pos = 1;
    let file_digits_start = pos;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    if !is_io && pos == file_digits_start {
        return None;
    }
    if pos >= bytes.len() {
        return None;
    }
    if bytes[pos] == b':' {
        pos += 1;
        let word_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == word_start {
            return None;
        }
        // Optional .DN / .EN / .ACC / .PRE subelement
        if pos < bytes.len() && bytes[pos] == b'.' {
            let sub_start = pos + 1;
            let mut sub_end = sub_start;
            while sub_end < bytes.len() && bytes[sub_end].is_ascii_alphabetic() {
                sub_end += 1;
            }
            if sub_end > sub_start {
                pos = sub_end;
            }
        }
        // Optional /bit
        if pos < bytes.len() && bytes[pos] == b'/' {
            let bit_start = pos + 1;
            let mut bit_end = bit_start;
            while bit_end < bytes.len() && bytes[bit_end].is_ascii_digit() {
                bit_end += 1;
            }
            if bit_end > bit_start {
                pos = bit_end;
            }
        }
        Some(pos)
    } else if !is_io && bytes[pos] == b'/' {
        pos += 1;
        let bit_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == bit_start {
            return None;
        }
        Some(pos)
    } else {
        None
    }
}

/// Extract an optional leading PLC address (with optional `ALIAS.` prefix) from a
/// PanelMate Message Library text entry.
///
/// Example: `"B353/223 Station 1 Disable Relay"` -> `Some(("B353/223", "Station 1 Disable Relay"))`.
pub fn split_leading_plc_address(raw: &str) -> Option<(String, String)> {
    let s = raw.trim_start();
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut addr_end: Option<usize> = None;

    // 1. Try optional ALIAS. prefix (e.g. BOT.B450/7)
    let mut alias_len = 0;
    while alias_len < bytes.len()
        && (bytes[alias_len].is_ascii_alphanumeric() || bytes[alias_len] == b'_')
    {
        alias_len += 1;
    }
    if alias_len > 0 && alias_len + 1 < bytes.len() && bytes[alias_len] == b'.' {
        if let Some(body_len) = match_plc_addr_body(&s[alias_len + 1..]) {
            addr_end = Some(alias_len + 1 + body_len);
        }
    }

    // 2. Fallback to unaliased PLC address
    if addr_end.is_none() {
        addr_end = match_plc_addr_body(s);
    }

    let end = addr_end?;
    let after = &s[end..];
    let after_bytes = after.as_bytes();
    if after_bytes.is_empty() {
        return None;
    }

    // Separator: whitespace+ (optionally followed by '-'|':' + whitespace+), or '-'|':' + whitespace+
    let rest = if after_bytes[0].is_ascii_whitespace() {
        let t = after.trim_start();
        let tb = t.as_bytes();
        if tb.len() >= 2 && (tb[0] == b'-' || tb[0] == b':') && tb[1].is_ascii_whitespace() {
            t[1..].trim()
        } else {
            t.trim()
        }
    } else if after_bytes.len() >= 2
        && (after_bytes[0] == b'-' || after_bytes[0] == b':')
        && after_bytes[1].is_ascii_whitespace()
    {
        after[1..].trim()
    } else {
        return None;
    };

    if rest.is_empty() {
        return None;
    }
    Some((s[..end].to_ascii_uppercase(), rest.to_string()))
}

fn parse_all_ints(raw: &str, expected: usize) -> Option<Vec<i32>> {
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    if tokens.len() != expected {
        return None;
    }
    let mut out = Vec::with_capacity(expected);
    for t in tokens {
        if !t.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        out.push(t.parse::<i32>().ok()?);
    }
    Some(out)
}

/// Parse a Static Text Element row:
/// `^\s*(\d+)\s+(\d+)\s+(\d+)\s+(?:Yes|No)\s+(Yes|No)\s+(.*?)\s*(Normal|Double High|Double Wide|Quad)\s+(\d+)\s+(\d+)\s*(.*)$`
struct ParsedTextRow {
    vo: i32,
    x: i32,
    y: i32,
    cond_vis: bool,
    vis_expr_raw: String,
    font_name: String,
    fg_idx: i32,
    bg_idx: i32,
    text: String,
}

fn parse_text_element_row(raw: &str) -> Option<ParsedTextRow> {
    fn take_uint(input: &str) -> Option<(i32, &str)> {
        let t = input.trim_start();
        let end = t.bytes().take_while(|b| b.is_ascii_digit()).count();
        if end == 0 {
            return None;
        }
        let val = t[..end].parse::<i32>().ok()?;
        let rest = &t[end..];
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        Some((val, rest.trim_start()))
    }

    fn take_yes_no(input: &str) -> Option<(bool, &str)> {
        if let Some(after) = input.strip_prefix("Yes") {
            if after.starts_with(char::is_whitespace) {
                return Some((true, after.trim_start()));
            }
        }
        if let Some(after) = input.strip_prefix("No") {
            if after.starts_with(char::is_whitespace) {
                return Some((false, after.trim_start()));
            }
        }
        None
    }

    let s = raw.trim_start();
    let (vo, r1) = take_uint(s)?;
    let (x, r2) = take_uint(r1)?;
    let (y, r3) = take_uint(r2)?;
    let (_first_yn, r4) = take_yes_no(r3)?;
    let (cond_vis, r5) = take_yes_no(r4)?;

    // Locate the first occurrence of font name followed by `<fg_idx> <bg_idx>`
    let fonts = ["Double High", "Double Wide", "Normal", "Quad"];
    let mut best: Option<(usize, &str, i32, i32, String)> = None;
    for font in fonts {
        let mut search_from = 0usize;
        while let Some(rel) = r5[search_from..].find(font) {
            let pos = search_from + rel;
            let after_font = &r5[pos + font.len()..];
            if after_font.starts_with(char::is_whitespace) {
                let after_ws = after_font.trim_start();
                if let Some((fg_idx, r_fg)) = take_uint(after_ws) {
                    if let Some((bg_idx, r_bg)) = take_uint(r_fg) {
                        let txt = r_bg.trim_end().to_string();
                        if best.is_none() || pos < best.as_ref().unwrap().0 {
                            best = Some((pos, font, fg_idx, bg_idx, txt));
                        }
                        break;
                    }
                }
            }
            search_from = pos + font.len();
        }
    }

    let (font_pos, font_name, fg_idx, bg_idx, text) = best?;
    let vis_expr_raw = r5[..font_pos].trim().to_string();

    Some(ParsedTextRow {
        vo,
        x,
        y,
        cond_vis,
        vis_expr_raw,
        font_name: font_name.to_uppercase(),
        fg_idx,
        bg_idx,
        text,
    })
}

/// Parse a Control Definitions row:
/// `^\s*([1-5])\s+(.*?)\s+(\d+)\s+(\d+)\s+(\[[^\[\]]+\])\s*$`
fn parse_control_def_row(raw: &str) -> Option<(String, String, i32, i32, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let first = trimmed.as_bytes()[0];
    if !(b'1'..=b'5').contains(&first) {
        return None;
    }
    if trimmed.len() < 2 || !trimmed.as_bytes()[1].is_ascii_whitespace() {
        return None;
    }
    let slot = (first as char).to_string();
    let open_br = trimmed.rfind('[')?;
    if !trimmed.ends_with(']') {
        return None;
    }
    let bracket_expr = trimmed[open_br..].to_string();
    let before_br = trimmed[1..open_br].trim_end();
    // Extract trailing `<fg> <bg>` ints from `before_br`
    let last_ws = before_br.rfind(char::is_whitespace)?;
    let bg_str = &before_br[last_ws + 1..];
    if !bg_str.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let bg_idx = bg_str.parse::<i32>().ok()?;
    let before_bg = before_br[..last_ws].trim_end();
    let prev_ws = before_bg.rfind(char::is_whitespace)?;
    let fg_str = &before_bg[prev_ws + 1..];
    if !fg_str.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let fg_idx = fg_str.parse::<i32>().ok()?;
    let label_raw = before_bg[..prev_ws].trim();
    Some((slot, label_raw.to_string(), fg_idx, bg_idx, bracket_expr))
}

fn utc_iso_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_unix_iso(secs)
}

pub fn format_unix_iso(secs: u64) -> String {
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm)
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00",
        year, m, d, hour, min, sec
    )
}

fn split_report_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            lines.push(text[start..i].to_string());
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
            start = i;
        } else if bytes[i] == b'\n' {
            lines.push(text[start..i].to_string());
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        lines.push(text[start..].to_string());
    }
    lines
}

/// Parse a real PanelMate Power Pro Configuration Report plain-text printout into `ProjectSchema`.
pub fn parse_panelmate_print_report(text: &str) -> ProjectSchema {
    let lines = split_report_lines(text);

    let mut config_name = "PanelMate Power Pro Project".to_string();
    let mut default_plc = String::new();
    let mut startup_page_num: Option<i32> = None;
    let mut raw_page_change_to_plc = String::new();
    let mut raw_page_change_from_plc = String::new();
    let mut messages: BTreeMap<String, String> = BTreeMap::new();
    let mut message_styles: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut page_directory: BTreeMap<i32, String> = BTreeMap::new();

    // Pass 1: Global metadata, Page Directory, and Message Library
    let mut in_page_dir = false;
    let mut in_msg_lib = false;
    let mut last_msg_id: Option<String> = None;

    let mut i = 0usize;
    while i < lines.len() {
        let raw = &lines[i];
        let stripped = raw.trim();

        if is_footer_line(raw) {
            i += 1;
            continue;
        }

        if let Some(after) = stripped.strip_prefix("Configuration Name:") {
            let candidate = after.trim();
            if !candidate.is_empty() {
                config_name = candidate.to_string();
            }
        } else if let Some(after) = stripped.strip_prefix("Default PLC Name:") {
            default_plc = after.trim().to_string();
        } else if let Some(after) = stripped.strip_prefix("Page Change Register to PLC:") {
            let candidate = after.trim();
            if !candidate.is_empty() {
                raw_page_change_to_plc = candidate.to_string();
            }
        } else if let Some(after) = stripped.strip_prefix("Page Change Register from PLC:") {
            let candidate = after.trim();
            if !candidate.is_empty() {
                raw_page_change_from_plc = candidate.to_string();
            }
        } else if let Some(after) = stripped.strip_prefix("Startup Page:") {
            let trimmed_a = after.trim_start();
            let d_end = trimmed_a.bytes().take_while(|b| b.is_ascii_digit()).count();
            if d_end > 0 {
                if let Ok(n) = trimmed_a[..d_end].parse::<i32>() {
                    startup_page_num = Some(n);
                }
            }
        } else if stripped.starts_with("Directory of Selected Configuration Pages") {
            in_page_dir = true;
            in_msg_lib = false;
        } else if stripped.starts_with("Flexible Page Layout") {
            in_page_dir = false;
        } else if stripped == "Message Library" || stripped == "Message Library (continued)" {
            in_msg_lib = true;
            in_page_dir = false;
        } else if stripped == "Template Data" {
            break;
        } else if in_page_dir {
            if let Some((pnum, ptitle)) = parse_page_directory_row(raw) {
                page_directory.insert(pnum, ptitle);
            }
        } else if in_msg_lib {
            if let Some((mid, fg, bg, msg_text)) = parse_message_lib_row(raw) {
                let mut st = BTreeMap::new();
                st.insert("fg".to_string(), color_index_to_hex(fg, "#ffffff"));
                st.insert("bg".to_string(), color_index_to_hex(bg, "#1e293b"));
                messages.insert(mid.clone(), msg_text);
                message_styles.insert(mid.clone(), st);
                last_msg_id = Some(mid);
            } else if let Some(ref mid) = last_msg_id {
                if !stripped.is_empty() && leading_spaces(raw) >= 35 {
                    if !stripped.starts_with("Message Library")
                        && !stripped.contains("Configuration Information")
                    {
                        if let Some(existing) = messages.get_mut(mid) {
                            let joined = format!("{} {}", existing, stripped);
                            *existing = joined.trim().to_string();
                        }
                    }
                }
            }
        }

        i += 1;
    }

    // Post-process completed Message Library entries to move leading PLC addresses
    // (e.g. "B353/223 Station 1...") into message_addresses for right-side display.
    let mut message_addresses: BTreeMap<String, String> = BTreeMap::new();
    for (mid, raw_msg) in messages.iter_mut() {
        if let Some((addr, clean_text)) = split_leading_plc_address(raw_msg) {
            *raw_msg = clean_text;
            message_addresses.insert(mid.clone(), addr);
        }
    }

    // Pass 2: Parse each page's Template Data and Static Graphic Data
    let mut pages_by_num: BTreeMap<i32, PageDef> = BTreeMap::new();
    let mut current_page_num: Option<i32> = None;
    let mut current_section = String::new();
    let mut tpl_counters: BTreeMap<i32, i32> = BTreeMap::new();
    let mut last_text_prim_idx: Option<usize> = None;
    let mut last_vtxt_tpl_idx: Option<(usize, String, i32)> = None;

    let mut idx = i.saturating_sub(3);

    while idx < lines.len() {
        let raw = &lines[idx];
        let stripped = raw.trim();

        if is_footer_line(raw) {
            idx += 1;
            continue;
        }

        if let Some((pnum, ptitle)) = match_page_title_header(raw) {
            let mut look = idx + 1;
            while look < lines.len() && lines[look].trim().is_empty() {
                look += 1;
            }
            if look < lines.len() {
                let nxt = lines[look].trim();
                if nxt == "Template Data"
                    || nxt == "Static Graphic Data"
                    || nxt.ends_with("(continued)")
                    || nxt.ends_with("Template(s)")
                    || nxt.ends_with("Element(s)")
                {
                    pages_by_num.entry(pnum).or_insert_with(|| {
                        let clean_title = page_directory
                            .get(&pnum)
                            .cloned()
                            .unwrap_or_else(|| ptitle.clone());
                        PageDef {
                            id: format!("page_{}", pnum),
                            number: pnum,
                            title: clean_title,
                            layout_mode: "pixel".to_string(),
                            canvas_width: 640,
                            canvas_height: 464,
                            grid_cols: 12,
                            grid_rows: 8,
                            background_color: "#081b4d".to_string(),
                            primitives: Vec::new(),
                            templates: Vec::new(),
                        }
                    });
                    tpl_counters.entry(pnum).or_insert(0);
                    current_page_num = Some(pnum);
                    last_text_prim_idx = None;
                    last_vtxt_tpl_idx = None;
                    idx += 1;
                    continue;
                }
            }
        }

        let pnum = match current_page_num {
            Some(n) => n,
            None => {
                idx += 1;
                continue;
            }
        };

        // Section switches
        let base_section = stripped.strip_suffix(" (continued)").unwrap_or(stripped);
        if matches!(
            base_section,
            "Template Data"
                | "Static Graphic Data"
                | "Variable-Sized Control Button Template(s)"
                | "Variable-Sized Display Template(s)"
                | "Variable-Sized Readout Template(s)"
                | "Readout Template(s)"
                | "Variable-Sized Indicator Template(s)"
                | "Indicator Template(s)"
                | "Variable-Sized Bar Template(s)"
                | "Bar Template(s)"
                | "Rectangle Element(s)"
                | "Line Element(s)"
                | "Text Element(s)"
                | "Bitmap Element(s)"
        ) {
            current_section = base_section.to_string();
            last_text_prim_idx = None;
            last_vtxt_tpl_idx = None;
            idx += 1;
            continue;
        }

        // --- Static Graphic Data: Rectangles ---
        if current_section == "Rectangle Element(s)" {
            if let Some(nums) = parse_all_ints(raw, 8) {
                let (vo, x, y, w, h, pen_w, pen_c, fill_c) = (
                    nums[0], nums[1], nums[2], nums[3], nums[4], nums[5], nums[6], nums[7],
                );
                let fill_hex = color_index_to_hex(fill_c, "none");
                let stroke_hex = color_index_to_hex(pen_c, "#475569");
                let page = pages_by_num.get_mut(&pnum).unwrap();
                if x == 0 && y == 0 && w >= 630 && h >= 450 && fill_hex != "none" {
                    page.background_color = fill_hex.clone();
                }
                page.primitives.push(BackgroundPrimitive {
                    prim_type: "rect".to_string(),
                    x: x as f64,
                    y: y as f64,
                    w: w as f64,
                    h: h as f64,
                    fill: fill_hex,
                    stroke: stroke_hex,
                    stroke_width: pen_w.max(1) as f64,
                    z_index: vo,
                    ..Default::default()
                });
            }
            idx += 1;
            continue;
        }

        // --- Static Graphic Data: Lines ---
        if current_section == "Line Element(s)" {
            if let Some(nums) = parse_all_ints(raw, 7) {
                let (vo, x1, y1, x2, y2, pen_w, pen_c) = (
                    nums[0], nums[1], nums[2], nums[3], nums[4], nums[5], nums[6],
                );
                let page = pages_by_num.get_mut(&pnum).unwrap();
                page.primitives.push(BackgroundPrimitive {
                    prim_type: "line".to_string(),
                    x1: x1 as f64,
                    y1: y1 as f64,
                    x2: x2 as f64,
                    y2: y2 as f64,
                    stroke: color_index_to_hex(pen_c, "#475569"),
                    stroke_width: pen_w.max(1) as f64,
                    z_index: vo,
                    ..Default::default()
                });
            }
            idx += 1;
            continue;
        }

        // --- Static Graphic Data: Text Elements ---
        if current_section == "Text Element(s)" {
            if let Some(row) = parse_text_element_row(raw) {
                let fg_hex = color_index_to_hex(row.fg_idx, "#ffffff");
                let bg_hex = color_index_to_hex(row.bg_idx, "none");
                let fs = font_size_for(&row.font_name);
                let page = pages_by_num.get_mut(&pnum).unwrap();
                if row.cond_vis && !row.vis_expr_raw.is_empty() {
                    let norm_vis = normalize_panelmate_expression(&row.vis_expr_raw, &default_plc);
                    let vis_tags = extract_tags(&norm_vis);
                    let est_w = ((row.text.len().max(4) as i32) * ((fs as f64 * 0.65) as i32).max(7))
                        .min(640 - row.x)
                        .max(24);
                    let est_h = ((fs as f64 * 1.4) as i32).max(14);
                    let counter = tpl_counters.entry(pnum).or_insert(0);
                    *counter += 1;
                    let tid = format!("p{}_vtxt_{}", pnum, *counter);
                    let mut opts = BTreeMap::new();
                    opts.insert("pixel_style".to_string(), JsonValue::Bool(true));
                    opts.insert("visibility_text".to_string(), JsonValue::Bool(true));
                    opts.insert("font_size".to_string(), JsonValue::Int(fs as i64));
                    page.templates.push(TemplateDef {
                        id: tid,
                        tpl_type: "indicator".to_string(),
                        name: if row.text.is_empty() {
                            format!("Status {}", row.vo)
                        } else {
                            row.text.clone()
                        },
                        x: row.x,
                        y: row.y,
                        w: est_w,
                        h: est_h,
                        z_index: row.vo,
                        tags: vis_tags,
                        value_expression: None,
                        states: vec![
                            StateCondition {
                                expression: norm_vis,
                                label: row.text,
                                message_id: None,
                                fg: fg_hex,
                                bg: if bg_hex != "none" {
                                    bg_hex
                                } else {
                                    "transparent".to_string()
                                },
                                blink: false,
                            },
                            StateCondition {
                                expression: "true".to_string(),
                                label: String::new(),
                                message_id: None,
                                fg: "transparent".to_string(),
                                bg: "transparent".to_string(),
                                blink: false,
                            },
                        ],
                        action: None,
                        options: opts,
                    });
                    last_text_prim_idx = None;
                    last_vtxt_tpl_idx = Some((page.templates.len() - 1, row.vis_expr_raw, fs));
                } else {
                    page.primitives.push(BackgroundPrimitive {
                        prim_type: "text".to_string(),
                        x: row.x as f64,
                        y: row.y as f64,
                        text: row.text,
                        color: fg_hex,
                        bg_color: if bg_hex == "none" { None } else { Some(bg_hex) },
                        font_size: fs,
                        bold: row.font_name != "NORMAL",
                        z_index: row.vo,
                        ..Default::default()
                    });
                    last_text_prim_idx = Some(page.primitives.len() - 1);
                    last_vtxt_tpl_idx = None;
                }
            } else if !stripped.is_empty()
                && !stripped.starts_with("rder")
                && !stripped.starts_with("sual")
            {
                let indent = leading_spaces(raw);
                if let Some(tp_idx) = last_text_prim_idx {
                    if indent >= 55 {
                        let page = pages_by_num.get_mut(&pnum).unwrap();
                        if let Some(prim) = page.primitives.get_mut(tp_idx) {
                            prim.text = format!("{} {}", prim.text, stripped).trim().to_string();
                        }
                    }
                } else if let Some((tpl_idx, ref mut raw_vis, fs)) = last_vtxt_tpl_idx {
                    let page = pages_by_num.get_mut(&pnum).unwrap();
                    if let Some(tpl) = page.templates.get_mut(tpl_idx) {
                        if indent >= 70 {
                            // Wrapped Text column continuation (e.g. "LEFT BOBBIN" + "OUT OF STOCK")
                            if let Some(first_state) = tpl.states.first_mut() {
                                let joined = format!("{} {}", first_state.label, stripped)
                                    .trim()
                                    .to_string();
                                first_state.label = joined.clone();
                                tpl.name = joined.clone();
                                tpl.w = ((joined.len().max(4) as i32)
                                    * ((fs as f64 * 0.65) as i32).max(7))
                                .min(640 - tpl.x)
                                .max(24);
                            }
                        } else if (30..70).contains(&indent) {
                            // Wrapped Visibility Expression continuation (e.g. "[S,B220:2/4]&~[S," + "B220:2/1]")
                            raw_vis.push_str(stripped);
                            let norm_vis =
                                normalize_panelmate_expression(raw_vis, &default_plc);
                            tpl.tags = extract_tags(&norm_vis);
                            if let Some(first_state) = tpl.states.first_mut() {
                                first_state.expression = norm_vis;
                            }
                        }
                    }
                }
            }
            idx += 1;
            continue;
        }

        // --- Template blocks (begin with `Visual Order...`) ---
        if stripped.starts_with("Visual Order") && current_section.ends_with("Template(s)") {
            let (vo_blk, next_idx) = collect_stairstep_block(&lines, idx);
            idx = next_idx;
            let vo_fields = extract_labeled_fields(
                &vo_blk,
                &[
                    "Visual Order:",
                    "X Origin:",
                    "Y Origin:",
                    "X Size:",
                    "Y Size:",
                    "Font:",
                    "Units:",
                    "Deadband Range:",
                    "Alarm Ack:",
                ],
            );
            let vo = parse_int_safe(vo_fields.get("Visual Order:").map(String::as_str), 0);
            let x = parse_int_safe(vo_fields.get("X Origin:").map(String::as_str), 0).max(0);
            let y = parse_int_safe(vo_fields.get("Y Origin:").map(String::as_str), 0).max(0);
            let w = parse_int_safe(vo_fields.get("X Size:").map(String::as_str), 40).max(1);
            let h = parse_int_safe(vo_fields.get("Y Size:").map(String::as_str), 20).max(1);
            let units = vo_fields
                .get("Units:")
                .map(|s| s.trim().to_string())
                .unwrap_or_default();

            let mut lens_color: Option<String> = None;
            let mut fg_color: Option<String> = None;
            let mut bg_color: Option<String> = None;
            let mut decimals: i32 = 0;
            let mut device_name = String::new();
            let mut value_expr = String::new();
            let mut value2_expr = String::new();
            let mut msg_expr = String::new();
            let mut ct_type = String::new();
            let mut ct_val = String::new();
            let mut control_defs: Vec<JsonValue> = Vec::new();
            let mut control_addrs: Vec<String> = Vec::new();
            let mut target_write_addr = String::new();
            let mut bar_min: Option<f64> = None;
            let mut bar_max: Option<f64> = None;
            let mut in_ctrl_defs = false;

            while idx < lines.len() {
                let lraw = &lines[idx];
                let ls = lraw.trim();
                if is_footer_line(lraw) {
                    idx += 1;
                    continue;
                }
                if match_page_title_header(lraw).is_some() {
                    let mut look = idx + 1;
                    while look < lines.len() && lines[look].trim().is_empty() {
                        look += 1;
                    }
                    if look < lines.len() && lines[look].trim().ends_with("(continued)") {
                        idx = look + 1;
                        continue;
                    }
                    break;
                }
                if ls.starts_with("Visual Order")
                    || ls.ends_with("Template(s)")
                    || ls == "Static Graphic Data"
                    || ls == "Template Data"
                {
                    break;
                }

                if ls == "Control Definitions" {
                    in_ctrl_defs = true;
                    idx += 1;
                    continue;
                }

                if in_ctrl_defs {
                    if let Some(after) = ls.strip_prefix("Target Word Address:") {
                        let twa = normalize_panelmate_expression(after, &default_plc);
                        let twa_tags = extract_tags(&twa);
                        target_write_addr = twa_tags.into_iter().next().unwrap_or(twa);
                        idx += 1;
                        continue;
                    }
                    if let Some((slot, label_raw, fg_idx, bg_idx, bracket_expr)) =
                        parse_control_def_row(lraw)
                    {
                        let clabel = clean_panelmate_multiline(&label_raw, true);
                        let caddr = normalize_panelmate_expression(&bracket_expr, &default_plc);
                        control_addrs.push(caddr.clone());
                        control_defs.push(JsonValue::from_pairs([
                            ("slot", JsonValue::String(slot)),
                            ("label", JsonValue::String(clabel)),
                            ("fg", JsonValue::String(color_index_to_hex(fg_idx, "#ffffff"))),
                            ("bg", JsonValue::String(color_index_to_hex(bg_idx, "#1e293b"))),
                            ("address", JsonValue::String(caddr)),
                        ]));
                    }
                    idx += 1;
                    continue;
                }

                if ls.starts_with("Minimum Calibration:") {
                    let (cal_blk, next_idx) = collect_stairstep_block(&lines, idx);
                    idx = next_idx;
                    let cal_fields = extract_labeled_fields(
                        &cal_blk,
                        &["Minimum Calibration:", "Maximum Calibration:"],
                    );
                    if let Some(v) = cal_fields.get("Minimum Calibration:") {
                        if let Ok(f) = v.trim().parse::<f64>() {
                            bar_min = Some(f);
                        }
                    }
                    if let Some(v) = cal_fields.get("Maximum Calibration:") {
                        if let Ok(f) = v.trim().parse::<f64>() {
                            bar_max = Some(f);
                        }
                    }
                } else if let Some(after) = ls.strip_prefix("Lens Color:") {
                    lens_color = Some(color_index_to_hex(parse_int_safe(Some(after), 18), "#cbd5e1"));
                    idx += 1;
                } else if ls.starts_with("Foreground Color:") {
                    if let Some(pos) = ls.find("Foreground Color:") {
                        let after = &ls[pos + "Foreground Color:".len()..];
                        fg_color = Some(color_index_to_hex(parse_int_safe(Some(after), 7), "#ffffff"));
                    }
                    if let Some(pos) = ls.find("Background Color:") {
                        let after = &ls[pos + "Background Color:".len()..];
                        bg_color = Some(color_index_to_hex(parse_int_safe(Some(after), 0), "#1e293b"));
                    }
                    idx += 1;
                } else if let Some(after) = ls
                    .strip_prefix("Decimal Places:")
                    .or_else(|| ls.strip_prefix("Decimal Place:"))
                {
                    decimals = parse_int_safe(Some(after), 0);
                    idx += 1;
                } else if let Some(after) = ls.strip_prefix("Device Name:") {
                    device_name = clean_panelmate_multiline(after.trim(), false);
                    idx += 1;
                } else if let Some(after) = ls
                    .strip_prefix("Value Expression:")
                    .or_else(|| ls.strip_prefix("Value 1 Expression:"))
                {
                    value_expr = normalize_panelmate_expression(after, &default_plc);
                    idx += 1;
                } else if let Some(after) = ls.strip_prefix("Value 2 Expression:") {
                    value2_expr = normalize_panelmate_expression(after, &default_plc);
                    idx += 1;
                } else if let Some(after) = ls.strip_prefix("Message Expression:") {
                    msg_expr = normalize_panelmate_expression(after, &default_plc);
                    idx += 1;
                } else if ls.starts_with("Control Type:") {
                    let (ct_blk, next_idx) = collect_stairstep_block(&lines, idx);
                    idx = next_idx;
                    let (t, _rk, v) = extract_control_type_block(&ct_blk);
                    ct_type = t;
                    ct_val = v;
                } else {
                    idx += 1;
                }
            }

            // Emit TemplateDef based on current_section
            let page = pages_by_num.get_mut(&pnum).unwrap();
            let counter = tpl_counters.entry(pnum).or_insert(0);

            if current_section.contains("Control Button") {
                *counter += 1;
                let tid = format!("p{}_btn_{}", pnum, *counter);
                let mut action: Option<WriteAction> = None;
                let mut tags: Vec<String> = Vec::new();
                let ct_low = ct_type.to_lowercase();

                if ct_low.contains("page change") {
                    if ct_val.contains('[') {
                        let norm_reg = normalize_panelmate_expression(&ct_val, &default_plc);
                        let reg_tags = extract_tags(&norm_reg);
                        let first_tag = reg_tags.first().cloned();
                        tags = reg_tags;
                        action = Some(WriteAction {
                            action_type: "GOTO_PAGE".to_string(),
                            address: first_tag,
                            target_page: Some("__PREV_PAGE__".to_string()),
                            ..Default::default()
                        });
                    } else {
                        let pnum_target = parse_int_safe(Some(&ct_val), -1);
                        if pnum_target == 101 || pnum_target == 10001 {
                            action = Some(WriteAction {
                                action_type: "GOTO_PAGE".to_string(),
                                target_page: Some("__OFFLINE__".to_string()),
                                ..Default::default()
                            });
                        } else if pnum_target >= 0 {
                            action = Some(WriteAction {
                                action_type: "GOTO_PAGE".to_string(),
                                target_page: Some(format!("page_{}", pnum_target)),
                                ..Default::default()
                            });
                        }
                    }
                } else {
                    let norm_ref = normalize_panelmate_expression(&ct_val, &default_plc);
                    if !norm_ref.is_empty() {
                        tags = extract_tags(&norm_ref);
                        let target_addr = tags.first().cloned().unwrap_or(norm_ref);
                        if ct_low.contains("maintained") || ct_low.contains("toggle") {
                            action = Some(WriteAction {
                                action_type: "TOGGLE".to_string(),
                                address: Some(target_addr),
                                ..Default::default()
                            });
                        } else if ct_low.contains("set") {
                            action = Some(WriteAction {
                                action_type: "SET".to_string(),
                                address: Some(target_addr),
                                value: Some(JsonValue::Int(1)),
                                ..Default::default()
                            });
                        } else if ct_low.contains("reset") {
                            action = Some(WriteAction {
                                action_type: "RESET".to_string(),
                                address: Some(target_addr),
                                value: Some(JsonValue::Int(0)),
                                ..Default::default()
                            });
                        } else {
                            let is_nc = ct_low.contains("closed");
                            action = Some(WriteAction {
                                action_type: "MOMENTARY".to_string(),
                                address: Some(target_addr),
                                press_value: JsonValue::Int(if is_nc { 0 } else { 1 }),
                                release_value: JsonValue::Int(if is_nc { 1 } else { 0 }),
                                ..Default::default()
                            });
                        }
                    }
                }

                let bg = lens_color.unwrap_or_else(|| "#cbd5e1".to_string());
                let fg = if matches!(
                    bg.as_str(),
                    "#cbd5e1" | "#f1f5f9" | "#ffffff" | "#facc15" | "#fde047" | "#0ed1b2"
                ) {
                    "#0f172a".to_string()
                } else {
                    "#ffffff".to_string()
                };
                let mut opts = BTreeMap::new();
                opts.insert("pixel_style".to_string(), JsonValue::Bool(true));
                opts.insert("classic_clean".to_string(), JsonValue::Bool(true));
                opts.insert("hide_inline_label".to_string(), JsonValue::Bool(true));

                page.templates.push(TemplateDef {
                    id: tid,
                    tpl_type: "control_button".to_string(),
                    name: String::new(),
                    x,
                    y,
                    w,
                    h,
                    z_index: vo,
                    tags,
                    value_expression: None,
                    states: vec![StateCondition {
                        expression: "true".to_string(),
                        label: String::new(),
                        message_id: None,
                        fg,
                        bg,
                        blink: false,
                    }],
                    action,
                    options: opts,
                });
            } else if current_section.contains("Display") {
                *counter += 1;
                let tid = format!("p{}_disp_{}", pnum, *counter);
                let mut tags = extract_tags(&msg_expr);
                for ca in &control_addrs {
                    for t in extract_tags(ca) {
                        if !tags.contains(&t) {
                            tags.push(t);
                        }
                    }
                }
                let mut opts = BTreeMap::new();
                opts.insert("pixel_style".to_string(), JsonValue::Bool(true));
                opts.insert("message_display".to_string(), JsonValue::Bool(true));
                if !control_defs.is_empty() {
                    opts.insert("controls".to_string(), JsonValue::Array(control_defs));
                }
                page.templates.push(TemplateDef {
                    id: tid,
                    tpl_type: "indicator".to_string(),
                    name: format!("Display {}", vo),
                    x,
                    y,
                    w,
                    h,
                    z_index: vo,
                    tags,
                    value_expression: if msg_expr.is_empty() { None } else { Some(msg_expr) },
                    states: vec![StateCondition {
                        expression: "true".to_string(),
                        label: String::new(),
                        message_id: None,
                        fg: "#f1f5f9".to_string(),
                        bg: "#0f172a".to_string(),
                        blink: false,
                    }],
                    action: None,
                    options: opts,
                });
            } else if current_section.contains("Readout") {
                *counter += 1;
                let tid = format!("p{}_ro_{}", pnum, *counter);
                let mut tags = extract_tags(&value_expr);
                if !value2_expr.is_empty() {
                    for t in extract_tags(&value2_expr) {
                        if !tags.contains(&t) {
                            tags.push(t);
                        }
                    }
                }
                for ca in &control_addrs {
                    for t in extract_tags(ca) {
                        if !tags.contains(&t) {
                            tags.push(t);
                        }
                    }
                }
                if !target_write_addr.is_empty() && !tags.contains(&target_write_addr) {
                    tags.push(target_write_addr.clone());
                }

                let mut opts = BTreeMap::new();
                opts.insert("pixel_style".to_string(), JsonValue::Bool(true));
                opts.insert("decimals".to_string(), JsonValue::Int(decimals as i64));
                opts.insert("units".to_string(), JsonValue::String(units));
                opts.insert(
                    "fg".to_string(),
                    JsonValue::String(fg_color.unwrap_or_else(|| "#ffffff".to_string())),
                );
                opts.insert(
                    "bg".to_string(),
                    JsonValue::String(bg_color.unwrap_or_else(|| "#0f172a".to_string())),
                );
                if !value2_expr.is_empty() {
                    opts.insert(
                        "secondary_value_expression".to_string(),
                        JsonValue::String(value2_expr.clone()),
                    );
                }
                if current_section == "Readout Template(s)" {
                    opts.insert("style".to_string(), JsonValue::from("panelmate_dual"));
                    opts.insert("header_text".to_string(), JsonValue::String(device_name.clone()));
                    opts.insert("primary_label".to_string(), JsonValue::from(""));
                    opts.insert("secondary_label".to_string(), JsonValue::from(""));
                    if value_expr.is_empty() {
                        opts.insert("hide_primary".to_string(), JsonValue::Bool(true));
                    }
                    if value2_expr.is_empty() {
                        opts.insert("hide_secondary".to_string(), JsonValue::Bool(true));
                    }
                }
                if !control_defs.is_empty() {
                    opts.insert("controls".to_string(), JsonValue::Array(control_defs));
                }
                if !target_write_addr.is_empty() {
                    opts.insert("editable".to_string(), JsonValue::Bool(true));
                    opts.insert("write_address".to_string(), JsonValue::String(target_write_addr));
                } else if !value_expr.is_empty()
                    && tags.len() == 1
                    && value_expr.trim().eq_ignore_ascii_case(&tags[0])
                {
                    opts.insert("editable".to_string(), JsonValue::Bool(true));
                }

                page.templates.push(TemplateDef {
                    id: tid,
                    tpl_type: "readout".to_string(),
                    name: device_name,
                    x,
                    y,
                    w,
                    h,
                    z_index: vo,
                    tags,
                    value_expression: if value_expr.is_empty() { None } else { Some(value_expr) },
                    states: Vec::new(),
                    action: None,
                    options: opts,
                });
            } else if current_section.contains("Bar") {
                *counter += 1;
                let tid = format!("p{}_bar_{}", pnum, *counter);
                let mut tags = extract_tags(&value_expr);
                for ca in &control_addrs {
                    for t in extract_tags(ca) {
                        if !tags.contains(&t) {
                            tags.push(t);
                        }
                    }
                }
                let mut opts = BTreeMap::new();
                opts.insert("pixel_style".to_string(), JsonValue::Bool(true));
                opts.insert("min".to_string(), JsonValue::Float(bar_min.unwrap_or(0.0)));
                opts.insert("max".to_string(), JsonValue::Float(bar_max.unwrap_or(100.0)));
                opts.insert("units".to_string(), JsonValue::String(units));
                opts.insert(
                    "orientation".to_string(),
                    JsonValue::from(if h >= w { "vertical" } else { "horizontal" }),
                );
                if !control_defs.is_empty() {
                    opts.insert("controls".to_string(), JsonValue::Array(control_defs));
                }
                page.templates.push(TemplateDef {
                    id: tid,
                    tpl_type: "bargraph".to_string(),
                    name: if device_name.is_empty() {
                        format!("Bar {}", vo)
                    } else {
                        device_name
                    },
                    x,
                    y,
                    w,
                    h,
                    z_index: vo,
                    tags,
                    value_expression: if value_expr.is_empty() { None } else { Some(value_expr) },
                    states: Vec::new(),
                    action: None,
                    options: opts,
                });
            } else if current_section.contains("Indicator") {
                *counter += 1;
                let tid = format!("p{}_ind_{}", pnum, *counter);
                let mut tags = extract_tags(&value_expr);
                for ca in &control_addrs {
                    for t in extract_tags(ca) {
                        if !tags.contains(&t) {
                            tags.push(t);
                        }
                    }
                }
                let mut opts = BTreeMap::new();
                opts.insert("pixel_style".to_string(), JsonValue::Bool(true));
                if !control_defs.is_empty() {
                    opts.insert("controls".to_string(), JsonValue::Array(control_defs));
                }
                page.templates.push(TemplateDef {
                    id: tid,
                    tpl_type: "indicator".to_string(),
                    name: if device_name.is_empty() {
                        format!("Indicator {}", vo)
                    } else {
                        device_name.clone()
                    },
                    x,
                    y,
                    w,
                    h,
                    z_index: vo,
                    tags,
                    value_expression: if value_expr.is_empty() { None } else { Some(value_expr) },
                    states: vec![StateCondition {
                        expression: "true".to_string(),
                        label: device_name,
                        message_id: None,
                        fg: fg_color.unwrap_or_else(|| "#ffffff".to_string()),
                        bg: bg_color.unwrap_or_else(|| "#145ad8".to_string()),
                        blink: false,
                    }],
                    action: None,
                    options: opts,
                });
            }

            continue;
        }

        idx += 1;
    }

    // Pass 3: Sort primitives & templates by z_index, associate static text labels with buttons
    let mut ordered_pages: Vec<PageDef> = pages_by_num.into_values().collect();
    for page in &mut ordered_pages {
        page.primitives.sort_by_key(|p| p.z_index);
        page.templates.sort_by_key(|t| t.z_index);
        let text_prims: Vec<(f64, f64, String)> = page
            .primitives
            .iter()
            .filter(|p| p.prim_type == "text" && !p.text.trim().is_empty())
            .map(|p| (p.x, p.y, p.text.trim().to_string()))
            .collect();

        for tpl in &mut page.templates {
            if tpl.tpl_type == "control_button" && tpl.name.is_empty() {
                let min_x = (tpl.x - 4) as f64;
                let max_x = (tpl.x + tpl.w + 4) as f64;
                let min_y = (tpl.y - 4) as f64;
                let max_y = (tpl.y + tpl.h + 4) as f64;
                let overlapping: Vec<&str> = text_prims
                    .iter()
                    .filter(|(tx, ty, _)| *tx >= min_x && *tx <= max_x && *ty >= min_y && *ty <= max_y)
                    .map(|(_, _, txt)| txt.as_str())
                    .collect();
                if !overlapping.is_empty() {
                    tpl.name = overlapping.join(" ").replace('\n', " ");
                } else if let Some(ref act) = tpl.action {
                    if act.action_type == "GOTO_PAGE" {
                        if let Some(ref tp) = act.target_page {
                            tpl.name = tp.replace("page_", "Page ");
                        } else {
                            tpl.name = format!("Button {}", tpl.z_index);
                        }
                    } else {
                        tpl.name = format!("Button {}", tpl.z_index);
                    }
                } else {
                    tpl.name = format!("Button {}", tpl.z_index);
                }
            }
        }
    }

    let default_page_id = match startup_page_num {
        Some(n) if ordered_pages.iter().any(|p| p.number == n) => format!("page_{}", n),
        _ => ordered_pages
            .first()
            .map(|p| p.id.clone())
            .unwrap_or_else(|| "page_0".to_string()),
    };

    let normalize_page_reg = |raw: &str| -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let norm = normalize_panelmate_expression(trimmed, &default_plc);
        let tags = extract_tags(&norm);
        tags.into_iter().next().or_else(|| {
            let cleaned = norm.trim().to_uppercase();
            if cleaned.is_empty() {
                None
            } else {
                Some(cleaned)
            }
        })
    };
    let page_change_to_plc = normalize_page_reg(&raw_page_change_to_plc);
    let page_change_from_plc = normalize_page_reg(&raw_page_change_from_plc);

    ProjectSchema {
        schema_version: "1.0".to_string(),
        metadata: ProjectMetadata {
            name: config_name,
            source: "PanelMate Power Pro".to_string(),
            converted_at: utc_iso_now(),
            default_page_id,
            page_change_to_plc,
            page_change_from_plc,
        },
        messages,
        message_styles,
        message_addresses,
        alarms: Vec::new(),
        pages: ordered_pages,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYNTHETIC_REPORT: &str = "\
                                                                                  Configuration Information
   Configuration Name: DEMO_LINE.PPS
   Startup Page: 0
   Page Change Register to PLC: [n452:0]
   Page Change Register from PLC: [AUX,N453:0]

   PLC Name and Port Table
             Device: Allen-Bradley Data Highway Plus Local Id: 15
   PLC Name:      Name          Model      Remote Id  Port
             MAIN           PLC5/60        2      I/O     N/A
             AUX            SLC5/04        21     I/O     N/A

   Default PLC Name: MAIN

   Directory of Selected Configuration Pages
       0 None                Main Overview                          No       No        None
       1 None                Axis Setup                             No       No        None

   Message Library
      10 Screen  Normal        7       4 ALARM ACTIVE
      20 Screen  Normal        0       2 SYSTEM READY

                                          0 - Main Overview
   Template Data
   Variable-Sized Control Button Template(s)
   Visual Order: 1          X Origin: 10     Y Origin: 410    X Size: 120    Y Size: 48
   Lens Color: 18
   Control Type: Page Change                  Expression: 1
   Visual Order: 2          X Origin: 140    Y Origin: 410    X Size: 120    Y Size: 48
   Lens Color: 2
   Control Type: Normally Open, Momentary     Reference: [MAIN,B3:0/1]
   Variable-Sized Readout Template(s)
   Visual Order: 3          X Origin: 20     Y Origin: 60     X Size: 140    Y Size: 44
   Foreground Color: 7      Background Color: 0
   Decimal Places: 2
   Device Name: LINE¬¬SPEED
   Value Expression: [N7:24]/100
   Control Definitions
   Target Word Address: [AUX,F8:10]
       1 BUMP¬¬UP        7      18 [AUX,B10/6]
   Static Graphic Data
   Rectangle Element(s)
       0    0    0  640  464    1    1  112
   Text Element(s)
       5   18  424  No  No  Normal  0  255  AXIS SETUP
";

    #[test]
    fn extracts_comm_hints_from_plc_table() {
        let hints = extract_report_comm_hints(SYNTHETIC_REPORT);
        assert_eq!(hints.default_plc, "MAIN");
        assert_eq!(hints.device, "Allen-Bradley Data Highway Plus");
        assert_eq!(hints.local_id, "15");
        assert_eq!(hints.plcs.len(), 2);
        assert_eq!(hints.plcs[0].name, "MAIN");
        assert_eq!(hints.plcs[0].plc_type, "plc5");
        assert_eq!(hints.plcs[0].dhplus_node, "2");
        assert_eq!(hints.plcs[1].name, "AUX");
        assert_eq!(hints.plcs[1].plc_type, "slc500");
        assert_eq!(hints.plcs[1].dhplus_node, "21");
    }

    #[test]
    fn parses_synthetic_report_accurately() {
        assert!(is_panelmate_print_report(SYNTHETIC_REPORT));
        let proj = parse_panelmate_print_report(SYNTHETIC_REPORT);
        assert_eq!(proj.metadata.name, "DEMO_LINE.PPS");
        assert_eq!(proj.metadata.default_page_id, "page_0");
        assert_eq!(proj.metadata.page_change_to_plc.as_deref(), Some("N452:0"));
        assert_eq!(proj.metadata.page_change_from_plc.as_deref(), Some("AUX.N453:0"));
        assert_eq!(proj.messages.get("10").map(String::as_str), Some("ALARM ACTIVE"));
        assert_eq!(proj.pages.len(), 1);
        let p0 = &proj.pages[0];
        assert_eq!(p0.background_color, "#081b4d");
        assert_eq!(p0.templates.len(), 3);
        assert_eq!(p0.templates[0].name, "AXIS SETUP");
        assert_eq!(
            p0.templates[0].action.as_ref().and_then(|a| a.target_page.as_deref()),
            Some("page_1")
        );
        assert_eq!(
            p0.templates[1].action.as_ref().and_then(|a| a.address.as_deref()),
            Some("B3:0/1")
        );
        let ro = &p0.templates[2];
        assert_eq!(ro.name, "LINE\nSPEED");
        assert_eq!(ro.value_expression.as_deref(), Some("N7:24 / 100"));
        assert_eq!(ro.options.get("write_address").and_then(|v| v.as_str()), Some("AUX.F8:10"));
    }

    #[test]
    fn extracts_leading_plc_addresses_from_message_library() {
        assert_eq!(
            split_leading_plc_address("B353/223 Station 1 Disable Relay Not Reset A1SCR1"),
            Some((
                "B353/223".to_string(),
                "Station 1 Disable Relay Not Reset A1SCR1".to_string()
            ))
        );
        assert_eq!(
            split_leading_plc_address("b3:0/7 - Emergency Stop Active"),
            Some(("B3:0/7".to_string(), "Emergency Stop Active".to_string()))
        );
        assert_eq!(
            split_leading_plc_address("I:012/4: Safety Gate Open"),
            Some(("I:012/4".to_string(), "Safety Gate Open".to_string()))
        );
        assert_eq!(
            split_leading_plc_address("BOT.T4:0.DN Timeout Fault"),
            Some(("BOT.T4:0.DN".to_string(), "Timeout Fault".to_string()))
        );
        // Should not false-positive on normal English words or bare addresses
        assert_eq!(split_leading_plc_address("Modes Alarm Master Emergency Stop"), None);
        assert_eq!(split_leading_plc_address("NO/1 Valve Fault"), None);
        assert_eq!(split_leading_plc_address("IN: Auto Mode"), None);
        assert_eq!(split_leading_plc_address("ON/OFF Switch"), None);
        assert_eq!(split_leading_plc_address("B3:0/7"), None);

        let report = "\
                                                                                  Configuration Information
   Configuration Name: ALARM_ADDR.PPS
   Message Library
      10 Screen  Normal        7       4 B353/223 Station 1 Disable Relay
      11 Screen  Normal        7       4 Modes Alarm Master E-Stop
   Template Data
";
        let proj = parse_panelmate_print_report(report);
        assert_eq!(
            proj.messages.get("10").map(String::as_str),
            Some("Station 1 Disable Relay")
        );
        assert_eq!(
            proj.message_addresses.get("10").map(String::as_str),
            Some("B353/223")
        );
        assert_eq!(
            proj.messages.get("11").map(String::as_str),
            Some("Modes Alarm Master E-Stop")
        );
        assert_eq!(proj.message_addresses.get("11"), None);
    }
}
