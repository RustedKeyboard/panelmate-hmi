"""Parser for PanelMate Power Pro Configuration Report plain-text dumps.

Converts a plain-text PanelMate Configuration Report into the normalized,
transport-agnostic ``ProjectSchema`` (``project.json``).
"""

from __future__ import annotations

import re
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from runtime.engine.evaluator import extract_tags

from .schema import (
    AlarmDef,
    BackgroundPrimitive,
    PageDef,
    ProjectMetadata,
    ProjectSchema,
    StateCondition,
    TemplateDef,
    WriteAction,
)

# Legacy PanelMate 16-color palette mapped to industrial shop-floor hex colors
PANELMATE_COLORS: dict[str, str] = {
    "BLACK": "#0f172a",
    "WHITE": "#ffffff",
    "RED": "#b91c1c",
    "BRIGHT_RED": "#dc2626",
    "DARK_RED": "#7f1d1d",
    "GREEN": "#15803d",
    "DARK_GREEN": "#166534",
    "BRIGHT_GREEN": "#16a34a",
    "YELLOW": "#facc15",
    "AMBER": "#f59e0b",
    "ORANGE": "#ea580c",
    "DARK_ORANGE": "#b45309",
    "BLUE": "#1d4ed8",
    "DARK_BLUE": "#1e3a8a",
    "CYAN": "#0284c7",
    "LIGHT_CYAN": "#38bdf8",
    "TEAL": "#0f766e",
    "GRAY": "#475569",
    "DARK_GRAY": "#334155",
    "SLATE": "#1e293b",
    "LIGHT_GRAY": "#cbd5e1",
    "MINT": "#34d399",
    "LIGHT_MINT": "#a7f3d0",
    "LIGHT_RED": "#fecaca",
    "LIGHT_AMBER": "#fbbf24",
    "DARK_TEXT": "#111827",
}

# Strip transport/driver prefixes like [PLC1] or PLC1: before canonical AB tags
_TRANSPORT_PREFIX_RE = re.compile(
    r"(?:\[[^\]]+\]|\b[A-Z][A-Z0-9_]*:(?=[NBFSTCR]\d+:\d+|[IO]:\d+))",
    re.IGNORECASE,
)

_PAGE_HEADER_RE = re.compile(r"^PAGE\s+(\d+)\s*:\s*(.+)$", re.IGNORECASE)
_TEMPLATE_HEADER_RE = re.compile(
    r"^TEMPLATE\s+(?P<id>[A-Za-z0-9_\-]+)\s+TYPE\s+(?P<type>[A-Za-z0-9_\-]+)\s*$",
    re.IGNORECASE,
)
_MSG_LINE_RE = re.compile(r"^(?:MSG|MESSAGE)\s+(\d+)\s*:\s*(.+)$", re.IGNORECASE)
_POS_SIZE_RE = re.compile(
    r"POS\s+(\d+)\s*,\s*(\d+)\s+SIZE\s+(\d+)\s*,\s*(\d+)",
    re.IGNORECASE,
)
_GRID_RE = re.compile(r"^GRID\s*[:=]\s*(\d+)\s*[xX]\s*(\d+)\s*$", re.IGNORECASE)


class ReportParseError(ValueError):
    """Raised when a PanelMate Configuration Report cannot be parsed."""


def normalize_color(raw: str | None, default: str = "#334155") -> str:
    if not raw:
        return default
    cleaned = raw.strip()
    if cleaned.startswith("#"):
        return cleaned.lower()
    return PANELMATE_COLORS.get(cleaned.upper().replace("-", "_").replace(" ", "_"), default)


def strip_transport_prefixes(text: str) -> str:
    """Ensure expressions and tag references contain no driver/topic prefixes."""
    return _TRANSPORT_PREFIX_RE.sub("", text).strip()


def _parse_scalar(val: str) -> Any:
    s = val.strip().strip('"').strip("'").replace("\\n", "\n")
    low = s.lower()
    if low == "true" or low == "yes":
        return True
    if low == "false" or low == "no":
        return False
    try:
        return int(s)
    except ValueError:
        pass
    try:
        return float(s)
    except ValueError:
        return s


def _parse_pipe_kv(segment_str: str) -> dict[str, str]:
    """Parse pipe-delimited `KEY value | KEY2 "quoted value"` fields."""
    result: dict[str, str] = {}
    for part in segment_str.split("|"):
        chunk = part.strip()
        if not chunk:
            continue
        m = re.match(r"^([A-Za-z0-9_\-]+)\s*[:=]?\s*(.*)$", chunk)
        if not m:
            continue
        key = m.group(1).upper()
        val = m.group(2).strip()
        if len(val) >= 2 and ((val[0] == '"' and val[-1] == '"') or (val[0] == "'" and val[-1] == "'")):
            val = val[1:-1]
        result[key] = val.replace("\\n", "\n")
    return result


