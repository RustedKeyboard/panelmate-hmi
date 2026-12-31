"""Tests for DemandPoller tag deduplication, FastAPI WebSocket flow, and SQLite logging."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path

from fastapi.testclient import TestClient

from converter.schema import ProjectSchema
from runtime.app import create_app
from runtime.drivers import MockDriver
from runtime.engine import DemandPoller, HMILogger

ROOT_DIR = Path(__file__).resolve().parent.parent


def test_demand_poller_deduplicates_tags_and_includes_global_alarms(tmp_path: Path):
    async def _run():
        project = ProjectSchema.model_validate(
            json.loads((ROOT_DIR / "sample_project.json").read_text(encoding="utf-8"))
        )
        driver = MockDriver(simulate_process=False)
        await driver.connect()
        logger = HMILogger(tmp_path / "poller.sqlite3")
        logger.initialize()

        poller = DemandPoller(project=project, driver=driver, logger=logger, poll_interval_ms=200)

        async def _noop(_payload):
            pass

        # 0 clients -> only global alarm tags are demanded
        tags_zero = await poller.compute_demand_tags()
        assert set(tags_zero) == poller.get_global_alarm_tags()
        assert "F8:4" not in tags_zero  # Page 2-only tag

        # Two clients both viewing Page 1 -> tags deduplicated, Page 2-only tags still excluded
        await poller.register_client("c1", "page_1", _noop)
        await poller.register_client("c2", "page_1", _noop)
        tags_p1 = await poller.compute_demand_tags()
        assert len(tags_p1) == len(set(tags_p1))  # strictly deduplicated
        assert "N7:10" in tags_p1
        assert "F8:3" in tags_p1  # Global alarm tag always included
        assert "F8:4" not in tags_p1  # Page 2-only tag not polled while nobody views Page 2

        # Client 2 switches to Page 2 -> Page 2 tags added, still deduplicated
        await poller.set_client_page("c2", "page_2")
        tags_p1_p2 = await poller.compute_demand_tags()
        assert "F8:4" in tags_p1_p2
        assert "F8:5" in tags_p1_p2
        assert "N7:12" in tags_p1_p2  # Still needed by c1 on Page 1

        # Client 1 disconnects -> Page 1-only tags drop out
        await poller.unregister_client("c1")
        tags_p2_only = await poller.compute_demand_tags()
        assert "F8:4" in tags_p2_only
        assert "N7:12" not in tags_p2_only

        await driver.disconnect()
        logger.close()

    asyncio.run(_run())


def test_fastapi_websocket_actions_watchdog_disconnect_and_sqlite_logs(tmp_path: Path):
    cfg_path = tmp_path / "config.json"
    cfg_path.write_text(
        json.dumps(
            {
                "project_file": str(ROOT_DIR / "sample_project.json"),
                "database_path": str(tmp_path / "test_hmi.sqlite3"),
                "polling": {"interval_ms": 100, "reconnect_delay_ms": 500},
                "watchdog": {"momentary_timeout_ms": 400, "check_interval_ms": 50},
                "driver": {"type": "mock", "mock": {"simulate_process": False}},
            }
        ),
        encoding="utf-8",
    )

    app = create_app(config_path=cfg_path)
    with TestClient(app) as client:
        # REST health & project checks
        health = client.get("/api/health").json()
        assert health["comms_ok"] is True
        assert health["driver"]["driver"] == "mock"

        with client.websocket_connect("/ws") as ws:
            welcome = ws.receive_json()
            assert welcome["type"] == "welcome"
            assert welcome["driver_type"] == "mock"

            update = ws.receive_json()
            assert update["type"] == "state_update"
            assert update["page_id"] == "page_1"
            assert update["comms"]["connected"] is True

            # Discrete RESET action stops motor
            ws.send_json({"type": "action", "template_id": "p1_btn_stop"})
            ack = _recv_until(ws, "action_ack")
            assert ack["ok"] is True
            assert ack["address"] == "B3:0/1"
            assert ack["value"] == 0

            # Trigger E-Stop alarm via mock write & verify active alarm banner
            ws.send_json({"type": "mock_write", "address": "B3:0/7", "value": 1})
            st_alarm = _recv_until_alarm(ws, code=201)
            assert any(a["code"] == 201 for a in st_alarm["alarms"])

            # Press MOMENTARY jog button and disconnect WITHOUT releasing!
            ws.send_json({"type": "mock_write", "address": "B3:0/7", "value": 0})
            ws.send_json({"type": "momentary_press", "template_id": "p1_btn_jog", "address": "B3:0/2"})
            ack_press = _recv_until(ws, "action_ack")
            assert ack_press["action"] == "MOMENTARY_PRESS"
            assert ack_press["ok"] is True
            assert app.state.hmi.driver._read_single("B3:0/2") == 1

        # Immediately after WS closed, watchdog MUST have zeroed B3:0/2!
        assert app.state.hmi.driver._read_single("B3:0/2") == 0

        # Verify SQLite logs captured alarms, comms, and operator actions
        alarm_logs = client.get("/api/logs/alarms").json()
        action_logs = client.get("/api/logs/actions").json()
        comms_logs = client.get("/api/logs/comms").json()

        assert any(r["code"] == 201 and r["state"] == "ACTIVE" for r in alarm_logs)
        assert any(r["action_type"] == "MOMENTARY_WATCHDOG_RELEASE" and r["address"] == "B3:0/2" for r in action_logs)
        assert any(r["event"] == "CONNECTED" for r in comms_logs)


def test_read_only_shadow_mode_blocks_writes_but_allows_navigation(tmp_path: Path):
    cfg_path = tmp_path / "config.json"
    cfg_path.write_text(
        json.dumps(
            {
                "project_file": str(ROOT_DIR / "sample_project.json"),
                "database_path": str(tmp_path / "ro_hmi.sqlite3"),
                "read_only": True,
                "polling": {"interval_ms": 100, "reconnect_delay_ms": 500},
                "driver": {"type": "mock", "mock": {"simulate_process": False}},
            }
        ),
        encoding="utf-8",
    )

    app = create_app(config_path=cfg_path)
    with TestClient(app) as client:
        health = client.get("/api/health").json()
        assert health["read_only"] is True
        assert health["driver"]["read_only"] is True

        with client.websocket_connect("/ws") as ws:
            welcome = ws.receive_json()
            assert welcome["read_only"] is True

            # Discrete RESET write must be blocked (B3:0/1 stays 1)
            ws.send_json({"type": "action", "template_id": "p1_btn_stop"})
            ack = _recv_until(ws, "action_ack")
            assert ack["ok"] is False
            assert "READ-ONLY" in (ack.get("error") or "")
            assert app.state.hmi.driver._read_single("B3:0/1") == 1

            # Momentary press must be blocked (B3:0/2 stays 0)
            ws.send_json({"type": "momentary_press", "template_id": "p1_btn_jog", "address": "B3:0/2"})
            ack_m = _recv_until(ws, "action_ack")
            assert ack_m["ok"] is False
            assert "READ-ONLY" in (ack_m.get("error") or "")
            assert app.state.hmi.driver._read_single("B3:0/2") == 0

            # GOTO_PAGE navigation must STILL work in read-only shadow mode
            ws.send_json({"type": "action", "action_type": "GOTO_PAGE", "target_page": "page_2"})
            nav = _recv_until(ws, "navigate")
            assert nav["page_id"] == "page_2"

        action_logs = client.get("/api/logs/actions").json()
        assert sum(1 for r in action_logs if r["action_type"] == "WRITE_BLOCKED_READ_ONLY") >= 2


def _recv_until(ws, expected_type: str, max_msgs: int = 10) -> dict:
    for _ in range(max_msgs):
        msg = ws.receive_json()
        if msg.get("type") == expected_type:
            return msg
    raise AssertionError(f"Did not receive message of type '{expected_type}'")


def _recv_until_alarm(ws, code: int, max_msgs: int = 10) -> dict:
    for _ in range(max_msgs):
        msg = ws.receive_json()
        if msg.get("type") == "state_update" and any(a["code"] == code for a in msg.get("alarms", [])):
            return msg
    raise AssertionError(f"Did not observe active alarm code {code}")


def test_message_display_plc_address_snapshot_and_project_save(tmp_path: Path):
    proj_path = tmp_path / "alarm_project.json"
    proj_path.write_text(
        json.dumps(
            {
                "schema_version": "1.0",
                "metadata": {"name": "Alarm Screen Demo", "default_page_id": "page_32"},
                "messages": {
                    "10": "Master E-Stop Not Reset",
                    "11": "Safety Mat Zone 3",
                },
                "message_styles": {
                    "10": {"fg": "#f1f5f9", "bg": "#dc2626"},
                    "11": {"fg": "#f1f5f9", "bg": "#dc2626"},
                },
                "message_addresses": {
                    "10": "B353/223",
                },
                "alarms": [],
                "pages": [
                    {
                        "id": "page_32",
                        "number": 32,
                        "title": "Alarm Screen",
                        "layout_mode": "pixel",
                        "templates": [
                            {
                                "id": "row_1",
                                "type": "indicator",
                                "name": "Alarm Row 1",
                                "x": 4,
                                "y": 20,
                                "w": 592,
                                "h": 16,
                                "tags": ["N453:60"],
                                "value_expression": "N453:60+10",
                                "options": {"pixel_style": True, "message_display": True},
                            },
                            {
                                "id": "row_2",
                                "type": "indicator",
                                "name": "Alarm Row 2",
                                "x": 4,
                                "y": 40,
                                "w": 592,
                                "h": 16,
                                "tags": ["N453:61"],
                                "value_expression": "N453:61+10",
                                "options": {"pixel_style": True, "message_display": True},
                            },
                        ],
                    }
                ],
            }
        ),
        encoding="utf-8",
    )
    cfg_path = tmp_path / "config.json"
    cfg_path.write_text(
        json.dumps(
            {
                "project_file": str(proj_path),
                "database_path": str(tmp_path / "hmi.sqlite3"),
                "polling": {"interval_ms": 80, "reconnect_delay_ms": 500},
                "driver": {"type": "mock", "mock": {"simulate_process": False}},
            }
        ),
        encoding="utf-8",
    )

    app = create_app(config_path=cfg_path)
    with TestClient(app) as client:
        client.post("/api/mock/write", json={"address": "N453:60", "value": 0})
        client.post("/api/mock/write", json={"address": "N453:61", "value": 1})

        with client.websocket_connect("/ws") as ws:
            ws.receive_json()  # welcome
            upd = _recv_until(ws, "state_update")
            r1 = upd["templates"]["row_1"]["state"]
            r2 = upd["templates"]["row_2"]["state"]
            assert r1["label"] == "Master E-Stop Not Reset"
            assert r1["message_id"] == "10"
            assert r1["plc_address"] == "B353/223"
            assert r1["source_plc_address"] == "N453:60+10"
            assert r2["label"] == "Safety Mat Zone 3"
            assert r2["message_id"] == "11"
            assert r2["plc_address"] == "N453:61+10"
            assert r2["source_plc_address"] == "N453:61+10"

        # Edit message_addresses via POST /api/project and confirm persistence
        proj = client.get("/api/project").json()
        proj["message_addresses"]["11"] = "i:012/4"
        res = client.post("/api/project", json=proj)
        assert res.status_code == 200
        saved = client.get("/api/project").json()
        assert saved["message_addresses"]["11"] == "I:012/4"

