"""Abstract base interface for pluggable PLC drivers."""

from __future__ import annotations

from abc import ABC, abstractmethod
from typing import Any


class PLCDriverError(Exception):
    """Raised when a PLC communication read or write fails."""


class BaseDriver(ABC):
    """Async PLC communication driver interface.

    All addresses passed to ``read`` and ``write`` are transport-agnostic
    canonical PLC addresses (e.g. ``N7:10``, ``B3:0/1``, ``F8:2``).
    Driver-specific routing paths or OPC UA topic prefixes are applied
    strictly inside the concrete driver implementation.
    """

    driver_name: str = "base"

    def __init__(self, read_only: bool = False) -> None:
        self._connected: bool = False
        self._last_error: str | None = None
        self.read_only: bool = read_only

    @property
    def connected(self) -> bool:
        return self._connected

    @property
    def last_error(self) -> str | None:
        return self._last_error

    @abstractmethod
    async def connect(self) -> None:
        """Establish a connection to the target PLC or gateway."""

    @abstractmethod
    async def disconnect(self) -> None:
        """Cleanly close the PLC connection."""

    @abstractmethod
    async def read(self, addresses: list[str]) -> dict[str, Any]:
        """Read a batch of PLC addresses and return a mapping of address -> value."""

    @abstractmethod
    async def write(self, address: str, value: Any) -> bool:
        """Write a single value to a PLC address. Returns True on success."""

    def get_status(self) -> dict[str, Any]:
        """Return diagnostic metadata about the driver state."""
        return {
            "driver": self.driver_name,
            "connected": self._connected,
            "read_only": self.read_only,
            "last_error": self._last_error,
        }
