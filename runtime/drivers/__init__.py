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


def create_driver(cfg: DriverConfig, read_only: bool = False) -> BaseDriver:
    """Instantiate the configured PLC driver from DriverConfig."""
    if cfg.type == "mock":
        drv: BaseDriver = MockDriver(simulate_process=cfg.mock.simulate_process)
    elif cfg.type == "pycomm3_dhplus":
        dh = cfg.pycomm3_dhplus
        drv = Pycomm3DHPlusDriver(
            path=dh.path,
            plc_type=dh.plc_type,
            gateway_ip=dh.gateway_ip,
            dhrio_slot=dh.dhrio_slot,
            dhrio_channel=dh.dhrio_channel,
            dhplus_nodes_octal=dh.dhplus_nodes_octal,
            default_plc=dh.default_plc,
            plcs={k: v.model_dump() for k, v in dh.plcs.items()},
            init_tags=dh.init_tags,
            timeout=dh.timeout,
            read_only=read_only,
        )
    elif cfg.type == "opcua":
        drv = OpcUaDriver(
            endpoint=cfg.opcua.endpoint,
            namespace_index=cfg.opcua.namespace_index,
            topic_prefix=cfg.opcua.topic_prefix,
            timeout=cfg.opcua.timeout,
        )
    else:
        raise ValueError(f"Unsupported PLC driver type: {cfg.type!r}")

    drv.read_only = read_only
    return drv
