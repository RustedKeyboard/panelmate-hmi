//! Transport-agnostic normalized schema for PanelMate HMI `project.json` files.
//!
//! Strictly 100% JSON-compatible with `runtime/static/js/renderer.js` and `converter/schema.py`.

use std::collections::BTreeMap;

use crate::engine::evaluator::extract_tags;
use crate::json::JsonValue;

/// Reject driver-specific OPC topic prefixes (`[Topic]`), `ns=2;`, CIP paths (`/bp/`),
/// `opc.tcp://`, or raw IPv4 addresses so `project.json` remains 100% transport-agnostic.
pub fn validate_transport_agnostic_address(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let lower = trimmed.to_lowercase();
    if trimmed.contains('[') && trimmed.contains(']') {
        return Err(format!(
            "PLC address '{}' contains bracketed OPC/topic prefix; project.json must remain transport-agnostic.",
            trimmed
        ));
    }
    if lower.contains("/bp/") || lower.contains("opc.tcp://") || lower.contains("ns=") {
        return Err(format!(
            "PLC address '{}' contains transport-specific routing; project.json must remain transport-agnostic.",
            trimmed
        ));
    }
    // Check for raw IPv4 address (d.d.d.d), including embedded inside paths or expressions.
    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.len() >= 4 {
        for w in parts.windows(4) {
            let d0 = w[0]
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit())
                .count();
            let mid_ok = w[1..=2]
                .iter()
                .all(|seg| !seg.is_empty() && seg.len() <= 3 && seg.chars().all(|c| c.is_ascii_digit()));
            let d3 = w[3].chars().take_while(|c| c.is_ascii_digit()).count();
            if (1..=3).contains(&d0) && mid_ok && (1..=3).contains(&d3) {
                return Err(format!(
                    "PLC address '{}' contains an IP address; project.json must remain transport-agnostic.",
                    trimmed
                ));
            }
        }
    }
    Ok(trimmed.to_string())
}

#[derive(Debug, Clone)]
pub struct ProjectMetadata {
    pub name: String,
    pub source: String,
    pub converted_at: String,
    pub default_page_id: String,
    pub page_change_to_plc: Option<String>,
    pub page_change_from_plc: Option<String>,
}

