//! PanelMate Power Pro configuration converter (CP1252 decoding + report/JSON auto-detect).

pub mod report_parser;
pub mod schema;

use crate::json::JsonValue;
use report_parser::{extract_report_comm_hints, is_panelmate_print_report, parse_panelmate_print_report, CommHints};
use schema::ProjectSchema;

/// Windows-1252 lookup table for byte values `0x80..=0x9F`.
const CP1252_80_9F: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

/// Decode raw report bytes as UTF-8, falling back cleanly to Windows-1252 (`cp1252`)
/// for legacy Windows XP PanelMate Power Pro printouts (preserving `¬¬` / `0xAC`).
pub fn decode_report_bytes(bytes: &[u8]) -> String {
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.trim_start_matches('\u{FEFF}').to_string();
    }
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if (0x80..=0x9F).contains(&b) {
            out.push(CP1252_80_9F[(b - 0x80) as usize]);
        } else {
            out.push(b as char);
        }
    }
    out
}

pub struct ConversionResult {
    pub project: ProjectSchema,
    pub comm_hints: Option<CommHints>,
    pub detected_format: String,
}

/// Auto-detect and convert either a PanelMate Power Pro `.txt` Configuration Report
/// or an already-normalized `project.json` document.
pub fn convert_input_bytes(bytes: &[u8]) -> Result<ConversionResult, String> {
    let text = decode_report_bytes(bytes);
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') {
        let json = JsonValue::parse(trimmed)
            .map_err(|e| format!("Invalid project.json input: {}", e))?;
        let project = ProjectSchema::from_json(&json)?;
        return Ok(ConversionResult {
            project,
            comm_hints: None,
            detected_format: "project_json".to_string(),
        });
    }
    if is_panelmate_print_report(&text) {
        let comm_hints = extract_report_comm_hints(&text);
        let project = parse_panelmate_print_report(&text);
        return Ok(ConversionResult {
            project,
            comm_hints: Some(comm_hints),
            detected_format: "panelmate_print_report".to_string(),
        });
    }
    Err("Unrecognized input format. Please upload a PanelMate Power Pro Configuration Report (.txt) or a converted project.json file.".to_string())
}
