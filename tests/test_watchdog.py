"""Tests for the fail-safe Momentary Pushbutton Watchdog."""

from __future__ import annotations

import asyncio
from pathlib import Path

from runtime.drivers import MockDriver
from runtime.engine import HMILogger, MomentaryWatchdog


def test_momentary_watchdog_heartbeat_and_timeout(tmp_path: Path):
    async def _run():
        driver = MockDriver(simulate_process=False)
        await driver.connect()
        logger = HMILogger(tmp_path / "watchdog.sqlite3")
        logger.initialize()

        forced: list[tuple[str, str, str]] = []

        async def _on_force(cid: str, addr: str, detail: str) -> None:
            forced.append((cid, addr, detail))

        # Use short 180ms timeout for snappy deterministic test
        wd = MomentaryWatchdog(
            driver=driver,
            logger=logger,
            timeout_ms=180,
            check_interval_ms=25,
            on_force_release=_on_force,
        )
        wd.start()

        try:
            # 1. Press writes 1 immediately
            assert await wd.press("client-1", "B3:0/2", press_value=1, release_value=0) is True
            assert (await driver.read(["B3:0/2"]))["B3:0/2"] == 1

            # 2. Sending heartbeats keeps the bit latched past 180ms
            for _ in range(3):
                await asyncio.sleep(0.08)
                assert await wd.heartbeat("client-1", "B3:0/2") is True
                assert (await driver.read(["B3:0/2"]))["B3:0/2"] == 1

            # 3. Stop sending heartbeats -> watchdog MUST zero bit within >180ms
            await asyncio.sleep(0.28)
            assert (await driver.read(["B3:0/2"]))["B3:0/2"] == 0
            assert len(forced) == 1
            assert forced[0][0] == "client-1"
            assert forced[0][1] == "B3:0/2"

            # Verify watchdog timeout logged to SQLite
            actions = await logger.get_operator_actions(limit=10)
            assert any(a["action_type"] == "MOMENTARY_WATCHDOG_TIMEOUT" for a in actions)
        finally:
            await wd.stop()
            await driver.disconnect()
            logger.close()

    asyncio.run(_run())


def test_momentary_watchdog_releases_on_ws_disconnect(tmp_path: Path):
    async def _run():
        driver = MockDriver(simulate_process=False)
        await driver.connect()
        logger = HMILogger(tmp_path / "wd_disc.sqlite3")
        logger.initialize()

        wd = MomentaryWatchdog(driver=driver, logger=logger, timeout_ms=400, check_interval_ms=50)
        try:
            await wd.press("client-A", "B3:0/2", press_value=1, release_value=0)
            await wd.press("client-A", "B3:0/10", press_value=1, release_value=0)
            assert (await driver.read(["B3:0/2", "B3:0/10"])) == {"B3:0/2": 1, "B3:0/10": 1}

            # Client WebSocket drops -> release_client immediately writes 0 to every held bit
            released = await wd.release_client("client-A", reason="ws_disconnect")
            assert released == 2
            assert (await driver.read(["B3:0/2", "B3:0/10"])) == {"B3:0/2": 0, "B3:0/10": 0}
        finally:
            await driver.disconnect()
            logger.close()

    asyncio.run(_run())
