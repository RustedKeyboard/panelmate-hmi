"""Fail-safe Momentary Pushbutton Watchdog to prevent stuck PLC bits."""

from __future__ import annotations

import asyncio
import contextlib
import time
from dataclasses import dataclass
from typing import Any, Awaitable, Callable

from ..drivers.base import BaseDriver, PLCDriverError
from .logger import HMILogger


@dataclass
class MomentaryHold:
    client_id: str
    address: str
    page_id: str | None
    template_id: str | None
    press_value: Any
    release_value: Any
    started_at: float
    last_heartbeat: float


class MomentaryWatchdog:
    """Guards MOMENTARY pushbutton PLC writes with a strict heartbeat timeout.

    Frontend clients send a heartbeat every 150ms while a momentary button is
    held. If no heartbeat is received within ``timeout_ms`` (default 400ms), or
    if the client's WebSocket disconnects, this watchdog immediately writes
    ``release_value`` (default 0) to the PLC to prevent stuck actuator bits.
    """

    def __init__(
        self,
        driver: BaseDriver,
        logger: HMILogger,
        timeout_ms: int = 400,
        check_interval_ms: int = 50,
        on_force_release: Callable[[str, str, str], Awaitable[None]] | None = None,
    ) -> None:
        self.driver = driver
        self.logger = logger
        self.timeout_s = timeout_ms / 1000.0
        self.check_interval_s = check_interval_ms / 1000.0
        self.on_force_release = on_force_release

        # Keyed by (client_id, address)
        self._holds: dict[tuple[str, str], MomentaryHold] = {}
        self._lock = asyncio.Lock()
        self._task: asyncio.Task[None] | None = None
        self._running = False

    def start(self) -> None:
        if not self._running:
            self._running = True
            self._task = asyncio.create_task(self._watch_loop(), name="momentary-watchdog")

    async def stop(self) -> None:
        self._running = False
        if self._task is not None:
            self._task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await self._task
            self._task = None
        # Fail-safe: release every active hold on server shutdown
        await self.release_all(reason="server_shutdown")

    async def press(
        self,
        client_id: str,
        address: str,
        press_value: Any = 1,
        release_value: Any = 0,
        page_id: str | None = None,
        template_id: str | None = None,
    ) -> bool:
        """Start holding a momentary PLC bit and write press_value immediately."""
        norm_addr = address.strip().upper()
        now = time.monotonic()
        hold = MomentaryHold(
            client_id=client_id,
            address=norm_addr,
            page_id=page_id,
            template_id=template_id,
            press_value=press_value,
            release_value=release_value,
            started_at=now,
            last_heartbeat=now,
        )
        try:
            ok = await self.driver.write(norm_addr, press_value)
        except PLCDriverError as exc:
            await self.logger.log_operator_action(
                client_id, page_id, template_id, "MOMENTARY_PRESS", norm_addr, press_value, False, str(exc)
            )
            return False

        if ok:
            async with self._lock:
                self._holds[(client_id, norm_addr)] = hold
        await self.logger.log_operator_action(
            client_id, page_id, template_id, "MOMENTARY_PRESS", norm_addr, press_value, ok, "hold_started"
        )
        return ok

    async def heartbeat(self, client_id: str, address: str) -> bool:
        """Refresh the heartbeat timestamp for an active momentary hold."""
        norm_addr = address.strip().upper()
        async with self._lock:
            hold = self._holds.get((client_id, norm_addr))
            if hold is None:
                return False
            hold.last_heartbeat = time.monotonic()
            return True

    async def release(
        self,
        client_id: str,
        address: str,
        reason: str = "operator_release",
    ) -> bool:
        """Release a momentary hold and write release_value (0) to the PLC."""
        norm_addr = address.strip().upper()
        async with self._lock:
            hold = self._holds.pop((client_id, norm_addr), None)

        release_val = hold.release_value if hold else 0
        page_id = hold.page_id if hold else None
        template_id = hold.template_id if hold else None

        ok = False
        detail = reason
        try:
            ok = await self.driver.write(norm_addr, release_val)
        except PLCDriverError as exc:
            detail = f"{reason}: {exc}"

        await self.logger.log_operator_action(
            client_id,
            page_id,
            template_id,
            "MOMENTARY_RELEASE",
            norm_addr,
            release_val,
            ok,
            detail,
        )
        return ok

    async def release_client(self, client_id: str, reason: str = "ws_disconnect") -> int:
        """Immediately release all momentary holds owned by a disconnected client."""
        async with self._lock:
            client_keys = [key for key in self._holds if key[0] == client_id]
            holds = [self._holds.pop(key) for key in client_keys]

        for hold in holds:
            ok = False
            detail = reason
            try:
                ok = await self.driver.write(hold.address, hold.release_value)
            except PLCDriverError as exc:
                detail = f"{reason}: {exc}"
            await self.logger.log_operator_action(
                hold.client_id,
                hold.page_id,
                hold.template_id,
                "MOMENTARY_WATCHDOG_RELEASE",
                hold.address,
                hold.release_value,
                ok,
                detail,
            )
        return len(holds)

    async def release_all(self, reason: str = "safety_reset") -> int:
        async with self._lock:
            holds = list(self._holds.values())
            self._holds.clear()

        for hold in holds:
            with contextlib.suppress(Exception):
                await self.driver.write(hold.address, hold.release_value)
            await self.logger.log_operator_action(
                hold.client_id,
                hold.page_id,
                hold.template_id,
                "MOMENTARY_WATCHDOG_RELEASE",
                hold.address,
                hold.release_value,
                True,
                reason,
            )
        return len(holds)

    async def active_holds(self) -> list[dict[str, Any]]:
        async with self._lock:
            now = time.monotonic()
            return [
                {
                    "client_id": h.client_id,
                    "address": h.address,
                    "age_ms": int((now - h.started_at) * 1000),
                    "since_heartbeat_ms": int((now - h.last_heartbeat) * 1000),
                }
                for h in self._holds.values()
            ]

    async def _watch_loop(self) -> None:
        while self._running:
            await asyncio.sleep(self.check_interval_s)
            await self.check_timeouts()

    async def check_timeouts(self) -> list[str]:
        """Inspect all active holds and immediately zero out any that missed heartbeat."""
        now = time.monotonic()
        expired: list[MomentaryHold] = []
        async with self._lock:
            for key, hold in list(self._holds.items()):
                if (now - hold.last_heartbeat) > self.timeout_s:
                    expired.append(self._holds.pop(key))

        released_addrs: list[str] = []
        for hold in expired:
            elapsed_ms = int((now - hold.last_heartbeat) * 1000)
            ok = False
            detail = f"heartbeat_timeout_{elapsed_ms}ms"
            try:
                ok = await self.driver.write(hold.address, hold.release_value)
            except PLCDriverError as exc:
                detail = f"{detail}: {exc}"

            released_addrs.append(hold.address)
            await self.logger.log_operator_action(
                hold.client_id,
                hold.page_id,
                hold.template_id,
                "MOMENTARY_WATCHDOG_TIMEOUT",
                hold.address,
                hold.release_value,
                ok,
                detail,
            )
            if self.on_force_release is not None:
                with contextlib.suppress(Exception):
                    await self.on_force_release(hold.client_id, hold.address, detail)

        return released_addrs
