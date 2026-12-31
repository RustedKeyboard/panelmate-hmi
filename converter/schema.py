"""Transport-agnostic normalized schema for PanelMate HMI project.json files."""

from __future__ import annotations

import re
from typing import Any, Literal

from pydantic import BaseModel, Field, field_validator

# Reject driver-specific OPC topic prefixes ([Topic]) or EtherNet/IP paths (192.168.x.x/bp/...)
_FORBIDDEN_TRANSPORT_RE = re.compile(r"(\[.*\]|ns=\d+;|/bp/|opc\.tcp://|\d+\.\d+\.\d+\.\d+)", re.IGNORECASE)


def _validate_transport_agnostic_address(value: str | None) -> str | None:
    if value is None:
        return None
    if _FORBIDDEN_TRANSPORT_RE.search(value):
        raise ValueError(
            f"PLC address '{value}' contains transport-specific routing or OPC prefix; "
            "project.json must remain transport-agnostic."
        )
    return value.strip()


class ProjectMetadata(BaseModel):
    name: str = "PanelMate HMI Project"
    source: str = "PanelMate Power Pro"
    converted_at: str = ""
    default_page_id: str = "page_1"
    page_change_to_plc: str | None = None
    page_change_from_plc: str | None = None

    @field_validator("page_change_to_plc", "page_change_from_plc")
    @classmethod
    def validate_page_registers(cls, v: str | None) -> str | None:
        return _validate_transport_agnostic_address(v)


class BackgroundPrimitive(BaseModel):
    type: Literal["rect", "line", "text"]
    x: float = 0.0
    y: float = 0.0
    w: float = 0.0
    h: float = 0.0
    x1: float = 0.0
    y1: float = 0.0
    x2: float = 0.0
    y2: float = 0.0
    fill: str = "none"
    stroke: str = "#475569"
    stroke_width: float = 1.0
    stroke_dasharray: str | None = None
    text: str = ""
    color: str = "#e2e8f0"
    bg_color: str | None = None
    font_size: int = 14
    bold: bool = False
    z_index: int = 0


class StateCondition(BaseModel):
    expression: str = "true"
    label: str = ""
    message_id: str | None = None
    fg: str = "#f8fafc"
    bg: str = "#334155"
    blink: bool = False


class WriteAction(BaseModel):
    type: Literal["SET", "RESET", "MOMENTARY", "TOGGLE", "GOTO_PAGE"]
    address: str | None = None
    value: int | float | bool | None = None
    press_value: int | float | bool = 1
    release_value: int | float | bool = 0
    target_page: str | None = None
    confirm: bool = False

    @field_validator("address")
    @classmethod
    def check_address(cls, v: str | None) -> str | None:
        return _validate_transport_agnostic_address(v)


class TemplateDef(BaseModel):
    id: str
    type: Literal["indicator", "readout", "bargraph", "control_button", "alarm_banner"]
    name: str
    x: int = Field(ge=0)
    y: int = Field(ge=0)
    w: int = Field(ge=1)
    h: int = Field(ge=1)
    z_index: int = 0
    tags: list[str] = Field(default_factory=list)
    value_expression: str | None = None
    states: list[StateCondition] = Field(default_factory=list)
    action: WriteAction | None = None
    options: dict[str, Any] = Field(default_factory=dict)

    @field_validator("tags")
    @classmethod
    def check_tags(cls, tags: list[str]) -> list[str]:
        cleaned: list[str] = []
        for t in tags:
            val = _validate_transport_agnostic_address(t)
            if val:
                cleaned.append(val)
        return cleaned


class PageDef(BaseModel):
    id: str
    number: int = 1
    title: str
    layout_mode: Literal["grid", "pixel"] = "grid"
    canvas_width: int = Field(default=640, ge=100, le=4096)
    canvas_height: int = Field(default=464, ge=100, le=4096)
    grid_cols: int = Field(default=12, ge=1, le=32)
    grid_rows: int = Field(default=8, ge=1, le=24)
    background_color: str = "#111827"
    primitives: list[BackgroundPrimitive] = Field(default_factory=list)
    templates: list[TemplateDef] = Field(default_factory=list)


class AlarmDef(BaseModel):
    id: str
    code: int
    priority: Literal["critical", "high", "medium", "low"] = "high"
    expression: str
    message_id: str | None = None
    text: str
    tags: list[str] = Field(default_factory=list)

    @field_validator("tags")
    @classmethod
    def check_tags(cls, tags: list[str]) -> list[str]:
        cleaned: list[str] = []
        for t in tags:
            val = _validate_transport_agnostic_address(t)
            if val:
                cleaned.append(val)
        return cleaned


class ProjectSchema(BaseModel):
    schema_version: str = "1.0"
    metadata: ProjectMetadata = Field(default_factory=ProjectMetadata)
    messages: dict[str, str] = Field(default_factory=dict)
    message_styles: dict[str, dict[str, str]] = Field(default_factory=dict)
    message_addresses: dict[str, str] = Field(default_factory=dict)
    alarms: list[AlarmDef] = Field(default_factory=list)
    pages: list[PageDef] = Field(default_factory=list)

    @field_validator("message_addresses")
    @classmethod
    def check_message_addresses(cls, addrs: dict[str, str]) -> dict[str, str]:
        cleaned: dict[str, str] = {}
        for k, raw in addrs.items():
            val = _validate_transport_agnostic_address(raw)
            if val:
                cleaned[str(k)] = val.upper()
        return cleaned

    def get_page(self, page_id: str) -> PageDef | None:
        for p in self.pages:
            if p.id == page_id:
                return p
        return None

    def resolve_message(self, message_id: str | None, fallback: str = "") -> str:
        if message_id and message_id in self.messages:
            return self.messages[message_id]
        return fallback
