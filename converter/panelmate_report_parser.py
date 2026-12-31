"""Parser for real PanelMate Power Pro Configuration Report plain-text printouts.

Handles the exact output produced by PanelMate Power Pro Configuration Editor
when printed via Windows Generic / Text Only (including deterministic column
de-interleaving for overlapping proportional-font fields).
"""

from __future__ import annotations

import re
from datetime import datetime, timezone
from typing import Any

from runtime.engine.evaluator import extract_tags

from .schema import (
    BackgroundPrimitive,
    PageDef,
    ProjectMetadata,
    ProjectSchema,
    StateCondition,
    TemplateDef,
    WriteAction,
)

# PanelMate 256-color index palette (EGA 0..15 + classic PanelMate 5000 UI indices)
_PANELMATE_INDEX_COLORS: dict[int, str] = {
    0: "#000000",   # Black
    1: "#145ad8",   # PanelMate Royal Blue
    2: "#16a34a",   # Green
    3: "#0ed1b2",   # Cyan / Turquoise
    4: "#dc2626",   # Red
    5: "#9333ea",   # Magenta
    6: "#facc15",   # Yellow
    7: "#f1f5f9",   # White / Light Gray
    8: "#475569",   # Dark Gray
    9: "#3b82f6",   # Light Blue
    10: "#22c55e",  # Light Green
    11: "#22d3ee",  # Light Cyan
    12: "#ef4444",  # Light Red
    13: "#e879f9",  # Light Magenta
    14: "#fde047",  # Bright Yellow
    15: "#ffffff",  # Bright White
    16: "#0f172a",  # Dark Slate
    17: "#1e293b",  # Slate Border
    18: "#cbd5e1",  # Classic PanelMate Silver-Gray Button Lens
    19: "#94a3b8",  # Medium Silver
    101: "#334155", # Slate Accent
    105: "#0f2a5c", # Deep Navy Header Box
    112: "#081b4d", # PanelMate Power Series Navy Canvas
    255: "none",    # Transparent
}

_FONT_SIZE_MAP: dict[str, int] = {
    "NORMAL": 11,
    "DOUBLE HIGH": 16,
    "DOUBLE WIDE": 14,
    "QUAD": 22,
}

_KNOWN_CONTROL_TYPES: tuple[str, ...] = (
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
)

_FOOTER_RE = re.compile(r"^\s*\d{1,2}/\d{1,2}/\d{2,4}\s+\d{1,2}:\d{2}:\d{2}\s+Page\s+\d+\s+Configuration:", re.IGNORECASE)
_PAGE_TITLE_HEADER_RE = re.compile(r"^\s{30,}(\d+)\s*-\s*(.+?)\s*$")
_BRACKET_REF_RE = re.compile(r"\[([^\[\]]+)\]")


