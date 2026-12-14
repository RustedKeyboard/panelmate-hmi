"""Allen-Bradley PLC-5 / SLC 500 driver via pycomm3 SLCDriver over EtherNet/IP -> DH+."""

from __future__ import annotations

import asyncio
from concurrent.futures import ThreadPoolExecutor
from typing import Any

from .base import BaseDriver, PLCDriverError

try:
    from pycomm3 import SLCDriver
except ImportError:  # pragma: no cover - optional runtime dependency fallback
    SLCDriver = None  # type: ignore[assignment,misc]


class Pycomm3DHPlusDriver(BaseDriver):
    """Communicates with PLC-5 and SLC 500 processors over EtherNet/IP routed
    through a 1756-DHRIO bridge or standalone gateway using pycomm3's SLCDriver.

    Example path: ``192.168.1.10/bp/3/a/12``
      - ``192.168.1.10``: ControlLogix ENBT/EN2T IP address
      - ``bp/3``: Backplane, slot 3 (1756-DHRIO module)
      - ``a/12``: DH+ Channel A, octal node 12

    All blocking pycomm3 I/O executes on a dedicated single-thread executor so
    the FastAPI/asyncio event loop is never blocked and CIP requests are
    cleanly serialized.
    """

    driver_name = "pycomm3_dhplus"

    def __init__(
        self,
        path: str,
        init_tags: bool = False,
        timeout: float = 5.0,
        slc_driver_cls: Any | None = None,
    ) -> None:
        super().__init__()
        self.path = path
        self.init_tags = init_tags
        self.timeout = timeout
        self._slc_driver_cls = slc_driver_cls or SLCDriver
        self._plc: Any | None = None
        self._executor = ThreadPoolExecutor(max_workers=1, thread_name_prefix="pycomm3-dhp")

    def _ensure_driver_class(self) -> Any:
        if self._slc_driver_cls is None:
            raise PLCDriverError(
                "pycomm3 is not installed. Install with: pip install pycomm3"
            )
        return self._slc_driver_cls

    def _connect_sync(self) -> None:
        cls = self._ensure_driver_class()
        self._close_sync()
        plc = cls(self.path, init_tags=self.init_tags)
        if hasattr(plc, "_cfg") and isinstance(plc._cfg, dict):
            plc._cfg["socket_timeout"] = self.timeout
        opened = plc.open()
        if not opened:
            raise PLCDriverError(f"Failed to open SLCDriver connection to '{self.path}'")
        self._plc = plc

    def _close_sync(self) -> None:
        if self._plc is not None:
            try:
                self._plc.close()
            except Exception:
                pass
            finally:
                self._plc = None

    def _read_sync(self, addresses: list[str]) -> dict[str, Any]:
        if self._plc is None:
            raise PLCDriverError("SLCDriver is not connected")
        if not addresses:
            return {}

        raw = self._plc.read(*addresses)
        tags = raw if isinstance(raw, list) else [raw]

        if len(tags) != len(addresses):
            raise PLCDriverError(
                f"Expected {len(addresses)} tag results from pycomm3, got {len(tags)}"
            )

        results: dict[str, Any] = {}
        errors: list[str] = []
        for addr, tag in zip(addresses, tags):
            err = getattr(tag, "error", None)
            if err:
                errors.append(f"{addr}: {err}")
            else:
                results[addr] = getattr(tag, "value", None)

        if errors:
            raise PLCDriverError("PLC read errors: " + "; ".join(errors))
        return results

    def _write_sync(self, address: str, value: Any) -> bool:
        if self._plc is None:
            raise PLCDriverError("SLCDriver is not connected")
        result = self._plc.write((address, value))
        tag = result[0] if isinstance(result, list) else result
        err = getattr(tag, "error", None)
        if err:
            raise PLCDriverError(f"PLC write failed for {address}: {err}")
        return True

    async def connect(self) -> None:
        loop = asyncio.get_running_loop()
        try:
            await loop.run_in_executor(self._executor, self._connect_sync)
            self._connected = True
            self._last_error = None
        except Exception as exc:
            self._connected = False
            self._last_error = str(exc)
            raise PLCDriverError(f"DH+ connect error ({self.path}): {exc}") from exc

    async def disconnect(self) -> None:
        loop = asyncio.get_running_loop()
        try:
            await loop.run_in_executor(self._executor, self._close_sync)
        finally:
            self._connected = False

    async def read(self, addresses: list[str]) -> dict[str, Any]:
        if not self._connected:
            raise PLCDriverError(f"Driver not connected to {self.path}")
        loop = asyncio.get_running_loop()
        try:
            return await loop.run_in_executor(self._executor, self._read_sync, list(addresses))
        except Exception as exc:
            self._connected = False
            self._last_error = str(exc)
            raise PLCDriverError(f"DH+ read error: {exc}") from exc

    async def write(self, address: str, value: Any) -> bool:
        if not self._connected:
            raise PLCDriverError(f"Driver not connected to {self.path}")
        loop = asyncio.get_running_loop()
        try:
            return await loop.run_in_executor(self._executor, self._write_sync, address, value)
        except Exception as exc:
            self._connected = False
            self._last_error = str(exc)
            raise PLCDriverError(f"DH+ write error ({address}): {exc}") from exc

    def get_status(self) -> dict[str, Any]:
        status = super().get_status()
        status["path"] = self.path
        return status