impl Default for ProjectMetadata {
    fn default() -> Self {
        Self {
            name: "PanelMate HMI Project".to_string(),
            source: "PanelMate Power Pro".to_string(),
            converted_at: String::new(),
            default_page_id: "page_0".to_string(),
            page_change_to_plc: None,
            page_change_from_plc: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BackgroundPrimitive {
    pub prim_type: String, // "rect" | "line" | "text"
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    pub fill: String,
    pub stroke: String,
    pub stroke_width: f64,
    pub stroke_dasharray: Option<String>,
    pub text: String,
    pub color: String,
    pub bg_color: Option<String>,
    pub font_size: i32,
    pub bold: bool,
    pub z_index: i32,
}

impl Default for BackgroundPrimitive {
    fn default() -> Self {
        Self {
            prim_type: "rect".to_string(),
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            x1: 0.0,
            y1: 0.0,
            x2: 0.0,
            y2: 0.0,
            fill: "none".to_string(),
            stroke: "#475569".to_string(),
            stroke_width: 1.0,
            stroke_dasharray: None,
            text: String::new(),
            color: "#e2e8f0".to_string(),
            bg_color: None,
            font_size: 14,
            bold: false,
            z_index: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StateCondition {
    pub expression: String,
    pub label: String,
    pub message_id: Option<String>,
    pub fg: String,
    pub bg: String,
    pub blink: bool,
}

impl Default for StateCondition {
    fn default() -> Self {
        Self {
            expression: "true".to_string(),
            label: String::new(),
            message_id: None,
            fg: "#f8fafc".to_string(),
            bg: "#334155".to_string(),
            blink: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WriteAction {
    pub action_type: String, // "SET" | "RESET" | "MOMENTARY" | "TOGGLE" | "GOTO_PAGE"
    pub address: Option<String>,
    pub value: Option<JsonValue>,
    pub press_value: JsonValue,
    pub release_value: JsonValue,
    pub target_page: Option<String>,
    pub confirm: bool,
}

impl Default for WriteAction {
    fn default() -> Self {
        Self {
            action_type: "MOMENTARY".to_string(),
            address: None,
            value: None,
            press_value: JsonValue::Int(1),
            release_value: JsonValue::Int(0),
            target_page: None,
            confirm: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TemplateDef {
    pub id: String,
    pub tpl_type: String, // "indicator" | "readout" | "bargraph" | "control_button" | "alarm_banner"
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub z_index: i32,
    pub tags: Vec<String>,
    pub value_expression: Option<String>,
    pub states: Vec<StateCondition>,
    pub action: Option<WriteAction>,
    pub options: BTreeMap<String, JsonValue>,
}

#[derive(Debug, Clone)]
pub struct PageDef {
    pub id: String,
    pub number: i32,
    pub title: String,
    pub layout_mode: String, // "grid" | "pixel"
    pub canvas_width: i32,
    pub canvas_height: i32,
    pub grid_cols: i32,
    pub grid_rows: i32,
    pub background_color: String,
    pub primitives: Vec<BackgroundPrimitive>,
    pub templates: Vec<TemplateDef>,
}

impl Default for PageDef {
    fn default() -> Self {
        Self {
            id: "page_0".to_string(),
            number: 0,
            title: "Main".to_string(),
            layout_mode: "grid".to_string(),
            canvas_width: 640,
            canvas_height: 464,
            grid_cols: 12,
            grid_rows: 8,
            background_color: "#111827".to_string(),
            primitives: Vec::new(),
            templates: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AlarmDef {
    pub id: String,
    pub code: i32,
    pub priority: String, // "critical" | "high" | "medium" | "low"
    pub expression: String,
    pub message_id: Option<String>,
    pub text: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ProjectSchema {
    pub schema_version: String,
    pub metadata: ProjectMetadata,
    pub messages: BTreeMap<String, String>,
    pub message_styles: BTreeMap<String, BTreeMap<String, String>>,
    pub message_addresses: BTreeMap<String, String>,
    pub alarms: Vec<AlarmDef>,
    pub pages: Vec<PageDef>,
}

impl Default for ProjectSchema {
    fn default() -> Self {
        Self {
            schema_version: "1.0".to_string(),
            metadata: ProjectMetadata::default(),
            messages: BTreeMap::new(),
            message_styles: BTreeMap::new(),
            message_addresses: BTreeMap::new(),
            alarms: Vec::new(),
            pages: Vec::new(),
        }
    }
}

impl ProjectSchema {
    pub fn get_page(&self, page_id: &str) -> Option<&PageDef> {
        self.pages.iter().find(|p| p.id == page_id)
    }

    pub fn resolve_message(&self, message_id: Option<&str>, fallback: &str) -> String {
        if let Some(mid) = message_id {
            if let Some(msg) = self.messages.get(mid) {
                return msg.clone();
            }
        }
        fallback.to_string()
    }

    pub fn total_templates(&self) -> usize {
        self.pages.iter().map(|p| p.templates.len()).sum()
    }

    pub fn unique_tags(&self) -> Vec<String> {
        let mut set = std::collections::BTreeSet::new();
        for a in &self.alarms {
            for t in &a.tags {
                set.insert(t.to_uppercase());
            }
        }
        for p in &self.pages {
            for tpl in &p.templates {
                for t in &tpl.tags {
                    set.insert(t.to_uppercase());
                }
            }
        }
        set.into_iter().collect()
    }

    /// Validate all PLC addresses and synchronize extracted `tags` lists across alarms
    /// and page templates while preserving `tpl.tags` order (`tags[0]` = primary, `tags[1]` = secondary).
    pub fn sync_extracted_tags(&mut self) -> Result<(), String> {
        fn push_unique_upper(out: &mut Vec<String>, raw: &str) -> Result<(), String> {
            let valid = validate_transport_agnostic_address(raw)?;
            let up = valid.to_uppercase();
            if !up.is_empty() && !out.iter().any(|existing| existing == &up) {
                out.push(up);
            }
            Ok(())
        }

        if let Some(ref reg) = self.metadata.page_change_to_plc {
            let valid = validate_transport_agnostic_address(reg)?;
            self.metadata.page_change_to_plc = if valid.is_empty() {
                None
            } else {
                Some(valid.to_uppercase())
            };
        }
        if let Some(ref reg) = self.metadata.page_change_from_plc {
            let valid = validate_transport_agnostic_address(reg)?;
            self.metadata.page_change_from_plc = if valid.is_empty() {
                None
            } else {
                Some(valid.to_uppercase())
            };
        }

        let mut cleaned_msg_addrs = BTreeMap::new();
        for (mid, raw) in &self.message_addresses {
            let valid = validate_transport_agnostic_address(raw)?;
            if !valid.is_empty() {
                cleaned_msg_addrs.insert(mid.clone(), valid.to_uppercase());
            }
        }
        self.message_addresses = cleaned_msg_addrs;

        for alarm in &mut self.alarms {
            let _ = validate_transport_agnostic_address(&alarm.expression)?;
            let mut tags = Vec::new();
            for t in &alarm.tags {
                push_unique_upper(&mut tags, t)?;
            }
            for t in extract_tags(&alarm.expression) {
                push_unique_upper(&mut tags, &t)?;
            }
            alarm.tags = tags;
        }

        for page in &mut self.pages {
            for tpl in &mut page.templates {
                let mut tags = Vec::new();
                for t in &tpl.tags {
                    push_unique_upper(&mut tags, t)?;
                }
                if let Some(ref expr) = tpl.value_expression {
                    let _ = validate_transport_agnostic_address(expr)?;
                    for t in extract_tags(expr) {
                        push_unique_upper(&mut tags, &t)?;
                    }
                }
                if let Some(sec_expr) = tpl
                    .options
                    .get("secondary_value_expression")
                    .and_then(|v| v.as_str())
                {
                    let _ = validate_transport_agnostic_address(sec_expr)?;
                    for t in extract_tags(sec_expr) {
                        push_unique_upper(&mut tags, &t)?;
                    }
                }
                for st in &tpl.states {
                    let _ = validate_transport_agnostic_address(&st.expression)?;
                    for t in extract_tags(&st.expression) {
                        push_unique_upper(&mut tags, &t)?;
                    }
                }
                if let Some(controls) = tpl.options.get("controls").and_then(|v| v.as_array()) {
                    for item in controls {
                        if let Some(addr) = item.get_str("address") {
                            let valid = validate_transport_agnostic_address(addr)?;
                            if !valid.is_empty() {
                                for t in extract_tags(&valid) {
                                    push_unique_upper(&mut tags, &t)?;
                                }
                            }
                        }
                    }
                }
                if let Some(wa) = tpl.options.get("write_address").and_then(|v| v.as_str()) {
                    let _ = validate_transport_agnostic_address(wa)?;
                }
                if let Some(ref act) = tpl.action {
                    if let Some(ref addr) = act.address {
                        let valid = validate_transport_agnostic_address(addr)?;
                        if !valid.is_empty() && act.action_type.eq_ignore_ascii_case("TOGGLE") {
                            push_unique_upper(&mut tags, &valid)?;
                        }
                    }
                }
                tpl.tags = tags;
            }
        }
        Ok(())
    }

    pub fn to_json(&self) -> JsonValue {
        let meta = JsonValue::from_pairs([
            ("name", JsonValue::from(self.metadata.name.as_str())),
            ("source", JsonValue::from(self.metadata.source.as_str())),
            ("converted_at", JsonValue::from(self.metadata.converted_at.as_str())),
            ("default_page_id", JsonValue::from(self.metadata.default_page_id.as_str())),
            (
                "page_change_to_plc",
                JsonValue::from(self.metadata.page_change_to_plc.clone()),
            ),
            (
                "page_change_from_plc",
                JsonValue::from(self.metadata.page_change_from_plc.clone()),
            ),
        ]);

        let mut msgs_obj = BTreeMap::new();
        for (k, v) in &self.messages {
            msgs_obj.insert(k.clone(), JsonValue::from(v.as_str()));
        }

        let mut styles_obj = BTreeMap::new();
        for (k, style_map) in &self.message_styles {
            let mut inner = BTreeMap::new();
            for (sk, sv) in style_map {
                inner.insert(sk.clone(), JsonValue::from(sv.as_str()));
            }
            styles_obj.insert(k.clone(), JsonValue::Object(inner));
        }

        let mut addrs_obj = BTreeMap::new();
        for (k, v) in &self.message_addresses {
            addrs_obj.insert(k.clone(), JsonValue::from(v.as_str()));
        }

        let alarms_arr: Vec<JsonValue> = self
            .alarms
            .iter()
            .map(|a| {
                JsonValue::from_pairs([
                    ("id", JsonValue::from(a.id.as_str())),
                    ("code", JsonValue::from(a.code)),
                    ("priority", JsonValue::from(a.priority.as_str())),
                    ("expression", JsonValue::from(a.expression.as_str())),
                    ("message_id", JsonValue::from(a.message_id.clone())),
                    ("text", JsonValue::from(a.text.as_str())),
                    ("tags", JsonValue::from(a.tags.clone())),
                ])
            })
            .collect();

        let pages_arr: Vec<JsonValue> = self.pages.iter().map(page_to_json).collect();

        JsonValue::from_pairs([
            ("schema_version", JsonValue::from(self.schema_version.as_str())),
            ("metadata", meta),
            ("messages", JsonValue::Object(msgs_obj)),
            ("message_styles", JsonValue::Object(styles_obj)),
            ("message_addresses", JsonValue::Object(addrs_obj)),
            ("alarms", JsonValue::Array(alarms_arr)),
            ("pages", JsonValue::Array(pages_arr)),
        ])
    }

    pub fn from_json(v: &JsonValue) -> Result<Self, String> {
        let mut proj = Self::default();
        if let Some(sv) = v.get_str("schema_version") {
            proj.schema_version = sv.to_string();
        }
        if let Some(meta) = v.get("metadata") {
            if let Some(s) = meta.get_str("name") {
                proj.metadata.name = s.to_string();
            }
            if let Some(s) = meta.get_str("source") {
                proj.metadata.source = s.to_string();
            }
            if let Some(s) = meta.get_str("converted_at") {
                proj.metadata.converted_at = s.to_string();
            }
            if let Some(s) = meta.get_str("default_page_id") {
                proj.metadata.default_page_id = s.to_string();
            }
            if let Some(s) = meta.get_str("page_change_to_plc") {
                let valid = validate_transport_agnostic_address(s)?;
                if !valid.is_empty() {
                    proj.metadata.page_change_to_plc = Some(valid);
                }
            }
            if let Some(s) = meta.get_str("page_change_from_plc") {
                let valid = validate_transport_agnostic_address(s)?;
                if !valid.is_empty() {
                    proj.metadata.page_change_from_plc = Some(valid);
                }
            }
        }
        if let Some(msgs) = v.get("messages").and_then(|x| x.as_object()) {
            for (k, mv) in msgs {
                if let Some(s) = mv.as_str() {
                    proj.messages.insert(k.clone(), s.to_string());
                }
            }
        }
        if let Some(styles) = v.get("message_styles").and_then(|x| x.as_object()) {
            for (k, sv) in styles {
                if let Some(inner) = sv.as_object() {
                    let mut m = BTreeMap::new();
                    for (ik, iv) in inner {
                        if let Some(s) = iv.as_str() {
                            m.insert(ik.clone(), s.to_string());
                        }
                    }
                    proj.message_styles.insert(k.clone(), m);
                }
            }
        }
        if let Some(addrs) = v.get("message_addresses").and_then(|x| x.as_object()) {
            for (k, av) in addrs {
                if let Some(s) = av.as_str() {
                    let valid = validate_transport_agnostic_address(s)?;
                    if !valid.is_empty() {
                        proj.message_addresses.insert(k.clone(), valid.to_uppercase());
                    }
                }
            }
        }
        if let Some(alarms) = v.get("alarms").and_then(|x| x.as_array()) {
            for av in alarms {
                let mut tags = Vec::new();
                if let Some(tarr) = av.get("tags").and_then(|x| x.as_array()) {
                    for tv in tarr {
                        if let Some(ts) = tv.as_str() {
                            let valid = validate_transport_agnostic_address(ts)?;
                            if !valid.is_empty() {
                                tags.push(valid);
                            }
                        }
                    }
                }
                proj.alarms.push(AlarmDef {
                    id: av.get_str("id").unwrap_or("alarm").to_string(),
                    code: av.get_i64("code").unwrap_or(0) as i32,
                    priority: av.get_str("priority").unwrap_or("high").to_string(),
                    expression: av.get_str("expression").unwrap_or("false").to_string(),
                    message_id: av.get_str("message_id").map(|s| s.to_string()),
                    text: av.get_str("text").unwrap_or("").to_string(),
                    tags,
                });
            }
        }
        if let Some(pages) = v.get("pages").and_then(|x| x.as_array()) {
            for pv in pages {
                proj.pages.push(page_from_json(pv)?);
            }
        }
        Ok(proj)
    }
}

fn page_to_json(p: &PageDef) -> JsonValue {
    let prims: Vec<JsonValue> = p
        .primitives
        .iter()
        .map(|pr| {
            JsonValue::from_pairs([
                ("type", JsonValue::from(pr.prim_type.as_str())),
                ("x", JsonValue::from(pr.x)),
                ("y", JsonValue::from(pr.y)),
                ("w", JsonValue::from(pr.w)),
                ("h", JsonValue::from(pr.h)),
                ("x1", JsonValue::from(pr.x1)),
                ("y1", JsonValue::from(pr.y1)),
                ("x2", JsonValue::from(pr.x2)),
                ("y2", JsonValue::from(pr.y2)),
                ("fill", JsonValue::from(pr.fill.as_str())),
                ("stroke", JsonValue::from(pr.stroke.as_str())),
                ("stroke_width", JsonValue::from(pr.stroke_width)),
                ("stroke_dasharray", JsonValue::from(pr.stroke_dasharray.clone())),
                ("text", JsonValue::from(pr.text.as_str())),
                ("color", JsonValue::from(pr.color.as_str())),
                ("bg_color", JsonValue::from(pr.bg_color.clone())),
                ("font_size", JsonValue::from(pr.font_size)),
                ("bold", JsonValue::from(pr.bold)),
                ("z_index", JsonValue::from(pr.z_index)),
            ])
        })
        .collect();

    let tpls: Vec<JsonValue> = p.templates.iter().map(template_to_json).collect();

    JsonValue::from_pairs([
        ("id", JsonValue::from(p.id.as_str())),
        ("number", JsonValue::from(p.number)),
        ("title", JsonValue::from(p.title.as_str())),
        ("layout_mode", JsonValue::from(p.layout_mode.as_str())),
        ("canvas_width", JsonValue::from(p.canvas_width)),
        ("canvas_height", JsonValue::from(p.canvas_height)),
        ("grid_cols", JsonValue::from(p.grid_cols)),
        ("grid_rows", JsonValue::from(p.grid_rows)),
        ("background_color", JsonValue::from(p.background_color.as_str())),
        ("primitives", JsonValue::Array(prims)),
        ("templates", JsonValue::Array(tpls)),
    ])
}

fn template_to_json(t: &TemplateDef) -> JsonValue {
    let states: Vec<JsonValue> = t
        .states
        .iter()
        .map(|s| {
            JsonValue::from_pairs([
                ("expression", JsonValue::from(s.expression.as_str())),
                ("label", JsonValue::from(s.label.as_str())),
                ("message_id", JsonValue::from(s.message_id.clone())),
                ("fg", JsonValue::from(s.fg.as_str())),
                ("bg", JsonValue::from(s.bg.as_str())),
                ("blink", JsonValue::from(s.blink)),
            ])
        })
        .collect();

    let action_val = match &t.action {
        Some(a) => JsonValue::from_pairs([
            ("type", JsonValue::from(a.action_type.as_str())),
            ("address", JsonValue::from(a.address.clone())),
            ("value", a.value.clone().unwrap_or(JsonValue::Null)),
            ("press_value", a.press_value.clone()),
            ("release_value", a.release_value.clone()),
            ("target_page", JsonValue::from(a.target_page.clone())),
            ("confirm", JsonValue::from(a.confirm)),
        ]),
        None => JsonValue::Null,
    };

    JsonValue::from_pairs([
        ("id", JsonValue::from(t.id.as_str())),
        ("type", JsonValue::from(t.tpl_type.as_str())),
        ("name", JsonValue::from(t.name.as_str())),
        ("x", JsonValue::from(t.x)),
        ("y", JsonValue::from(t.y)),
        ("w", JsonValue::from(t.w)),
        ("h", JsonValue::from(t.h)),
        ("z_index", JsonValue::from(t.z_index)),
        ("tags", JsonValue::from(t.tags.clone())),
        ("value_expression", JsonValue::from(t.value_expression.clone())),
        ("states", JsonValue::Array(states)),
        ("action", action_val),
        ("options", JsonValue::Object(t.options.clone())),
    ])
}

fn page_from_json(v: &JsonValue) -> Result<PageDef, String> {
    let mut page = PageDef::default();
    if let Some(s) = v.get_str("id") {
        page.id = s.to_string();
    }
    if let Some(n) = v.get_i64("number") {
        page.number = n as i32;
    }
    if let Some(s) = v.get_str("title") {
        page.title = s.to_string();
    }
    if let Some(s) = v.get_str("layout_mode") {
        page.layout_mode = s.to_string();
    }
    if let Some(n) = v.get_i64("canvas_width") {
        page.canvas_width = n as i32;
    }
    if let Some(n) = v.get_i64("canvas_height") {
        page.canvas_height = n as i32;
    }
    if let Some(n) = v.get_i64("grid_cols") {
        page.grid_cols = n as i32;
    }
    if let Some(n) = v.get_i64("grid_rows") {
        page.grid_rows = n as i32;
    }
    if let Some(s) = v.get_str("background_color") {
        page.background_color = s.to_string();
    }
    if let Some(prims) = v.get("primitives").and_then(|x| x.as_array()) {
        for pv in prims {
            page.primitives.push(BackgroundPrimitive {
                prim_type: pv.get_str("type").unwrap_or("rect").to_string(),
                x: pv.get_f64("x").unwrap_or(0.0),
                y: pv.get_f64("y").unwrap_or(0.0),
                w: pv.get_f64("w").unwrap_or(0.0),
                h: pv.get_f64("h").unwrap_or(0.0),
                x1: pv.get_f64("x1").unwrap_or(0.0),
                y1: pv.get_f64("y1").unwrap_or(0.0),
                x2: pv.get_f64("x2").unwrap_or(0.0),
                y2: pv.get_f64("y2").unwrap_or(0.0),
                fill: pv.get_str("fill").unwrap_or("none").to_string(),
                stroke: pv.get_str("stroke").unwrap_or("#475569").to_string(),
                stroke_width: pv.get_f64("stroke_width").unwrap_or(1.0),
                stroke_dasharray: pv.get_str("stroke_dasharray").map(|s| s.to_string()),
                text: pv.get_str("text").unwrap_or("").to_string(),
                color: pv.get_str("color").unwrap_or("#e2e8f0").to_string(),
                bg_color: pv.get_str("bg_color").map(|s| s.to_string()),
                font_size: pv.get_i64("font_size").unwrap_or(14) as i32,
                bold: pv.get_bool("bold").unwrap_or(false),
                z_index: pv.get_i64("z_index").unwrap_or(0) as i32,
            });
        }
    }
    if let Some(tpls) = v.get("templates").and_then(|x| x.as_array()) {
        for tv in tpls {
            let mut tags = Vec::new();
            if let Some(tarr) = tv.get("tags").and_then(|x| x.as_array()) {
                for item in tarr {
                    if let Some(ts) = item.as_str() {
                        let valid = validate_transport_agnostic_address(ts)?;
                        if !valid.is_empty() {
                            tags.push(valid);
                        }
                    }
                }
            }
            let mut states = Vec::new();
            if let Some(sarr) = tv.get("states").and_then(|x| x.as_array()) {
                for sv in sarr {
                    states.push(StateCondition {
                        expression: sv.get_str("expression").unwrap_or("true").to_string(),
                        label: sv.get_str("label").unwrap_or("").to_string(),
                        message_id: sv.get_str("message_id").map(|s| s.to_string()),
                        fg: sv.get_str("fg").unwrap_or("#f8fafc").to_string(),
                        bg: sv.get_str("bg").unwrap_or("#334155").to_string(),
                        blink: sv.get_bool("blink").unwrap_or(false),
                    });
                }
            }
            let action = match tv.get("action") {
                Some(av) if av.as_object().is_some() => {
                    let addr = match av.get_str("address") {
                        Some(raw) => {
                            let valid = validate_transport_agnostic_address(raw)?;
                            if valid.is_empty() { None } else { Some(valid) }
                        }
                        None => None,
                    };
                    let val = match av.get("value") {
                        Some(JsonValue::Null) | None => None,
                        Some(other) => Some(other.clone()),
                    };
                    Some(WriteAction {
                        action_type: av.get_str("type").unwrap_or("MOMENTARY").to_string(),
                        address: addr,
                        value: val,
                        press_value: av.get("press_value").cloned().unwrap_or(JsonValue::Int(1)),
                        release_value: av.get("release_value").cloned().unwrap_or(JsonValue::Int(0)),
                        target_page: av.get_str("target_page").map(|s| s.to_string()),
                        confirm: av.get_bool("confirm").unwrap_or(false),
                    })
                }
                _ => None,
            };
            let options = tv
                .get("options")
                .and_then(|x| x.as_object())
                .cloned()
                .unwrap_or_default();

            page.templates.push(TemplateDef {
                id: tv.get_str("id").unwrap_or("tpl").to_string(),
                tpl_type: tv.get_str("type").unwrap_or("indicator").to_string(),
                name: tv.get_str("name").unwrap_or("").to_string(),
                x: tv.get_i64("x").unwrap_or(0).max(0) as i32,
                y: tv.get_i64("y").unwrap_or(0).max(0) as i32,
                w: tv.get_i64("w").unwrap_or(1).max(1) as i32,
                h: tv.get_i64("h").unwrap_or(1).max(1) as i32,
                z_index: tv.get_i64("z_index").unwrap_or(0) as i32,
                tags,
                value_expression: tv.get_str("value_expression").map(|s| s.to_string()),
                states,
                action,
                options,
            });
        }
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_extracted_tags_preserves_order_extracts_expressions_and_rejects_ips() {
        let mut opts = BTreeMap::new();
        opts.insert(
            "secondary_value_expression".to_string(),
            JsonValue::from("S.N83:2 / 10"),
        );
        opts.insert(
            "write_address".to_string(),
            JsonValue::from("BOT.F455:10"),
        );
        opts.insert(
            "controls".to_string(),
            JsonValue::Array(vec![JsonValue::from_pairs([
                ("slot", JsonValue::Int(1)),
                ("label", JsonValue::from("BUMP")),
                ("address", JsonValue::from("B.B80/6")),
            ])]),
        );

        let mut proj = ProjectSchema {
            schema_version: "1.0".to_string(),
            metadata: ProjectMetadata {
                page_change_to_plc: Some(" n452:0 ".to_string()),
                ..Default::default()
            },
            alarms: vec![AlarmDef {
                id: "alm_1".to_string(),
                code: 101,
                priority: "high".to_string(),
                expression: "bot.b450/7 == 1 && a.n7:10 > 5".to_string(),
                message_id: None,
                text: "Fault".to_string(),
                tags: vec![],
            }],
            pages: vec![PageDef {
                id: "page_0".to_string(),
                templates: vec![
                    TemplateDef {
                        id: "ro_1".to_string(),
                        tpl_type: "readout".to_string(),
                        name: "Dual".to_string(),
                        x: 0,
                        y: 0,
                        w: 100,
                        h: 50,
                        z_index: 1,
                        tags: vec!["T.F95:18".to_string()],
                        value_expression: Some("t.f95:18 + t.n93:30".to_string()),
                        states: vec![StateCondition {
                            expression: "b.b80/1 == 1".to_string(),
                            ..Default::default()
                        }],
                        action: None,
                        options: opts,
                    },
                    TemplateDef {
                        id: "btn_mom".to_string(),
                        tpl_type: "control_button".to_string(),
                        name: "Start".to_string(),
                        x: 10,
                        y: 10,
                        w: 60,
                        h: 30,
                        z_index: 2,
                        tags: vec![],
                        value_expression: None,
                        states: vec![],
                        action: Some(WriteAction {
                            action_type: "MOMENTARY".to_string(),
                            address: Some("BOT.B450/1".to_string()),
                            ..Default::default()
                        }),
                        options: BTreeMap::new(),
                    },
                    TemplateDef {
                        id: "btn_tog".to_string(),
                        tpl_type: "control_button".to_string(),
                        name: "Auto".to_string(),
                        x: 80,
                        y: 10,
                        w: 60,
                        h: 30,
                        z_index: 3,
                        tags: vec![],
                        value_expression: None,
                        states: vec![],
                        action: Some(WriteAction {
                            action_type: "TOGGLE".to_string(),
                            address: Some("BOT.B450/2".to_string()),
                            ..Default::default()
                        }),
                        options: BTreeMap::new(),
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        };

        proj.sync_extracted_tags().unwrap();
        assert_eq!(proj.metadata.page_change_to_plc.as_deref(), Some("N452:0"));
        assert_eq!(proj.alarms[0].tags, vec!["BOT.B450/7", "A.N7:10"]);
        assert_eq!(
            proj.pages[0].templates[0].tags,
            vec!["T.F95:18", "T.N93:30", "S.N83:2", "B.B80/1", "B.B80/6"]
        );
        // MOMENTARY write-only stays out of polled tags; TOGGLE is included
        assert!(proj.pages[0].templates[1].tags.is_empty());
        assert_eq!(proj.pages[0].templates[2].tags, vec!["BOT.B450/2"]);

        // Reject raw IP / OPC topic prefixes
        proj.alarms[0].expression = "[Line4]N7:0 == 1".to_string();
        assert!(proj.sync_extracted_tags().is_err());
    }

    #[test]
    fn message_addresses_round_trip_validate_and_stay_out_of_polled_tags() {
        let mut proj = ProjectSchema::default();
        proj.messages.insert("10".to_string(), "E-Stop Not Reset".to_string());
        proj.message_addresses.insert("10".to_string(), " b353/223 ".to_string());
        proj.message_addresses.insert("11".to_string(), "   ".to_string());

        proj.sync_extracted_tags().unwrap();
        assert_eq!(proj.message_addresses.get("10").map(String::as_str), Some("B353/223"));
        assert!(!proj.message_addresses.contains_key("11"));
        // Display-only alarm addresses must NOT bloat polled unique_tags()
        assert!(!proj.unique_tags().iter().any(|t| t == "B353/223"));

        let round_trip = ProjectSchema::from_json(&proj.to_json()).unwrap();
        assert_eq!(
            round_trip.message_addresses.get("10").map(String::as_str),
            Some("B353/223")
        );

        // Reject IP / OPC transport strings in message_addresses
        let mut bad = proj.clone();
        bad.message_addresses.insert("12".to_string(), "192.168.1.10/bp/3".to_string());
        assert!(bad.sync_extracted_tags().is_err());
    }
}