def _parse_options(raw: str) -> dict[str, Any]:
    opts: dict[str, Any] = {}
    for token in re.split(r"[,\|]", raw):
        item = token.strip()
        if not item or "=" not in item:
            continue
        k, v = item.split("=", 1)
        opts[k.strip().lower()] = _parse_scalar(v)
    return opts


def _parse_primitive(line: str) -> BackgroundPrimitive | None:
    parts = line.split(None, 1)
    if len(parts) < 2:
        return None
    ptype = parts[0].lower()
    kv = _parse_options(parts[1])

    if ptype == "rect":
        return BackgroundPrimitive(
            type="rect",
            x=float(kv.get("x", 0)),
            y=float(kv.get("y", 0)),
            w=float(kv.get("w", 1)),
            h=float(kv.get("h", 1)),
            fill=normalize_color(str(kv.get("fill", "none")), "none"),
            stroke=normalize_color(str(kv.get("stroke", "#334155")), "#334155"),
            stroke_width=float(kv.get("stroke_width", 1)),
            stroke_dasharray=str(kv["stroke_dasharray"]) if "stroke_dasharray" in kv else None,
        )
    if ptype == "line":
        return BackgroundPrimitive(
            type="line",
            x1=float(kv.get("x1", 0)),
            y1=float(kv.get("y1", 0)),
            x2=float(kv.get("x2", 0)),
            y2=float(kv.get("y2", 0)),
            stroke=normalize_color(str(kv.get("stroke", "#334155")), "#334155"),
            stroke_width=float(kv.get("stroke_width", 2)),
            stroke_dasharray=str(kv["stroke_dasharray"]) if "stroke_dasharray" in kv else None,
        )
    if ptype == "text":
        return BackgroundPrimitive(
            type="text",
            x=float(kv.get("x", 0)),
            y=float(kv.get("y", 0)),
            text=str(kv.get("text", "")),
            color=normalize_color(str(kv.get("color", "#e2e8f0")), "#e2e8f0"),
            font_size=int(kv.get("font_size", 14)),
            bold=bool(kv.get("bold", False)),
        )
    return None


def _parse_action(raw: str) -> WriteAction:
    # Example:
    #   ACTION SET B3:0/1 VALUE=1
    #   ACTION RESET B3:0/1 VALUE=0
    #   ACTION MOMENTARY B3:0/2 PRESS=1 RELEASE=0
    #   ACTION TOGGLE B3:0/3
    #   ACTION GOTO_PAGE page_2
    tokens = raw.strip().split()
    if not tokens:
        raise ReportParseError("Empty ACTION directive")
    action_type = tokens[0].upper()
    rest = tokens[1:]

    kv: dict[str, Any] = {}
    positional: list[str] = []
    for tok in rest:
        if "=" in tok:
            k, v = tok.split("=", 1)
            kv[k.upper()] = _parse_scalar(v)
        else:
            positional.append(tok)

    if action_type == "GOTO_PAGE":
        target = str(kv.get("TARGET") or kv.get("PAGE") or (positional[0] if positional else ""))
        return WriteAction(type="GOTO_PAGE", target_page=target)

    addr = strip_transport_prefixes(str(kv.get("ADDR") or kv.get("ADDRESS") or (positional[0] if positional else "")))
    if action_type == "SET":
        return WriteAction(type="SET", address=addr, value=kv.get("VALUE", 1))
    if action_type == "RESET":
        return WriteAction(type="RESET", address=addr, value=kv.get("VALUE", 0))
    if action_type == "MOMENTARY":
        return WriteAction(
            type="MOMENTARY",
            address=addr,
            press_value=kv.get("PRESS", 1),
            release_value=kv.get("RELEASE", 0),
        )
    if action_type == "TOGGLE":
        return WriteAction(type="TOGGLE", address=addr)

    raise ReportParseError(f"Unsupported ACTION type: {action_type}")


