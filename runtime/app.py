"""FastAPI + WebSocket Shop-Floor HMI Backend Server."""

from __future__ import annotations

import json
import uuid
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Any

from fastapi import FastAPI, HTTPException, WebSocket, WebSocketDisconnect
from fastapi.responses import FileResponse
from fastapi.staticfiles import StaticFiles
from pydantic import BaseModel

from converter.schema import ProjectSchema, TemplateDef, WriteAction

from .config import RuntimeConfig, load_config
from .drivers import BaseDriver, MockDriver, PLCDriverError, create_driver
from .engine import DemandPoller, HMILogger, MomentaryWatchdog

STATIC_DIR = Path(__file__).resolve().parent / "static"


class MockFaultRequest(BaseModel):
    disconnected: bool
    reason: str = "Simulated PLC link loss"


class MockWriteRequest(BaseModel):
    address: str
    value: int | float | bool


class HMIRuntimeContext:
    """Holds initialized runtime services for the FastAPI application."""

    def __init__(
        self,
        config: RuntimeConfig,
        project: ProjectSchema,
        driver: BaseDriver,
        logger: HMILogger,
        poller: DemandPoller,
        watchdog: MomentaryWatchdog,
    ) -> None:
        self.config = config
        self.project = project
        self.driver = driver
        self.logger = logger
        self.poller = poller
        self.watchdog = watchdog
        self.client_sockets: dict[str, WebSocket] = {}

    def find_template(self, page_id: str | None, template_id: str | None) -> TemplateDef | None:
        if not template_id:
            return None
        if page_id:
            page = self.project.get_page(page_id)
            if page:
                for tpl in page.templates:
                    if tpl.id == template_id:
                        return tpl
        for page in self.project.pages:
            for tpl in page.templates:
                if tpl.id == template_id:
                    return tpl
        return None


def _load_project(project_path: Path) -> ProjectSchema:
    if not project_path.exists():
        raise FileNotFoundError(f"HMI project file not found: {project_path}")
    with project_path.open("r", encoding="utf-8") as fh:
        raw = json.load(fh)
    return ProjectSchema.model_validate(raw)


