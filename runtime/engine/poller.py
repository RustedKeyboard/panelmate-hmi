"""Demand-based PLC polling engine with tag deduplication and global alarm evaluation."""

from __future__ import annotations

import asyncio
import contextlib
from dataclasses import dataclass, field
from datetime import datetime, timezone
from typing import Any, Awaitable, Callable

from converter.schema import PageDef, ProjectSchema

from ..drivers.base import BaseDriver, PLCDriverError
from .evaluator import ExpressionError, evaluate_expression, evaluate_states, extract_tags
from .logger import HMILogger


def _utc_now() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="milliseconds")


@dataclass
class ClientSubscription:
    client_id: str
    page_id: str
    send_callback: Callable[[dict[str, Any]], Awaitable[None]]


@dataclass
class ActiveAlarmState:
    alarm_id: str
    code: int
    priority: str
    text: str
    active: bool = False
    acknowledged: bool = False
    activated_at: str | None = None
    acknowledged_at: str | None = None
    acknowledged_by: str | None = None


class DemandPoller:
    """Polls only the PLC addresses needed by currently viewed page(s) + global alarms.

    Deduplicates tag reads across all connected WebSocket clients so multiple
    HMIs viewing overlapping pages never issue redundant PLC requests.
    """

    def __init__(
        self,
        project: ProjectSchema,
        driver: BaseDriver,
        logger: HMILogger,
        poll_interval_ms: int = 200,
        reconnect_delay_ms: int = 2000,
    ) -> None:
        self.project = project
        self.driver = driver
        self.logger = logger
        self.poll_interval_s = poll_interval_ms / 1000.0
        self.reconnect_delay_s = reconnect_delay_ms / 1000.0

        self._clients: dict[str, ClientSubscription] = {}
        self._clients_lock = asyncio.Lock()

        # Pre-compute tag sets per page and for global alarms
        self._page_tags: dict[str, set[str]] = {}
        self._alarm_tags: set[str] = set()
        self._build_tag_index()

        # Runtime state caches
        self.latest_values: dict[str, Any] = {}
        self.last_polled_tags: list[str] = []
        self.comms_ok: bool = False
        self.comms_reason: str = "Initializing PLC connection..."
        self._prev_comms_ok: bool | None = None

        self._alarm_states: dict[str, ActiveAlarmState] = {
            alarm.id: ActiveAlarmState(
                alarm_id=alarm.id,
                code=alarm.code,
                priority=alarm.priority,
                text=project.resolve_message(alarm.message_id, alarm.text),
            )
            for alarm in project.alarms
        }

        self._task: asyncio.Task[None] | None = None
        self._running = False
        self._last_reconnect_attempt: float = 0.0

    def _build_tag_index(self) -> None:
        self._page_tags.clear()
        self._alarm_tags.clear()

        for alarm in self.project.alarms:
            for t in alarm.tags:
                self._alarm_tags.add(t.upper())
            for t in extract_tags(alarm.expression):
                self._alarm_tags.add(t.upper())

        for page in self.project.pages:
            tags: set[str] = set()
            for tpl in page.templates:
                for t in tpl.tags:
                    tags.add(t.upper())
                if tpl.value_expression:
                    for t in extract_tags(tpl.value_expression):
                        tags.add(t.upper())
                sec_expr = tpl.options.get("secondary_value_expression")
                if isinstance(sec_expr, str) and sec_expr:
                    for t in extract_tags(sec_expr):
                        tags.add(t.upper())
                for st in tpl.states:
                    for t in extract_tags(st.expression):
                        tags.add(t.upper())
                if tpl.action and tpl.action.address:
                    tags.add(tpl.action.address.upper())
            self._page_tags[page.id] = tags

    def get_page_tags(self, page_id: str) -> set[str]:
        return set(self._page_tags.get(page_id, set()))

    def get_global_alarm_tags(self) -> set[str]:
        return set(self._alarm_tags)

    async def compute_demand_tags(self) -> list[str]:
        """Compute deduplicated sorted list of tags required right now."""
        async with self._clients_lock:
            viewed_pages = {sub.page_id for sub in self._clients.values()}

        demand: set[str] = set(self._alarm_tags)
        for page_id in viewed_pages:
            demand.update(self._page_tags.get(page_id, set()))
        return sorted(demand)

    async def register_client(
        self,
        client_id: str,
        page_id: str,
        send_callback: Callable[[dict[str, Any]], Awaitable[None]],
    ) -> None:
        valid_page = page_id if self.project.get_page(page_id) else self._default_page_id()
        async with self._clients_lock:
            self._clients[client_id] = ClientSubscription(
                client_id=client_id,
                page_id=valid_page,
                send_callback=send_callback,
            )

    async def set_client_page(self, client_id: str, page_id: str) -> str:
        valid_page = page_id if self.project.get_page(page_id) else self._default_page_id()
        async with self._clients_lock:
            if client_id in self._clients:
                self._clients[client_id].page_id = valid_page
        return valid_page

    async def unregister_client(self, client_id: str) -> None:
        async with self._clients_lock:
            self._clients.pop(client_id, None)

    def _default_page_id(self) -> str:
        if self.project.metadata.default_page_id and self.project.get_page(
            self.project.metadata.default_page_id
        ):
            return self.project.metadata.default_page_id
        return self.project.pages[0].id if self.project.pages else ""

    def start(self) -> None:
        if not self._running:
            self._running = True
            self._task = asyncio.create_task(self._poll_loop(), name="demand-poller")

    async def stop(self) -> None:
        self._running = False
        if self._task is not None:
            self._task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await self._task
            self._task = None

    async def acknowledge_alarm(self, alarm_id: str | None, client_id: str) -> int:
        """Acknowledge one alarm (or all active alarms when alarm_id is None)."""
        count = 0
        now = _utc_now()
        targets = (
            [self._alarm_states[alarm_id]]
            if alarm_id and alarm_id in self._alarm_states
            else list(self._alarm_states.values())
        )
        for st in targets:
            if st.active and not st.acknowledged:
                st.acknowledged = True
                st.acknowledged_at = now
                st.acknowledged_by = client_id
                count += 1
                await self.logger.log_alarm(
                    st.alarm_id, st.code, st.priority, st.text, "ACKNOWLEDGED", client_id
                )
        return count

    def get_active_alarms_payload(self) -> list[dict[str, Any]]:
        priority_order = {"critical": 0, "high": 1, "medium": 2, "low": 3}
        active = [
            {
                "id": st.alarm_id,
                "code": st.code,
                "priority": st.priority,
                "text": st.text,
                "active": st.active,
                "acknowledged": st.acknowledged,
                "activated_at": st.activated_at,
                "acknowledged_at": st.acknowledged_at,
            }
            for st in self._alarm_states.values()
            if st.active
        ]
        active.sort(key=lambda a: (priority_order.get(a["priority"], 9), a["code"]))
        return active

    async def _evaluate_global_alarms(self, tag_values: dict[str, Any]) -> None:
        now = _utc_now()
        for alarm in self.project.alarms:
            st = self._alarm_states[alarm.id]
            try:
                is_active = bool(evaluate_expression(alarm.expression, tag_values))
            except ExpressionError:
                is_active = False

            if is_active and not st.active:
                st.active = True
                st.acknowledged = False
                st.activated_at = now
                st.acknowledged_at = None
                st.acknowledged_by = None
                await self.logger.log_alarm(
                    st.alarm_id, st.code, st.priority, st.text, "ACTIVE"
                )
            elif not is_active and st.active:
                st.active = False
                st.acknowledged = False
                await self.logger.log_alarm(
                    st.alarm_id, st.code, st.priority, st.text, "CLEARED"
                )

    def evaluate_page_snapshot(self, page_id: str) -> dict[str, Any]:
        """Build an evaluated UI update payload for a specific HMI page."""
        page: PageDef | None = self.project.get_page(page_id)
        templates_out: dict[str, dict[str, Any]] = {}

        if page is not None:
            for tpl in page.templates:
                raw_states = [s.model_dump() for s in tpl.states]
                matched_state = evaluate_states(
                    raw_states, self.latest_values, self.project.messages
                )
                value: Any = None
                if tpl.value_expression:
                    try:
                        value = evaluate_expression(tpl.value_expression, self.latest_values)
                    except ExpressionError:
                        value = None
                elif tpl.tags:
                    value = self.latest_values.get(tpl.tags[0].upper())

                secondary_value: Any = None
                sec_expr = tpl.options.get("secondary_value_expression")
                if isinstance(sec_expr, str) and sec_expr:
                    try:
                        secondary_value = evaluate_expression(sec_expr, self.latest_values)
                    except ExpressionError:
                        secondary_value = None

                if tpl.options.get("message_display") and value is not None:
                    try:
                        msg_key = str(int(value))
                    except (TypeError, ValueError):
                        msg_key = ""
                    if msg_key and msg_key in self.project.messages:
                        style = self.project.message_styles.get(msg_key, {})
                        expr_source = (tpl.value_expression or "").strip() or None
                        source_plc_addr = expr_source or (tpl.tags[0] if tpl.tags else None)
                        custom_plc_addr = (self.project.message_addresses.get(msg_key) or "").strip() or None
                        matched_state = {
                            "index": 0,
                            "label": self.project.messages[msg_key],
                            "message_id": msg_key,
                            "plc_address": custom_plc_addr or source_plc_addr,
                            "source_plc_address": source_plc_addr,
                            "fg": style.get("fg", "#f1f5f9"),
                            "bg": style.get("bg", "#0f172a"),
                            "blink": False,
                            "expression": tpl.value_expression or "",
                        }

                templates_out[tpl.id] = {
                    "state": matched_state,
                    "value": value,
                    "secondary_value": secondary_value,
                }

        page_tag_subset = {
            t: self.latest_values[t]
            for t in self._page_tags.get(page_id, set())
            if t in self.latest_values
        }

        return {
            "type": "state_update",
            "timestamp": _utc_now(),
            "page_id": page_id,
            "comms": {
                "connected": self.comms_ok,
                "driver": self.driver.driver_name,
                "reason": self.comms_reason,
            },
            "polled_tag_count": len(self.last_polled_tags),
            "templates": templates_out,
            "tags": page_tag_subset,
            "alarms": self.get_active_alarms_payload(),
        }

    async def poll_once(self) -> None:
        """Execute a single demand-based PLC scan, alarm evaluation, and client broadcast."""
        loop = asyncio.get_running_loop()
        if not self.driver.connected:
            now = loop.time()
            if (now - self._last_reconnect_attempt) >= self.reconnect_delay_s:
                self._last_reconnect_attempt = now
                try:
                    await self.driver.connect()
                except PLCDriverError as exc:
                    await self._record_comms_state(False, str(exc))
                    await self._broadcast_all()
                    return
                except Exception as exc:
                    await self._record_comms_state(False, str(exc))
                    await self._broadcast_all()
                    return

        if not self.driver.connected:
            reason = self.driver.last_error or f"PLC driver '{self.driver.driver_name}' disconnected"
            await self._record_comms_state(False, reason)
            await self._broadcast_all()
            return

        demand_tags = await self.compute_demand_tags()
        self.last_polled_tags = demand_tags

        try:
            values = await self.driver.read(demand_tags) if demand_tags else {}
        except PLCDriverError as exc:
            await self._record_comms_state(False, str(exc))
            await self._broadcast_all()
            return
        except Exception as exc:
            await self._record_comms_state(False, f"Unexpected PLC read error: {exc}")
            await self._broadcast_all()
            return

        # Normalize tag keys to uppercase
        for k, v in values.items():
            self.latest_values[k.upper()] = v

        await self._record_comms_state(True, "OK")
        await self._evaluate_global_alarms(self.latest_values)
        await self._broadcast_all()

    async def _record_comms_state(self, connected: bool, reason: str) -> None:
        self.comms_ok = connected
        self.comms_reason = reason
        if self._prev_comms_ok is None or self._prev_comms_ok != connected:
            self._prev_comms_ok = connected
            event = "CONNECTED" if connected else "DISCONNECTED"
            await self.logger.log_comms_event(self.driver.driver_name, event, reason)

    async def _broadcast_all(self) -> None:
        async with self._clients_lock:
            subs = list(self._clients.values())

        if not subs:
            return

        # Cache evaluated snapshot per distinct viewed page so 10 clients on page_1 share 1 render pass
        snapshots: dict[str, dict[str, Any]] = {}
        dead_clients: list[str] = []

        for sub in subs:
            if sub.page_id not in snapshots:
                snapshots[sub.page_id] = self.evaluate_page_snapshot(sub.page_id)
            try:
                await sub.send_callback(snapshots[sub.page_id])
            except Exception:
                dead_clients.append(sub.client_id)

        if dead_clients:
            async with self._clients_lock:
                for cid in dead_clients:
                    self._clients.pop(cid, None)

    async def _poll_loop(self) -> None:
        while self._running:
            start = asyncio.get_running_loop().time()
            try:
                await self.poll_once()
            except asyncio.CancelledError:
                raise
            except Exception as exc:
                await self._record_comms_state(False, f"Poller loop error: {exc}")
            elapsed = asyncio.get_running_loop().time() - start
            sleep_for = max(0.02, self.poll_interval_s - elapsed)
            await asyncio.sleep(sleep_for)