def color_index_to_hex(index: int, default: str = "#334155") -> str:
    """Map a PanelMate 0..255 color index to a CSS hex color or 'none'."""
    if index in _PANELMATE_INDEX_COLORS:
        return _PANELMATE_INDEX_COLORS[index]
    if 16 <= index <= 231:
        # 6x6x6 RGB cube fallback
        v = index - 16
        r = (v // 36) * 51
        g = ((v // 6) % 6) * 51
        b = (v % 6) * 51
        return f"#{r:02x}{g:02x}{b:02x}"
    if 232 <= index <= 254:
        gray = 8 + (index - 232) * 10
        return f"#{gray:02x}{gray:02x}{gray:02x}"
    return default


def is_panelmate_print_report(text: str) -> bool:
    """Detect whether a text file is a real PanelMate Power Pro Configuration Report printout."""
    head = text[:8000]
    markers = (
        "Configuration Information",
        "Configuration Name:",
        "Directory of Selected Configuration Pages",
        "Variable-Sized Control Button Template(s)",
        "Static Graphic Data",
    )
    return sum(1 for m in markers if m in head) >= 2 or (
        "Template Data" in text and "Variable-Sized" in text
    )


def _flatten_block_chars(block_lines: list[str]) -> list[tuple[int, int, str]]:
    """Collect (col, line_idx, char) sorted by (col, line_idx) from a stair-stepped block."""
    chars: list[tuple[int, int, str]] = []
    for li, line in enumerate(block_lines):
        s = line.rstrip()
        if not s:
            continue
        first = len(s) - len(s.lstrip(" "))
        for col in range(first, len(s)):
            chars.append((col, li, s[col]))
    chars.sort(key=lambda x: (x[0], x[1]))
    return chars


def _consume_seq(
    chars: list[tuple[int, int, str]],
    used: list[bool],
    literal: str,
    start_idx: int = 0,
    max_gap: int = 6,
) -> list[int] | None:
    """Greedily match non-space characters of `literal` in column order."""
    lbl_ns = [c for c in literal if c != " "]
    matched: list[int] = []
    idx = start_idx
    for target in lbl_ns:
        found = -1
        for k in range(idx, len(chars)):
            if not used[k] and chars[k][2] == target:
                if matched and chars[k][0] - chars[matched[-1]][0] > max_gap:
                    continue
                found = k
                break
        if found == -1:
            return None
        matched.append(found)
        idx = found + 1
    return matched


def _extract_labeled_fields(block_lines: list[str], labels: list[str]) -> dict[str, str]:
    """Extract key/value pairs from a Generic/Text Only stair-stepped line group."""
    chars = _flatten_block_chars(block_lines)
    used = [False] * len(chars)
    label_spans: list[tuple[str, int, int]] = []
    search_start = 0

    for lbl in labels:
        matched = _consume_seq(chars, used, lbl, search_start, max_gap=6)
        if matched:
            for k in matched:
                used[k] = True
            label_spans.append((lbl, chars[matched[0]][0], chars[matched[-1]][0]))
            search_start = matched[0]

    result: dict[str, str] = {}
    for i, (lbl, _sc, ec) in enumerate(label_spans):
        next_ec = label_spans[i + 1][2] if i + 1 < len(label_spans) else 999999
        val_chars = [
            chars[k][2]
            for k in range(len(chars))
            if not used[k] and ec <= chars[k][0] < next_ec
        ]
        result[lbl] = "".join(val_chars).strip()
    return result


def _extract_control_type_block(block_lines: list[str]) -> tuple[str, str, str]:
    """Return (control_type, ref_kind, value) from a Control Type stair-stepped block."""
    chars = _flatten_block_chars(block_lines)
    used = [False] * len(chars)

    m0 = _consume_seq(chars, used, "Control Type:", 0, max_gap=4)
    if m0:
        for k in m0:
            used[k] = True

    ref_lbl = ""
    ref_ec = 0
    s_idx = next((k for k, c in enumerate(chars) if c[0] >= 18), 0)
    for cand_lbl in ("Reference:", "Expression:"):
        m = _consume_seq(chars, used, cand_lbl, s_idx, max_gap=3)
        if m:
            for k in m:
                used[k] = True
            ref_lbl = cand_lbl.rstrip(":")
            ref_ec = chars[m[-1]][0]
            break

    ct_found = ""
    for cand in _KNOWN_CONTROL_TYPES:
        m = _consume_seq(chars, used, cand, 0, max_gap=4)
        if m:
            for k in m:
                used[k] = True
            ct_found = cand
            break

    val = "".join(
        chars[k][2] for k in range(len(chars)) if not used[k] and chars[k][0] >= ref_ec
    ).strip()
    return ct_found, ref_lbl, val


def _collect_stairstep_block(lines: list[str], start_idx: int) -> tuple[list[str], int]:
    """Collect a field line and any immediately following indented stair-step lines."""
    blk = [lines[start_idx]]
    idx = start_idx + 1
    while idx < len(lines):
        line = lines[idx]
        if not line.strip():
            break
        indent = len(line) - len(line.lstrip(" "))
        if indent > 6:
            blk.append(line)
            idx += 1
        else:
            break
    return blk, idx


def normalize_panelmate_expression(expr: str, default_plc: str = "") -> str:
    """Convert PanelMate bracketed references like `[AUX,B3/6]` or `[N7:60]+10` to canonical form."""
    if not expr or not expr.strip():
        return ""
    default_upper = default_plc.strip().upper()

    # Separate division '/' immediately following ']' (e.g. `[N7:24]/100` -> `[N7:24] / 100`)
    # so it is never confused with a PLC bit-index slash like `N7:24/0`.
    spaced = re.sub(r"\]\s*/\s*", "] / ", expr.strip())
    if spaced.count("[") > spaced.count("]"):
        spaced = spaced + ("]" * (spaced.count("[") - spaced.count("]")))

    def _repl(match: re.Match[str]) -> str:
        inner = match.group(1).strip().replace(";", ":")
        if "," in inner:
            plc_name, addr = inner.split(",", 1)
            plc_u = plc_name.strip().upper()
            addr_u = addr.strip().upper()
            if default_upper and plc_u == default_upper:
                return addr_u
            return f"{plc_u}.{addr_u}"
        return inner.upper()

    cleaned = _BRACKET_REF_RE.sub(_repl, spaced)
    return cleaned


def _parse_int_safe(val: str | None, default: int = 0) -> int:
    if not val:
        return default
    m = re.search(r"-?\d+", val)
    return int(m.group(0)) if m else default


_LEADING_PLC_ADDR_RE = re.compile(
    r"^\s*"
    r"((?:[A-Za-z0-9_]+\.)?"
    r"(?:[IOio]\d*:\d+(?:\.[A-Za-z]+)?(?:/\d+)?|[BNFSTCbnfstc]\d+(?::\d+(?:\.[A-Za-z]+)?(?:/\d+)?|/\d+)))"
    r"(?:\s+(?:[-:]\s+)?|[-:]\s+)"
    r"(.+)$"
)


def split_leading_plc_address(text: str) -> tuple[str | None, str]:
    """Extract an optional leading PLC address from a PanelMate Message Library entry.

    Example: ``"B353/223 Station 1 Disable Relay"`` -> ``("B353/223", "Station 1 Disable Relay")``.
    """
    m = _LEADING_PLC_ADDR_RE.match(text or "")
    if not m:
        return None, (text or "").strip()
    addr = m.group(1).strip().upper()
    rest = m.group(2).strip()
    if not rest:
        return None, (text or "").strip()
    return addr, rest


def parse_panelmate_print_report(text: str) -> ProjectSchema:
    """Parse a real PanelMate Power Pro Configuration Report plain-text printout."""
    lines = [l.rstrip("\r\n") for l in text.splitlines()]

    config_name = "PanelMate Power Pro Project"
    default_plc = ""
    startup_page_num: int | None = None
    raw_page_change_to_plc = ""
    raw_page_change_from_plc = ""
    messages: dict[str, str] = {}
    message_styles: dict[str, dict[str, str]] = {}
    message_addresses: dict[str, str] = {}
    page_directory: dict[int, str] = {}

    # Pass 1: Extract global metadata, Page Directory, and Message Library
    in_page_dir = False
    in_msg_lib = False
    last_msg_id: str | None = None

    i = 0
    while i < len(lines):
        raw = lines[i]
        stripped = raw.strip()

        if _FOOTER_RE.match(raw):
            i += 1
            continue

        if stripped.startswith("Configuration Name:"):
            config_name = stripped.split(":", 1)[1].strip() or config_name
        elif stripped.startswith("Default PLC Name:"):
            default_plc = stripped.split(":", 1)[1].strip()
        elif stripped.startswith("Page Change Register to PLC:"):
            val = stripped.split(":", 1)[1].strip()
            if val:
                raw_page_change_to_plc = val
        elif stripped.startswith("Page Change Register from PLC:"):
            val = stripped.split(":", 1)[1].strip()
            if val:
                raw_page_change_from_plc = val
        elif stripped.startswith("Startup Page:"):
            m = re.search(r"Startup Page:\s*(\d+)", stripped)
            if m:
                startup_page_num = int(m.group(1))
        elif stripped.startswith("Directory of Selected Configuration Pages"):
            in_page_dir = True
            in_msg_lib = False
        elif stripped.startswith("Flexible Page Layout"):
            in_page_dir = False
        elif stripped == "Message Library" or stripped == "Message Library (continued)":
            in_msg_lib = True
            in_page_dir = False
        elif stripped == "Template Data":
            # Reached first page's template data; end global metadata pass
            break
        elif in_page_dir:
            # Example: "       0 None                BOT  Main Menu                       No       No        None"
            m = re.match(
                r"^\s*(\d+)\s+(?:None|Password\s+[AB]|Key)\s+(.+?)\s+(?:Yes|No)\s+(?:Yes|No)\s+",
                raw,
            )
            if m:
                page_directory[int(m.group(1))] = m.group(2).strip()
        elif in_msg_lib:
            # Example: "      10 Screen  Normal        7       4 System Alarm Active"
            m = re.match(
                r"^\s*(\d+)\s+(?:Screen|Printer|Both)\s+(Normal|Double High|Double Wide|Quad)\s+(\d+)\s+(\d+)\s*(.*)$",
                raw,
            )
            if m:
                mid = m.group(1)
                fg_hex = color_index_to_hex(int(m.group(3)), "#ffffff")
                bg_hex = color_index_to_hex(int(m.group(4)), "#1e293b")
                msg_text = m.group(5).strip()
                messages[mid] = msg_text
                message_styles[mid] = {"fg": fg_hex, "bg": bg_hex}
                last_msg_id = mid
            elif last_msg_id and stripped and len(raw) - len(raw.lstrip(" ")) >= 35:
                # Continuation line of previous message
                if not stripped.startswith("Message Library") and "Configuration Information" not in stripped:
                    messages[last_msg_id] = (messages[last_msg_id] + " " + stripped).strip()
        i += 1

    # Post-process completed Message Library entries to move leading PLC addresses
    # (e.g. "B353/223 Station 1...") into message_addresses for right-side display.
    for mid, raw_msg in list(messages.items()):
        addr, clean_text = split_leading_plc_address(raw_msg)
        if addr:
            messages[mid] = clean_text
            message_addresses[mid] = addr

    # Pass 2: Parse each page's Template Data and Static Graphic Data
    pages_by_num: dict[int, PageDef] = {}
    current_page: PageDef | None = None
    current_section: str = ""
    tpl_counters: dict[int, int] = {}

    def _ensure_page(page_num: int, title: str) -> PageDef:
        if page_num not in pages_by_num:
            clean_title = page_directory.get(page_num, title.strip())
            pages_by_num[page_num] = PageDef(
                id=f"page_{page_num}",
                number=page_num,
                title=clean_title,
                layout_mode="pixel",
                canvas_width=640,
                canvas_height=464,
                background_color="#081b4d",
            )
            tpl_counters[page_num] = 0
        return pages_by_num[page_num]

    def _next_tpl_id(page_num: int, prefix: str) -> str:
        tpl_counters[page_num] = tpl_counters.get(page_num, 0) + 1
        return f"p{page_num}_{prefix}_{tpl_counters[page_num]}"

    # Start scanning from where Pass 1 stopped (around first Template Data)
    idx = max(0, i - 3)
    last_text_prim: BackgroundPrimitive | None = None

    while idx < len(lines):
        raw = lines[idx]
        stripped = raw.strip()

        if _FOOTER_RE.match(raw):
            idx += 1
            continue

        # Detect right-aligned page header: "     0 - BOT  Main Menu"
        pm = _PAGE_TITLE_HEADER_RE.match(raw)
        if pm:
            pnum = int(pm.group(1))
            ptitle = pm.group(2).strip()
            # Confirm it's a real page header (next non-empty line is Template Data, Static Graphic Data, or ... (continued))
            look = idx + 1
            while look < len(lines) and not lines[look].strip():
                look += 1
            if look < len(lines):
                nxt = lines[look].strip()
                if (
                    nxt == "Template Data"
                    or nxt == "Static Graphic Data"
                    or nxt.endswith("(continued)")
                    or nxt.endswith("Template(s)")
                    or nxt.endswith("Element(s)")
                ):
                    current_page = _ensure_page(pnum, ptitle)
                    last_text_prim = None
                    idx += 1
                    continue

        if current_page is None:
            idx += 1
            continue

        # Section switches
        if stripped in (
            "Template Data",
            "Static Graphic Data",
            "Variable-Sized Control Button Template(s)",
            "Variable-Sized Control Button Template(s) (continued)",
            "Variable-Sized Display Template(s)",
            "Variable-Sized Display Template(s) (continued)",
            "Variable-Sized Readout Template(s)",
            "Variable-Sized Readout Template(s) (continued)",
            "Readout Template(s)",
            "Readout Template(s) (continued)",
            "Variable-Sized Indicator Template(s)",
            "Variable-Sized Indicator Template(s) (continued)",
            "Indicator Template(s)",
            "Indicator Template(s) (continued)",
            "Variable-Sized Bar Template(s)",
            "Variable-Sized Bar Template(s) (continued)",
            "Bar Template(s)",
            "Bar Template(s) (continued)",
            "Rectangle Element(s)",
            "Rectangle Element(s) (continued)",
            "Line Element(s)",
            "Line Element(s) (continued)",
            "Text Element(s)",
            "Text Element(s) (continued)",
            "Bitmap Element(s)",
            "Bitmap Element(s) (continued)",
        ):
            current_section = stripped.replace(" (continued)", "")
            last_text_prim = None
            idx += 1
            continue

        # --- Static Graphic Data: Rectangles ---
        if current_section == "Rectangle Element(s)":
            m = re.match(r"^\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s*$", raw)
            if m:
                vo, x, y, w, h, pen_w, pen_c, fill_c = (int(g) for g in m.groups())
                fill_hex = color_index_to_hex(fill_c, "none")
                stroke_hex = color_index_to_hex(pen_c, "#475569")
                if x == 0 and y == 0 and w >= 630 and h >= 450 and fill_hex != "none":
                    current_page.background_color = fill_hex
                current_page.primitives.append(
                    BackgroundPrimitive(
                        type="rect",
                        x=x,
                        y=y,
                        w=w,
                        h=h,
                        fill=fill_hex,
                        stroke=stroke_hex,
                        stroke_width=max(1, pen_w),
                        z_index=vo,
                    )
                )
            idx += 1
            continue

        # --- Static Graphic Data: Lines ---
        if current_section == "Line Element(s)":
            m = re.match(r"^\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s*$", raw)
            if m:
                vo, x1, y1, x2, y2, pen_w, pen_c = (int(g) for g in m.groups())
                current_page.primitives.append(
                    BackgroundPrimitive(
                        type="line",
                        x1=x1,
                        y1=y1,
                        x2=x2,
                        y2=y2,
                        stroke=color_index_to_hex(pen_c, "#475569"),
                        stroke_width=max(1, pen_w),
                        z_index=vo,
                    )
                )
            idx += 1
            continue

        # --- Static Graphic Data: Text Elements ---
        if current_section == "Text Element(s)":
            m = re.match(
                r"^\s*(\d+)\s+(\d+)\s+(\d+)\s+(?:Yes|No)\s+(Yes|No)\s+(.*?)\s*(Normal|Double High|Double Wide|Quad)\s+(\d+)\s+(\d+)\s*(.*)$",
                raw,
            )
            if m:
                vo = int(m.group(1))
                x = int(m.group(2))
                y = int(m.group(3))
                cond_vis = m.group(4).lower() == "yes"
                vis_expr_raw = m.group(5).strip()
                font_name = m.group(6).upper()
                fg_hex = color_index_to_hex(int(m.group(7)), "#ffffff")
                bg_idx = int(m.group(8))
                bg_hex = color_index_to_hex(bg_idx, "none")
                txt = m.group(9).rstrip()
                fs = _FONT_SIZE_MAP.get(font_name, 11)
                if cond_vis and vis_expr_raw:
                    norm_vis = normalize_panelmate_expression(vis_expr_raw, default_plc)
                    vis_tags = extract_tags(norm_vis)
                    est_w = max(24, min(640 - x, max(len(txt), 4) * max(7, int(fs * 0.65))))
                    est_h = max(14, int(fs * 1.4))
                    current_page.templates.append(
                        TemplateDef(
                            id=_next_tpl_id(current_page.number, "vtxt"),
                            type="indicator",
                            name=txt or f"Status {vo}",
                            x=x,
                            y=y,
                            w=est_w,
                            h=est_h,
                            z_index=vo,
                            tags=vis_tags,
                            states=[
                                StateCondition(
                                    expression=norm_vis,
                                    label=txt,
                                    fg=fg_hex,
                                    bg=bg_hex if bg_hex != "none" else "transparent",
                                ),
                                StateCondition(
                                    expression="true",
                                    label="",
                                    fg="transparent",
                                    bg="transparent",
                                ),
                            ],
                            options={"pixel_style": True, "visibility_text": True, "font_size": fs},
                        )
                    )
                    last_text_prim = None
                else:
                    prim = BackgroundPrimitive(
                        type="text",
                        x=x,
                        y=y,
                        text=txt,
                        color=fg_hex,
                        bg_color=None if bg_hex == "none" else bg_hex,
                        font_size=fs,
                        bold=(font_name != "NORMAL"),
                        z_index=vo,
                    )
                    current_page.primitives.append(prim)
                    last_text_prim = prim
            elif last_text_prim is not None and stripped and (len(raw) - len(raw.lstrip(" "))) >= 55:
                if not stripped.startswith("rder") and not stripped.startswith("sual"):
                    last_text_prim.text = f"{last_text_prim.text} {stripped}".strip()
            idx += 1
            continue

        # --- Template blocks (all begin with `Visual Order...`) ---
        if stripped.startswith("Visual Order") and current_section.endswith("Template(s)"):
            vo_blk, idx = _collect_stairstep_block(lines, idx)
            vo_fields = _extract_labeled_fields(
                vo_blk,
                [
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
            )
            vo = _parse_int_safe(vo_fields.get("Visual Order:"), 0)
            x = max(0, _parse_int_safe(vo_fields.get("X Origin:"), 0))
            y = max(0, _parse_int_safe(vo_fields.get("Y Origin:"), 0))
            w = max(1, _parse_int_safe(vo_fields.get("X Size:"), 40))
            h = max(1, _parse_int_safe(vo_fields.get("Y Size:"), 20))
            units = (vo_fields.get("Units:") or "").strip()

            # Collect template body until next Visual Order, next section header, or page header
            lens_color: str | None = None
            fg_color: str | None = None
            bg_color: str | None = None
            decimals = 0
            device_name = ""
            value_expr = ""
            value2_expr = ""
            msg_expr = ""
            ct_type = ""
            ct_ref_kind = ""
            ct_val = ""
            control_defs: list[dict[str, str]] = []
            target_write_addr = ""
            bar_min: float | None = None
            bar_max: float | None = None
            in_ctrl_defs = False

            while idx < len(lines):
                lraw = lines[idx]
                ls = lraw.strip()
                if _FOOTER_RE.match(lraw):
                    idx += 1
                    continue
                if _PAGE_TITLE_HEADER_RE.match(lraw):
                    look = idx + 1
                    while look < len(lines) and not lines[look].strip():
                        look += 1
                    if look < len(lines) and lines[look].strip().endswith("(continued)"):
                        idx = look + 1
                        continue
                    break
                if ls.startswith("Visual Order") or ls.endswith("Template(s)") or ls in ("Static Graphic Data", "Template Data"):
                    break

                if ls == "Control Definitions":
                    in_ctrl_defs = True
                    idx += 1
                    continue

                if in_ctrl_defs:
                    if ls.startswith("Target Word Address:"):
                        twa = normalize_panelmate_expression(ls.split(":", 1)[1], default_plc)
                        twa_tags = extract_tags(twa)
                        target_write_addr = twa_tags[0] if twa_tags else twa
                        idx += 1
                        continue
                    # Example: "       1 DEMO¬¬OFFSET¬¬INC        7      18 [PLC2,B10:1/0]"
                    cm = re.match(r"^\s*([1-5])\s+(.*?)\s+(\d+)\s+(\d+)\s+(\[[^\[\]]+\])\s*$", lraw)
                    if cm:
                        clines = [
                            re.sub(r"\s+", " ", re.sub(r"[^\x20-\x7e]+", " ", part)).strip()
                            for part in cm.group(2).split("\u00ac\u00ac")
                        ]
                        clabel = "\n".join(p for p in clines if p)
                        caddr = normalize_panelmate_expression(cm.group(5), default_plc)
                        control_defs.append(
                            {
                                "slot": cm.group(1),
                                "label": clabel,
                                "fg": color_index_to_hex(int(cm.group(3)), "#ffffff"),
                                "bg": color_index_to_hex(int(cm.group(4)), "#1e293b"),
                                "address": caddr,
                            }
                        )
                    idx += 1
                    continue

                if ls.startswith("Minimum Calibration:"):
                    cal_blk, idx = _collect_stairstep_block(lines, idx)
                    cal_fields = _extract_labeled_fields(
                        cal_blk, ["Minimum Calibration:", "Maximum Calibration:"]
                    )
                    try:
                        bar_min = float(cal_fields.get("Minimum Calibration:", "0"))
                    except ValueError:
                        pass
                    try:
                        bar_max = float(cal_fields.get("Maximum Calibration:", "100"))
                    except ValueError:
                        pass
                elif ls.startswith("Lens Color:"):
                    lens_color = color_index_to_hex(_parse_int_safe(ls.split(":", 1)[1]), "#cbd5e1")
                    idx += 1
                elif ls.startswith("Foreground Color:"):
                    m_fg = re.search(r"Foreground Color:\s*(\d+)", ls)
                    m_bg = re.search(r"Background Color:\s*(\d+)", ls)
                    if m_fg:
                        fg_color = color_index_to_hex(int(m_fg.group(1)), "#ffffff")
                    if m_bg:
                        bg_color = color_index_to_hex(int(m_bg.group(1)), "#1e293b")
                    idx += 1
                elif ls.startswith("Decimal Places:") or ls.startswith("Decimal Place:"):
                    decimals = _parse_int_safe(ls.split(":", 1)[1], 0)
                    idx += 1
                elif ls.startswith("Device Name:"):
                    raw_dn = ls.split(":", 1)[1].strip()
                    # PanelMate uses '¬¬' (\u00ac\u00ac) as explicit multi-line break in Device Names
                    dn_lines = [
                        re.sub(r"[^\x20-\x7e]+", " ", part).strip()
                        for part in raw_dn.split("\u00ac\u00ac")
                    ]
                    device_name = "\n".join(p for p in dn_lines if p)
                    idx += 1
                elif ls.startswith("Value Expression:") or ls.startswith("Value 1 Expression:"):
                    value_expr = normalize_panelmate_expression(ls.split(":", 1)[1], default_plc)
                    idx += 1
                elif ls.startswith("Value 2 Expression:"):
                    value2_expr = normalize_panelmate_expression(ls.split(":", 1)[1], default_plc)
                    idx += 1
                elif ls.startswith("Message Expression:"):
                    msg_expr = normalize_panelmate_expression(ls.split(":", 1)[1], default_plc)
                    idx += 1
                elif ls.startswith("Control Type:"):
                    ct_blk, idx = _collect_stairstep_block(lines, idx)
                    ct_type, ct_ref_kind, ct_val = _extract_control_type_block(ct_blk)
                else:
                    idx += 1

            # Emit TemplateDef based on current_section
            if "Control Button" in current_section:
                action: WriteAction | None = None
                tags: list[str] = []
                ct_low = ct_type.lower()
                if "page change" in ct_low:
                    if "[" in ct_val:
                        # Dynamic PLC register page change (e.g. [N7:1] used by PREV PAGE)
                        norm_reg = normalize_panelmate_expression(ct_val, default_plc)
                        reg_tags = extract_tags(norm_reg)
                        tags = reg_tags
                        action = WriteAction(
                            type="GOTO_PAGE",
                            target_page="__PREV_PAGE__",
                            address=reg_tags[0] if reg_tags else None,
                        )
                    else:
                        pnum_target = _parse_int_safe(ct_val, -1)
                        if pnum_target in (101, 10001):
                            action = WriteAction(type="GOTO_PAGE", target_page="__OFFLINE__")
                        elif pnum_target >= 0:
                            action = WriteAction(type="GOTO_PAGE", target_page=f"page_{pnum_target}")
                else:
                    norm_ref = normalize_panelmate_expression(ct_val, default_plc)
                    if norm_ref:
                        tags = extract_tags(norm_ref)
                        target_addr = tags[0] if tags else norm_ref
                        if "maintained" in ct_low or "toggle" in ct_low:
                            action = WriteAction(type="TOGGLE", address=target_addr)
                        elif "set" in ct_low:
                            action = WriteAction(type="SET", address=target_addr, value=1)
                        elif "reset" in ct_low:
                            action = WriteAction(type="RESET", address=target_addr, value=0)
                        else:
                            # Normally Open / Closed Momentary
                            is_nc = "closed" in ct_low
                            action = WriteAction(
                                type="MOMENTARY",
                                address=target_addr,
                                press_value=0 if is_nc else 1,
                                release_value=1 if is_nc else 0,
                            )

                bg = lens_color or "#cbd5e1"
                fg = "#0f172a" if bg in ("#cbd5e1", "#f1f5f9", "#ffffff", "#facc15", "#fde047", "#0ed1b2") else "#ffffff"
                current_page.templates.append(
                    TemplateDef(
                        id=_next_tpl_id(current_page.number, "btn"),
                        type="control_button",
                        name="",
                        x=x,
                        y=y,
                        w=w,
                        h=h,
                        z_index=vo,
                        tags=tags,
                        states=[StateCondition(expression="true", label="", fg=fg, bg=bg)],
                        action=action,
                        options={"pixel_style": True, "classic_clean": True, "hide_inline_label": True},
                    )
                )

            elif "Display" in current_section:
                tags = extract_tags(msg_expr)
                for cd in control_defs:
                    for t in extract_tags(cd["address"]):
                        if t not in tags:
                            tags.append(t)
                disp_opts: dict[str, Any] = {"pixel_style": True, "message_display": True}
                if control_defs:
                    disp_opts["controls"] = control_defs
                current_page.templates.append(
                    TemplateDef(
                        id=_next_tpl_id(current_page.number, "disp"),
                        type="indicator",
                        name=f"Display {vo}",
                        x=x,
                        y=y,
                        w=w,
                        h=h,
                        z_index=vo,
                        tags=tags,
                        value_expression=msg_expr or None,
                        states=[StateCondition(expression="true", label="", fg="#f1f5f9", bg="#0f172a")],
                        options=disp_opts,
                    )
                )

            elif "Readout" in current_section:
                tags = extract_tags(value_expr)
                if value2_expr:
                    for t in extract_tags(value2_expr):
                        if t not in tags:
                            tags.append(t)
                for cd in control_defs:
                    for t in extract_tags(cd["address"]):
                        if t not in tags:
                            tags.append(t)
                if target_write_addr and target_write_addr not in tags:
                    tags.append(target_write_addr)
                opts: dict[str, Any] = {
                    "pixel_style": True,
                    "decimals": decimals,
                    "units": units,
                    "fg": fg_color or "#ffffff",
                    "bg": bg_color or "#0f172a",
                }
                if value2_expr:
                    opts["secondary_value_expression"] = value2_expr
                if current_section == "Readout Template(s)":
                    opts["style"] = "panelmate_dual"
                    opts["header_text"] = device_name
                    opts["primary_label"] = ""
                    opts["secondary_label"] = ""
                    if not value_expr:
                        opts["hide_primary"] = True
                    if not value2_expr:
                        opts["hide_secondary"] = True
                if control_defs:
                    opts["controls"] = control_defs
                if target_write_addr:
                    opts["editable"] = True
                    opts["write_address"] = target_write_addr
                elif value_expr and len(tags) == 1 and value_expr.strip().upper() == tags[0].upper():
                    opts["editable"] = True
                current_page.templates.append(
                    TemplateDef(
                        id=_next_tpl_id(current_page.number, "ro"),
                        type="readout",
                        name=device_name,
                        x=x,
                        y=y,
                        w=w,
                        h=h,
                        z_index=vo,
                        tags=tags,
                        value_expression=value_expr or None,
                        options=opts,
                    )
                )

            elif "Bar" in current_section:
                tags = extract_tags(value_expr)
                for cd in control_defs:
                    for t in extract_tags(cd["address"]):
                        if t not in tags:
                            tags.append(t)
                bar_opts: dict[str, Any] = {
                    "pixel_style": True,
                    "min": bar_min if bar_min is not None else 0.0,
                    "max": bar_max if bar_max is not None else 100.0,
                    "units": units,
                    "orientation": "vertical" if h >= w else "horizontal",
                }
                if control_defs:
                    bar_opts["controls"] = control_defs
                current_page.templates.append(
                    TemplateDef(
                        id=_next_tpl_id(current_page.number, "bar"),
                        type="bargraph",
                        name=device_name or f"Bar {vo}",
                        x=x,
                        y=y,
                        w=w,
                        h=h,
                        z_index=vo,
                        tags=tags,
                        value_expression=value_expr or None,
                        options=bar_opts,
                    )
                )

            elif "Indicator" in current_section:
                tags = extract_tags(value_expr)
                for cd in control_defs:
                    for t in extract_tags(cd["address"]):
                        if t not in tags:
                            tags.append(t)
                ind_opts: dict[str, Any] = {"pixel_style": True}
                if control_defs:
                    ind_opts["controls"] = control_defs
                current_page.templates.append(
                    TemplateDef(
                        id=_next_tpl_id(current_page.number, "ind"),
                        type="indicator",
                        name=device_name or f"Indicator {vo}",
                        x=x,
                        y=y,
                        w=w,
                        h=h,
                        z_index=vo,
                        tags=tags,
                        value_expression=value_expr or None,
                        states=[
                            StateCondition(
                                expression="true",
                                label=device_name,
                                fg=fg_color or "#ffffff",
                                bg=bg_color or "#145ad8",
                            )
                        ],
                        options=ind_opts,
                    )
                )
            continue

        idx += 1

    # Pass 3: Associate overlapping static Text Elements with Control Buttons for accessibility/tooltips
    # and sort primitives & templates by Visual Order (z_index)
    ordered_pages = [pages_by_num[k] for k in sorted(pages_by_num.keys())]
    for page in ordered_pages:
        page.primitives.sort(key=lambda p: p.z_index)
        page.templates.sort(key=lambda t: t.z_index)
        text_prims = [p for p in page.primitives if p.type == "text" and p.text.strip()]
        for tpl in page.templates:
            if tpl.type == "control_button" and not tpl.name:
                overlapping = [
                    tp.text.strip()
                    for tp in text_prims
                    if (tpl.x - 4) <= tp.x <= (tpl.x + tpl.w + 4)
                    and (tpl.y - 4) <= tp.y <= (tpl.y + tpl.h + 4)
                ]
                if overlapping:
                    tpl.name = " ".join(overlapping).replace("\n", " ")
                elif tpl.action and tpl.action.type == "GOTO_PAGE" and tpl.action.target_page:
                    tpl.name = tpl.action.target_page.replace("page_", "Page ")
                else:
                    tpl.name = f"Button {tpl.z_index}"

    default_page_id = (
        f"page_{startup_page_num}"
        if startup_page_num is not None and startup_page_num in pages_by_num
        else (ordered_pages[0].id if ordered_pages else "page_0")
    )

    def _normalize_page_reg(raw_reg: str) -> str | None:
        trimmed = raw_reg.strip()
        if not trimmed:
            return None
        norm = normalize_panelmate_expression(trimmed, default_plc)
        tags = extract_tags(norm)
        if tags:
            return tags[0]
        cleaned = norm.strip().upper()
        return cleaned or None

    return ProjectSchema(
        schema_version="1.0",
        metadata=ProjectMetadata(
            name=config_name,
            source="PanelMate Power Pro",
            converted_at=datetime.now(timezone.utc).isoformat(timespec="seconds"),
            default_page_id=default_page_id,
            page_change_to_plc=_normalize_page_reg(raw_page_change_to_plc),
            page_change_from_plc=_normalize_page_reg(raw_page_change_from_plc),
        ),
        messages=messages,
        message_styles=message_styles,
        message_addresses=message_addresses,
        alarms=[],
        pages=ordered_pages,
    )
