"""Pluggable PLC driver registry and factory."""

from __future__ import annotations

from ..config import DriverConfig
from .base import BaseDriver, PLCDriverError
from .mock_driver import MockDriver
from .opcua_driver import OpcUaDriver
from .pycomm3_dhplus import Pycomm3DHPlusDriver

__all__ = [
    "BaseDriver",
    "PLCDriverError",
    "MockDriver",
    "Pycomm3DHPlusDriver",
    "OpcUaDriver",
    "create_driver",
]


def create_driver(cfg: DriverConfig) -> BaseDriver:
    """Instantiate the configured PLC driver from DriverConfig."""
    if cfg.type == "mock":
        return MockDriver(simulate_process=cfg.mock.simulate_process)

    if cfg.type == "pycomm3_dhplus":
        return Pycomm3DHPlusDriver(
            path=cfg.pycomm3_dhplus.path,
            init_tags=cfg.pycomm3_dhplus.init_tags,
            timeout=cfg.pycomm3_dhplus.timeout,
        )

    if cfg.type == "opcua":
        return OpcUaDriver(
            endpoint=cfg.opcua.endpoint,
            namespace_index=cfg.opcua.namespace_index,
            topic_prefix=cfg.opcua.topic_prefix,
            timeout=cfg.opcua.timeout,
        )

    raise ValueError(f"Unsupported PLC driver type: {cfg.type!r}")