def create_app(
    config_path: str | Path | None = None,
    driver_override: BaseDriver | None = None,
) -> FastAPI:
    """Create and configure the FastAPI HMI server instance."""

    @asynccontextmanager
    async def lifespan(app: FastAPI):
        cfg, base_dir = load_config(config_path)
        project_path = cfg.resolve_path(cfg.project_file, base_dir)
        db_path = cfg.resolve_path(cfg.database_path, base_dir)

        project = _load_project(project_path)
        logger = HMILogger(db_path)
        logger.initialize()

        driver = (
            driver_override
            if driver_override is not None
            else create_driver(cfg.driver, read_only=cfg.read_only)
        )
        driver.read_only = cfg.read_only
        try:
            await driver.connect()
        except PLCDriverError as exc:
            await logger.log_comms_event(driver.driver_name, "CONNECT_FAILED", str(exc))

        poller = DemandPoller(
            project=project,
            driver=driver,
            logger=logger,
            poll_interval_ms=cfg.polling.interval_ms,
            reconnect_delay_ms=cfg.polling.reconnect_delay_ms,
        )

        ctx_holder: dict[str, HMIRuntimeContext] = {}

        async def _notify_force_release(client_id: str, address: str, detail: str) -> None:
            ctx = ctx_holder.get("ctx")
            if ctx is None:
                return
            ws = ctx.client_sockets.get(client_id)
            if ws is not None:
                try:
                    await ws.send_json(
                        {
                            "type": "watchdog_release",
                            "address": address,
                            "detail": detail,
                        }
                    )
                except Exception:
                    pass

        watchdog = MomentaryWatchdog(
            driver=driver,
            logger=logger,
            timeout_ms=cfg.watchdog.momentary_timeout_ms,
            check_interval_ms=cfg.watchdog.check_interval_ms,
            on_force_release=_notify_force_release,
        )

        ctx = HMIRuntimeContext(
            config=cfg,
            project=project,
            driver=driver,
            logger=logger,
            poller=poller,
            watchdog=watchdog,
        )
        ctx_holder["ctx"] = ctx
        app.state.hmi = ctx

        # Initial scan before serving so first WebSocket clients receive fresh values immediately
        await poller.poll_once()
        poller.start()
        watchdog.start()

        try:
            yield
        finally:
            await watchdog.stop()
            await poller.stop()
            await driver.disconnect()
            logger.close()

    app = FastAPI(
        title="PanelMate Open HMI Runtime",
        version="0.3.7",
        description="Accessible shop-floor HMI runtime emulating PanelMate Power Pro configurations.",
        lifespan=lifespan,
    )

    if STATIC_DIR.exists():
        app.mount("/static", StaticFiles(directory=str(STATIC_DIR)), name="static")

    @app.get("/", include_in_schema=False)
    async def index() -> FileResponse:
        return FileResponse(STATIC_DIR / "index.html")

    @app.get("/api/project")
    async def get_project() -> dict[str, Any]:
        ctx: HMIRuntimeContext = app.state.hmi
        return ctx.project.model_dump()

    async def _apply_project_py(ctx: HMIRuntimeContext, project: ProjectSchema, create_backup: bool) -> None:
        from .engine.evaluator import extract_tags
        from .engine.poller import ActiveAlarmState

        if not project.pages:
            raise HTTPException(status_code=400, detail="Project must contain at least one page.")
        for alarm in project.alarms:
            seen: list[str] = []
            for raw in list(alarm.tags) + list(extract_tags(alarm.expression)):
                up = raw.strip().upper()
                if up and up not in seen:
                    seen.append(up)
            alarm.tags = seen
        for page in project.pages:
            for tpl in page.templates:
                seen = []
                for raw in list(tpl.tags):
                    up = raw.strip().upper()
                    if up and up not in seen:
                        seen.append(up)
                if tpl.value_expression:
                    for raw in extract_tags(tpl.value_expression):
                        up = raw.strip().upper()
                        if up and up not in seen:
                            seen.append(up)
                sec = (tpl.options or {}).get("secondary_value_expression")
                if isinstance(sec, str) and sec:
                    for raw in extract_tags(sec):
                        up = raw.strip().upper()
                        if up and up not in seen:
                            seen.append(up)
                for st in tpl.states:
                    for raw in extract_tags(st.expression):
                        up = raw.strip().upper()
                        if up and up not in seen:
                            seen.append(up)
                for ctrl in (tpl.options or {}).get("controls") or []:
                    if isinstance(ctrl, dict) and isinstance(ctrl.get("address"), str):
                        for raw in extract_tags(ctrl["address"]):
                            up = raw.strip().upper()
                            if up and up not in seen:
                                seen.append(up)
                if tpl.action and tpl.action.address and tpl.action.type.upper() == "TOGGLE":
                    up = tpl.action.address.strip().upper()
                    if up and up not in seen:
                        seen.append(up)
                tpl.tags = seen

        proj_path = Path(ctx.config.project_file)
        if not proj_path.is_absolute():
            proj_path = Path.cwd() / proj_path
        bak_path = proj_path.parent / "project.backup.json"
        if create_backup and proj_path.exists():
            bak_path.write_text(proj_path.read_text(encoding="utf-8"), encoding="utf-8")
        proj_path.write_text(json.dumps(project.model_dump(), indent=2), encoding="utf-8")

        ctx.project = project
        ctx.poller.project = project
        ctx.poller._build_tag_index()
        ctx.poller._alarm_states = {
            alarm.id: ActiveAlarmState(
                alarm_id=alarm.id,
                code=alarm.code,
                priority=alarm.priority,
                text=project.resolve_message(alarm.message_id, alarm.text),
            )
            for alarm in project.alarms
        }
        for ws in list(ctx.client_sockets.values()):
            try:
                await ws.send_json({"type": "project_reload"})
            except Exception:
                pass

    @app.post("/api/project")
    async def save_project(payload: dict[str, Any]) -> dict[str, Any]:
        ctx: HMIRuntimeContext = app.state.hmi
        try:
            project = ProjectSchema.model_validate(payload)
        except Exception as exc:
            raise HTTPException(status_code=400, detail=str(exc)) from exc
        await _apply_project_py(ctx, project, create_backup=True)
        return {
            "ok": True,
            "has_project_backup": True,
            "pages": len(project.pages),
            "alarms": len(project.alarms),
            "messages": len(project.messages),
        }

    @app.post("/api/project/restore-backup")
    async def restore_project_backup() -> dict[str, Any]:
        ctx: HMIRuntimeContext = app.state.hmi
        proj_path = Path(ctx.config.project_file)
        if not proj_path.is_absolute():
            proj_path = Path.cwd() / proj_path
        bak_path = proj_path.parent / "project.backup.json"
        if not bak_path.exists():
            raise HTTPException(status_code=404, detail="No project backup found.")
        try:
            raw = json.loads(bak_path.read_text(encoding="utf-8"))
            project = ProjectSchema.model_validate(raw)
        except Exception as exc:
            raise HTTPException(status_code=500, detail=str(exc)) from exc
        await _apply_project_py(ctx, project, create_backup=False)
        return {"ok": True, "has_project_backup": bak_path.exists()}

    @app.get("/api/health")
    async def get_health() -> dict[str, Any]:
        ctx: HMIRuntimeContext = app.state.hmi
        return {
            "status": "ok" if ctx.poller.comms_ok else "degraded",
            "driver": ctx.driver.get_status(),
            "read_only": ctx.config.read_only,
            "comms_ok": ctx.poller.comms_ok,
            "comms_reason": ctx.poller.comms_reason,
            "connected_clients": len(ctx.client_sockets),
            "polled_tags": ctx.poller.last_polled_tags,
            "active_alarms": len(ctx.poller.get_active_alarms_payload()),
            "active_momentary_holds": await ctx.watchdog.active_holds(),
            "watchdog_timeout_ms": ctx.config.watchdog.momentary_timeout_ms,
        }

    @app.get("/api/logs/alarms")
    async def get_alarm_logs(limit: int = 50) -> list[dict[str, Any]]:
        ctx: HMIRuntimeContext = app.state.hmi
        return await ctx.logger.get_alarm_history(limit=max(1, min(limit, 500)))

    @app.get("/api/logs/comms")
    async def get_comms_logs(limit: int = 50) -> list[dict[str, Any]]:
        ctx: HMIRuntimeContext = app.state.hmi
        return await ctx.logger.get_comms_faults(limit=max(1, min(limit, 500)))

    @app.get("/api/logs/actions")
    async def get_action_logs(limit: int = 50) -> list[dict[str, Any]]:
        ctx: HMIRuntimeContext = app.state.hmi
        return await ctx.logger.get_operator_actions(limit=max(1, min(limit, 500)))

    @app.post("/api/alarms/ack")
    async def ack_alarms(alarm_id: str | None = None, operator: str = "operator") -> dict[str, Any]:
        ctx: HMIRuntimeContext = app.state.hmi
        count = await ctx.poller.acknowledge_alarm(alarm_id, operator)
        await ctx.poller.poll_once()
        return {"acknowledged": count}

    @app.post("/api/mock/fault")
    async def set_mock_fault(req: MockFaultRequest) -> dict[str, Any]:
        """Simulator-only endpoint to test the full-screen PLC Disconnected overlay."""
        ctx: HMIRuntimeContext = app.state.hmi
        if not isinstance(ctx.driver, MockDriver):
            raise HTTPException(status_code=400, detail="Fault simulation is only available in mock driver mode.")
        ctx.driver.set_fault_mode(req.disconnected, req.reason)
        await ctx.poller.poll_once()
        return {"disconnected": req.disconnected, "reason": req.reason}

    @app.post("/api/mock/write")
    async def mock_direct_write(req: MockWriteRequest) -> dict[str, Any]:
        """Simulator-only endpoint to inject test PLC register values during local evaluation."""
        ctx: HMIRuntimeContext = app.state.hmi
        if not isinstance(ctx.driver, MockDriver):
            raise HTTPException(status_code=400, detail="Direct simulator write is only available in mock driver mode.")
        ok = await ctx.driver.write(req.address, req.value)
        await ctx.poller.poll_once()
        return {"ok": ok, "address": req.address.upper(), "value": req.value}

    @app.websocket("/ws")
    async def websocket_endpoint(ws: WebSocket) -> None:
        ctx: HMIRuntimeContext = app.state.hmi
        await ws.accept()

        client_id = f"hmi-{uuid.uuid4().hex[:8]}"
        current_page = ctx.project.metadata.default_page_id or (
            ctx.project.pages[0].id if ctx.project.pages else ""
        )
        ctx.client_sockets[client_id] = ws

        async def _send(payload: dict[str, Any]) -> None:
            await ws.send_json(payload)

        await ctx.poller.register_client(client_id, current_page, _send)

        try:
            # Send initial project metadata + immediate state snapshot
            await ws.send_json(
                {
                    "type": "welcome",
                    "client_id": client_id,
                    "driver_type": ctx.driver.driver_name,
                    "read_only": ctx.config.read_only,
                    "watchdog_timeout_ms": ctx.config.watchdog.momentary_timeout_ms,
                    "project": ctx.project.model_dump(),
                }
            )
            await ctx.poller.poll_once()

            while True:
                msg = await ws.receive_json()
                msg_type = msg.get("type")

                if msg_type == "subscribe_page":
                    req_page = str(msg.get("page_id") or "")
                    current_page = await ctx.poller.set_client_page(client_id, req_page)
                    await ctx.poller.poll_once()

                elif msg_type == "action":
                    await _handle_discrete_action(ctx, ws, client_id, current_page, msg)

                elif msg_type == "momentary_press":
                    address, press_val, release_val, tpl_id = _resolve_momentary_params(ctx, current_page, msg)
                    if ctx.config.read_only:
                        await ctx.logger.log_operator_action(
                            client_id,
                            current_page,
                            tpl_id,
                            "WRITE_BLOCKED_READ_ONLY",
                            address,
                            press_val,
                            False,
                            "Read-only shadow mode: PLC writes are disabled",
                        )
                        await ws.send_json(
                            {
                                "type": "action_ack",
                                "action": "MOMENTARY_PRESS",
                                "address": address,
                                "ok": False,
                                "error": "READ-ONLY SHADOW MODE: PLC writes are disabled",
                            }
                        )
                    elif address:
                        ok = await ctx.watchdog.press(
                            client_id=client_id,
                            address=address,
                            press_value=press_val,
                            release_value=release_val,
                            page_id=current_page,
                            template_id=tpl_id,
                        )
                        await ws.send_json(
                            {"type": "action_ack", "action": "MOMENTARY_PRESS", "address": address, "ok": ok}
                        )
                        await ctx.poller.poll_once()

                elif msg_type == "momentary_heartbeat":
                    address, _, _, _ = _resolve_momentary_params(ctx, current_page, msg)
                    if address:
                        await ctx.watchdog.heartbeat(client_id, address)

                elif msg_type == "momentary_release":
                    address, _, _, _ = _resolve_momentary_params(ctx, current_page, msg)
                    if address:
                        ok = await ctx.watchdog.release(client_id, address, reason="operator_release")
                        await ws.send_json(
                            {"type": "action_ack", "action": "MOMENTARY_RELEASE", "address": address, "ok": ok}
                        )
                        await ctx.poller.poll_once()

                elif msg_type == "ack_alarm":
                    alarm_id = msg.get("alarm_id")
                    count = await ctx.poller.acknowledge_alarm(alarm_id, client_id)
                    await ws.send_json({"type": "alarm_ack_result", "acknowledged": count})
                    await ctx.poller.poll_once()

                elif msg_type == "get_logs":
                    limit = max(1, min(int(msg.get("limit", 30)), 200))
                    alarms_log = await ctx.logger.get_alarm_history(limit=limit)
                    actions_log = await ctx.logger.get_operator_actions(limit=limit)
                    comms_log = await ctx.logger.get_comms_faults(limit=limit)
                    await ws.send_json(
                        {
                            "type": "logs_data",
                            "alarms": alarms_log,
                            "actions": actions_log,
                            "comms": comms_log,
                        }
                    )

                elif msg_type == "mock_write":
                    if isinstance(ctx.driver, MockDriver):
                        addr = str(msg.get("address") or "").strip().upper()
                        val = msg.get("value")
                        ok = await ctx.driver.write(addr, val)
                        await ctx.logger.log_operator_action(
                            client_id, current_page, "mock_sim", "MOCK_WRITE", addr, val, ok, "simulator"
                        )
                        await ctx.poller.poll_once()
                    else:
                        await ws.send_json(
                            {"type": "action_ack", "action": "MOCK_WRITE", "ok": False, "error": "Mock mode required"}
                        )

                elif msg_type == "mock_fault":
                    if isinstance(ctx.driver, MockDriver):
                        disconnected = bool(msg.get("disconnected"))
                        reason = str(msg.get("reason") or "Simulated PLC link loss")
                        ctx.driver.set_fault_mode(disconnected, reason)
                        await ctx.poller.poll_once()
                    else:
                        await ws.send_json(
                            {"type": "action_ack", "action": "MOCK_FAULT", "ok": False, "error": "Mock mode required"}
                        )

                elif msg_type == "ping":
                    await ws.send_json({"type": "pong", "comms_ok": ctx.poller.comms_ok})

        except WebSocketDisconnect:
            pass
        except Exception:
            pass
        finally:
            # Critical fail-safe: immediately zero any held momentary bits on WS disconnect
            await ctx.watchdog.release_client(client_id, reason="ws_disconnect")
            await ctx.poller.unregister_client(client_id)
            ctx.client_sockets.pop(client_id, None)

    return app