def parse_report_text(text: str) -> ProjectSchema:
    """Parse a PanelMate Power Pro plain-text Configuration Report into ProjectSchema."""
    from .panelmate_report_parser import is_panelmate_print_report, parse_panelmate_print_report

    if is_panelmate_print_report(text):
        return parse_panelmate_print_report(text)

    metadata = ProjectMetadata(converted_at=datetime.now(timezone.utc).isoformat(timespec="seconds"))
    messages: dict[str, str] = {}
    alarms: list[AlarmDef] = []
    pages: list[PageDef] = []

    section = "HEADER"
    current_page: dict[str, Any] | None = None
    current_template: dict[str, Any] | None = None

    def _flush_template() -> None:
        nonlocal current_template
        if current_template is None or current_page is None:
            current_template = None
            return

        # Automatically gather all tags referenced in expressions & actions
        tag_set: list[str] = []
        seen: set[str] = set()

        def _add_tag(t: str) -> None:
            norm = strip_transport_prefixes(t).upper()
            if norm and norm not in seen:
                seen.add(norm)
                tag_set.append(norm)

        for t in current_template["tags"]:
            _add_tag(t)
        if current_template["value_expression"]:
            for t in extract_tags(current_template["value_expression"]):
                _add_tag(t)
        sec_expr = current_template["options"].get("secondary_value_expression")
        if isinstance(sec_expr, str) and sec_expr:
            sec_clean = strip_transport_prefixes(sec_expr)
            current_template["options"]["secondary_value_expression"] = sec_clean
            for t in extract_tags(sec_clean):
                _add_tag(t)
        for st in current_template["states"]:
            for t in extract_tags(st.expression):
                _add_tag(t)
        action_obj: WriteAction | None = current_template["action"]
        if action_obj and action_obj.address:
            _add_tag(action_obj.address)

        tpl = TemplateDef(
            id=current_template["id"],
            type=current_template["type"],
            name=current_template["name"] or current_template["id"],
            x=current_template["x"],
            y=current_template["y"],
            w=current_template["w"],
            h=current_template["h"],
            tags=tag_set,
            value_expression=current_template["value_expression"],
            states=current_template["states"],
            action=action_obj,
            options=current_template["options"],
        )
        current_page["templates"].append(tpl)
        current_template = None

    def _flush_page() -> None:
        nonlocal current_page
        _flush_template()
        if current_page is None:
            return
        pages.append(
            PageDef(
                id=current_page["id"],
                number=current_page["number"],
                title=current_page["title"],
                grid_cols=current_page["grid_cols"],
                grid_rows=current_page["grid_rows"],
                background_color=current_page["background_color"],
                primitives=current_page["primitives"],
                templates=current_page["templates"],
            )
        )
        current_page = None

    for line_no, raw_line in enumerate(text.splitlines(), start=1):
        line = raw_line.strip()
        if not line or line.startswith("#") or line.startswith(";") or set(line) <= {"=", "-", "*"}:
            continue

        upper = line.upper()

        # Section switches
        if upper in ("MESSAGE LIBRARY", "MESSAGES"):
            _flush_page()
            section = "MESSAGES"
            continue
        if upper in ("ALARM DEFINITIONS", "ALARM TABLE", "ALARMS"):
            _flush_page()
            section = "ALARMS"
            continue

        page_match = _PAGE_HEADER_RE.match(line)
        if page_match:
            _flush_page()
            section = "PAGE"
            page_num = int(page_match.group(1))
            page_title = page_match.group(2).strip()
            current_page = {
                "id": f"page_{page_num}",
                "number": page_num,
                "title": page_title,
                "grid_cols": 12,
                "grid_rows": 8,
                "background_color": "#0f172a",
                "primitives": [],
                "templates": [],
            }
            continue

        # Header metadata
        if section == "HEADER":
            if upper.startswith("PROJECT NAME:"):
                metadata.name = line.split(":", 1)[1].strip()
            elif upper.startswith("MODEL:") or upper.startswith("SOURCE:"):
                metadata.source = line.split(":", 1)[1].strip()
            elif upper.startswith("DEFAULT PAGE:"):
                val = line.split(":", 1)[1].strip()
                metadata.default_page_id = f"page_{val}" if val.isdigit() else val
            continue

        # Message Library
        if section == "MESSAGES":
            m = _MSG_LINE_RE.match(line)
            if m:
                messages[m.group(1).strip()] = m.group(2).strip().strip('"')
            continue

        # Global Alarm Definitions
        if section == "ALARMS":
            if upper.startswith("ALARM "):
                body = line[6:].strip()
                first_part, *rest_parts = body.split("|", 1)
                alarm_id = first_part.strip()
                kv = _parse_pipe_kv(rest_parts[0] if rest_parts else "")
                expr = strip_transport_prefixes(kv.get("EXPR") or kv.get("EXPRESSION") or "false")
                msg_id = kv.get("MSG") or kv.get("MESSAGE_ID")
                text_val = kv.get("TEXT") or (messages.get(msg_id, "") if msg_id else "") or alarm_id
                code = int(kv.get("CODE") or (msg_id if msg_id and msg_id.isdigit() else len(alarms) + 1))
                prio = (kv.get("PRIORITY") or "high").lower()
                if prio not in ("critical", "high", "medium", "low"):
                    prio = "high"
                tags = extract_tags(expr)
                alarms.append(
                    AlarmDef(
                        id=alarm_id,
                        code=code,
                        priority=prio,  # type: ignore[arg-type]
                        expression=expr,
                        message_id=msg_id,
                        text=text_val,
                        tags=tags,
                    )
                )
            continue

        # Page & Template Parsing
        if section == "PAGE" and current_page is not None:
            if upper == "END TEMPLATE":
                _flush_template()
                continue

            tpl_match = _TEMPLATE_HEADER_RE.match(line)
            if tpl_match:
                _flush_template()
                tpl_type = tpl_match.group("type").lower()
                current_template = {
                    "id": tpl_match.group("id"),
                    "type": tpl_type,
                    "name": "",
                    "x": 0,
                    "y": 0,
                    "w": 2,
                    "h": 2,
                    "tags": [],
                    "value_expression": None,
                    "states": [],
                    "action": None,
                    "options": {},
                }
                continue

            if current_template is None:
                grid_m = _GRID_RE.match(line)
                if grid_m:
                    current_page["grid_cols"] = int(grid_m.group(1))
                    current_page["grid_rows"] = int(grid_m.group(2))
                elif upper.startswith("BG:") or upper.startswith("BACKGROUND:"):
                    current_page["background_color"] = normalize_color(line.split(":", 1)[1], "#0f172a")
                elif upper.startswith("PRIMITIVE "):
                    prim = _parse_primitive(line[10:].strip())
                    if prim:
                        current_page["primitives"].append(prim)
                continue

            # Inside a TEMPLATE block
            if upper.startswith("NAME:"):
                current_template["name"] = line.split(":", 1)[1].strip().strip('"')
            elif _POS_SIZE_RE.search(line):
                m = _POS_SIZE_RE.search(line)
                assert m is not None
                current_template["x"] = int(m.group(1))
                current_template["y"] = int(m.group(2))
                current_template["w"] = int(m.group(3))
                current_template["h"] = int(m.group(4))
            elif upper.startswith("TAGS:"):
                raw_tags = line.split(":", 1)[1].strip()
                current_template["tags"] = [
                    strip_transport_prefixes(t) for t in re.split(r"[,\s]+", raw_tags) if t.strip()
                ]
            elif upper.startswith("VALUE:") or upper.startswith("VALUE_EXPR:"):
                current_template["value_expression"] = strip_transport_prefixes(line.split(":", 1)[1])
            elif upper.startswith("OPTIONS:"):
                current_template["options"].update(_parse_options(line.split(":", 1)[1]))
            elif upper.startswith("STATE"):
                # Format: STATE 1: EXPR B3:0/7 == 1 | LABEL "E-STOP ACTIVE" | MSG 201 | FG WHITE | BG RED | BLINK YES
                if ":" in line:
                    _, state_body = line.split(":", 1)
                else:
                    state_body = line[5:]
                kv = _parse_pipe_kv(state_body)
                expr = strip_transport_prefixes(kv.get("EXPR") or kv.get("EXPRESSION") or "true")
                msg_id = kv.get("MSG") or kv.get("MESSAGE_ID")
                label = kv.get("LABEL") or (messages.get(msg_id, "") if msg_id else "")
                fg = normalize_color(kv.get("FG"), "#ffffff")
                bg = normalize_color(kv.get("BG"), "#334155")
                blink = str(kv.get("BLINK", "NO")).strip().upper() in ("YES", "TRUE", "1")
                current_template["states"].append(
                    StateCondition(
                        expression=expr,
                        label=label,
                        message_id=msg_id,
                        fg=fg,
                        bg=bg,
                        blink=blink,
                    )
                )
            elif upper.startswith("ACTION "):
                try:
                    current_template["action"] = _parse_action(line[7:].strip())
                except Exception as exc:
                    raise ReportParseError(f"Line {line_no}: {exc}") from exc

    _flush_page()

    if not pages:
        raise ReportParseError("No PAGE definitions found in PanelMate Configuration Report.")

    if not any(p.id == metadata.default_page_id for p in pages):
        metadata.default_page_id = pages[0].id

    return ProjectSchema(
        schema_version="1.0",
        metadata=metadata,
        messages=messages,
        alarms=alarms,
        pages=pages,
    )


def parse_report_file(report_path: str | Path) -> ProjectSchema:
    path = Path(report_path)
    raw = path.read_bytes()
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        text = raw.decode("cp1252", errors="replace")
    return parse_report_text(text)
