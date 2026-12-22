"""Runtime configuration loading for the PanelMate HMI server."""

from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any, Literal

from pydantic import BaseModel, Field


class ServerConfig(BaseModel):
    host: str = "0.0.0.0"
    port: int = 8000


class PollingConfig(BaseModel):
    interval_ms: int = Field(default=200, ge=50, le=10000)
    reconnect_delay_ms: int = Field(default=2000, ge=200, le=60000)


class WatchdogConfig(BaseModel):
    momentary_timeout_ms: int = Field(default=400, ge=150, le=5000)
    check_interval_ms: int = Field(default=50, ge=10, le=500)


class MockDriverConfig(BaseModel):
    simulate_process: bool = True


class DHPlusPLCRoute(BaseModel):
    """Per-PLC route through a ControlLogix 1756-DHRIO bridge or custom CIP path."""

    plc_type: Literal["plc5", "slc500"] = "slc500"
    dhplus_node: str | int | None = None
    dhrio_channel: Literal["a", "b"] | None = None
    dhrio_slot: int | None = None
    dhplus_node_octal: bool | None = None
    path: str | None = None


class Pycomm3DHPlusConfig(BaseModel):
    path: str = "192.168.1.10/bp/3/dhrio-a/2"
    plc_type: Literal["plc5", "slc500"] = "slc500"
    gateway_ip: str | None = None
    dhrio_slot: int = Field(default=3, ge=0, le=16)
    dhrio_channel: Literal["a", "b"] = "a"
    dhplus_nodes_octal: bool = True
    default_plc: str = ""
    plcs: dict[str, DHPlusPLCRoute] = Field(default_factory=dict)
    init_tags: bool = False
    timeout: float = 5.0


class OpcUaDriverConfig(BaseModel):
    endpoint: str = "opc.tcp://192.168.1.20:4840"
    namespace_index: int = 2
    topic_prefix: str = "[TopicName]"
    timeout: float = 5.0


class DriverConfig(BaseModel):
    type: Literal["mock", "pycomm3_dhplus", "opcua"] = "mock"
    mock: MockDriverConfig = Field(default_factory=MockDriverConfig)
    pycomm3_dhplus: Pycomm3DHPlusConfig = Field(default_factory=Pycomm3DHPlusConfig)
    opcua: OpcUaDriverConfig = Field(default_factory=OpcUaDriverConfig)


class RuntimeConfig(BaseModel):
    project_file: str = "sample_project.json"
    database_path: str = "hmi_logs.sqlite3"
    read_only: bool = False
    server: ServerConfig = Field(default_factory=ServerConfig)
    polling: PollingConfig = Field(default_factory=PollingConfig)
    watchdog: WatchdogConfig = Field(default_factory=WatchdogConfig)
    driver: DriverConfig = Field(default_factory=DriverConfig)

    def resolve_path(self, raw_path: str, base_dir: Path) -> Path:
        p = Path(raw_path)
        return p if p.is_absolute() else (base_dir / p).resolve()


def load_config(config_path: str | Path | None = None) -> tuple[RuntimeConfig, Path]:
    """Load RuntimeConfig from config.json with optional environment overrides.

    Returns (config, base_dir) where base_dir is the directory containing config.json.
    """
    env_path = os.environ.get("HMI_CONFIG")
    resolved_path = Path(config_path or env_path or "config.json").resolve()
    base_dir = resolved_path.parent

    data: dict[str, Any] = {}
    if resolved_path.exists():
        with resolved_path.open("r", encoding="utf-8") as fh:
            data = json.load(fh)

    config = RuntimeConfig.model_validate(data)

    # Allow clean environment variable overrides for kiosk / Docker / testing
    if os.environ.get("HMI_DRIVER"):
        config.driver.type = os.environ["HMI_DRIVER"]  # type: ignore[assignment]
    if os.environ.get("HMI_PROJECT"):
        config.project_file = os.environ["HMI_PROJECT"]
    if os.environ.get("HMI_DB"):
        config.database_path = os.environ["HMI_DB"]
    if os.environ.get("HMI_READ_ONLY"):
        config.read_only = os.environ["HMI_READ_ONLY"].strip().lower() in ("1", "true", "yes", "on")

    return config, base_dir