def _resolve_momentary_params(
    ctx: HMIRuntimeContext,
    page_id: str,
    msg: dict[str, Any],
) -> tuple[str | None, Any, Any, str | None]:
    tpl_id = msg.get("template_id")
    tpl = ctx.find_template(page_id, tpl_id)
    if tpl and tpl.action and tpl.action.type == "MOMENTARY" and tpl.action.address:
        return tpl.action.address, tpl.action.press_value, tpl.action.release_value, tpl.id
    addr = msg.get("address")
    if isinstance(addr, str) and addr.strip():
        return addr.strip(), msg.get("press_value", 1), msg.get("release_value", 0), tpl_id
    return None, 1, 0, tpl_id


async def _handle_discrete_action(
    ctx: HMIRuntimeContext,
    ws: WebSocket,
    client_id: str,
    current_page: str,
    msg: dict[str, Any],
) -> None:
    tpl_id = msg.get("template_id")
    tpl = ctx.find_template(current_page, tpl_id)
    action: WriteAction | None = tpl.action if tpl else None

    action_type = action.type if action else str(msg.get("action_type") or "").upper()
    address = action.address if action else msg.get("address")

    if action_type == "GOTO_PAGE":
        target = action.target_page if action else msg.get("target_page")
        if target:
            new_page = await ctx.poller.set_client_page(client_id, target)
            await ctx.logger.log_operator_action(
                client_id, current_page, tpl_id, "GOTO_PAGE", None, new_page, True, "page_nav"
            )
            await ws.send_json({"type": "navigate", "page_id": new_page})
            await ctx.poller.poll_once()
        return

    if not address:
        await ws.send_json({"type": "action_ack", "action": action_type, "ok": False, "error": "Missing address"})
        return

    norm_addr = address.strip().upper()
    if ctx.config.read_only:
        await ctx.logger.log_operator_action(
            client_id,
            current_page,
            tpl_id,
            "WRITE_BLOCKED_READ_ONLY",
            norm_addr,
            None,
            False,
            "Read-only shadow mode: PLC writes are disabled",
        )
        await ws.send_json(
            {
                "type": "action_ack",
                "action": action_type,
                "template_id": tpl_id,
                "address": norm_addr,
                "ok": False,
                "error": "READ-ONLY SHADOW MODE: PLC writes are disabled",
            }
        )
        return
    write_val: Any = None

    if action_type == "SET":
        write_val = action.value if (action and action.value is not None) else msg.get("value", 1)
    elif action_type == "RESET":
        write_val = action.value if (action and action.value is not None) else msg.get("value", 0)
    elif action_type == "TOGGLE":
        # Read latest live value to ensure accurate toggle
        try:
            current_map = await ctx.driver.read([norm_addr])
            cur_val = current_map.get(norm_addr, ctx.poller.latest_values.get(norm_addr, 0))
        except PLCDriverError:
            cur_val = ctx.poller.latest_values.get(norm_addr, 0)
        write_val = 0 if bool(cur_val) else 1
    else:
        await ws.send_json(
            {"type": "action_ack", "action": action_type, "ok": False, "error": f"Unsupported action {action_type}"}
        )
        return

    ok = False
    detail = "ok"
    try:
        ok = await ctx.driver.write(norm_addr, write_val)
    except PLCDriverError as exc:
        detail = str(exc)

    await ctx.logger.log_operator_action(
        client_id, current_page, tpl_id, action_type, norm_addr, write_val, ok, detail
    )
    await ws.send_json(
        {
            "type": "action_ack",
            "action": action_type,
            "template_id": tpl_id,
            "address": norm_addr,
            "value": write_val,
            "ok": ok,
            "error": None if ok else detail,
        }
    )
    await ctx.poller.poll_once()


app = create_app()
