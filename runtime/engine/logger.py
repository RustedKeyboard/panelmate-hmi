"""Local SQLite logger for alarm history, comms faults, and operator write actions."""

from __future__ import annotations

import asyncio
import sqlite3
import threading
from datetime import datetime, timezone
from pathlib import Path
from typing import Any


def _utc_now() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="milliseconds")


class HMILogger:
    """Thread-safe, async-friendly local SQLite event logger for shop-floor auditing."""

    def __init__(self, db_path: str | Path) -> None:
        self.db_path = Path(db_path)
        self._lock = threading.Lock()
        self._conn: sqlite3.Connection | None = None

    def initialize(self) -> None:
        self.db_path.parent.mkdir(parents=True, exist_ok=True)
        with self._lock:
            self._conn = sqlite3.connect(
                str(self.db_path),
                check_same_thread=False,
                isolation_level=None,  # autocommit
            )
            self._conn.row_factory = sqlite3.Row
            self._conn.execute("PRAGMA journal_mode=WAL;")
            self._conn.execute("PRAGMA synchronous=NORMAL;")
            self._conn.executescript(
                """
                CREATE TABLE IF NOT EXISTS alarm_history (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    timestamp TEXT NOT NULL,
                    alarm_id TEXT NOT NULL,
                    code INTEGER NOT NULL,
                    priority TEXT NOT NULL,
                    text TEXT NOT NULL,
                    state TEXT NOT NULL,
                    acknowledged_by TEXT
                );

                CREATE TABLE IF NOT EXISTS comms_faults (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    timestamp TEXT NOT NULL,
                    driver TEXT NOT NULL,
                    event TEXT NOT NULL,
                    detail TEXT NOT NULL
                );

                CREATE TABLE IF NOT EXISTS operator_actions (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    timestamp TEXT NOT NULL,
                    client_id TEXT NOT NULL,
                    page_id TEXT,
                    template_id TEXT,
                    action_type TEXT NOT NULL,
                    address TEXT,
                    value TEXT,
                    success INTEGER NOT NULL,
                    detail TEXT
                );

                CREATE INDEX IF NOT EXISTS idx_alarm_ts ON alarm_history(timestamp DESC);
                CREATE INDEX IF NOT EXISTS idx_comms_ts ON comms_faults(timestamp DESC);
                CREATE INDEX IF NOT EXISTS idx_ops_ts ON operator_actions(timestamp DESC);
                """
            )

    def close(self) -> None:
        with self._lock:
            if self._conn is not None:
                self._conn.close()
                self._conn = None

    def _exec(self, sql: str, params: tuple[Any, ...] = ()) -> None:
        with self._lock:
            if self._conn is None:
                return
            self._conn.execute(sql, params)

    def _query(self, sql: str, params: tuple[Any, ...] = ()) -> list[dict[str, Any]]:
        with self._lock:
            if self._conn is None:
                return []
            cur = self._conn.execute(sql, params)
            return [dict(row) for row in cur.fetchall()]

    async def log_alarm(
        self,
        alarm_id: str,
        code: int,
        priority: str,
        text: str,
        state: str,
        acknowledged_by: str | None = None,
    ) -> None:
        await asyncio.to_thread(
            self._exec,
            """
            INSERT INTO alarm_history (timestamp, alarm_id, code, priority, text, state, acknowledged_by)
            VALUES (?, ?, ?, ?, ?, ?, ?)
            """,
            (_utc_now(), alarm_id, code, priority, text, state, acknowledged_by),
        )

    async def log_comms_event(self, driver: str, event: str, detail: str) -> None:
        await asyncio.to_thread(
            self._exec,
            """
            INSERT INTO comms_faults (timestamp, driver, event, detail)
            VALUES (?, ?, ?, ?)
            """,
            (_utc_now(), driver, event, detail),
        )

    async def log_operator_action(
        self,
        client_id: str,
        page_id: str | None,
        template_id: str | None,
        action_type: str,
        address: str | None,
        value: Any,
        success: bool,
        detail: str = "",
    ) -> None:
        await asyncio.to_thread(
            self._exec,
            """
            INSERT INTO operator_actions
                (timestamp, client_id, page_id, template_id, action_type, address, value, success, detail)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            """,
            (
                _utc_now(),
                client_id,
                page_id,
                template_id,
                action_type,
                address,
                "" if value is None else str(value),
                1 if success else 0,
                detail,
            ),
        )

    async def get_alarm_history(self, limit: int = 50) -> list[dict[str, Any]]:
        return await asyncio.to_thread(
            self._query,
            "SELECT * FROM alarm_history ORDER BY id DESC LIMIT ?",
            (limit,),
        )

    async def get_comms_faults(self, limit: int = 50) -> list[dict[str, Any]]:
        return await asyncio.to_thread(
            self._query,
            "SELECT * FROM comms_faults ORDER BY id DESC LIMIT ?",
            (limit,),
        )

    async def get_operator_actions(self, limit: int = 50) -> list[dict[str, Any]]:
        return await asyncio.to_thread(
            self._query,
            "SELECT * FROM operator_actions ORDER BY id DESC LIMIT ?",
            (limit,),
        )
