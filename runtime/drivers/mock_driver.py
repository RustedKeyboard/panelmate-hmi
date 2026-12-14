"""In-memory mock PLC driver simulating Allen-Bradley PLC-5 / SLC 500 memory tables."""

from __future__ import annotations

import asyncio
import math
import re
import time
from typing import Any

from .base import BaseDriver, PLCDriverError

# Matches canonical SLC/PLC-5 addresses: N7:10, B3:0/1, N7:25/3, F8:2, etc.
_ADDR_RE = re.compile(
    r"^(?P<file>[NBF])(?P<file_num>\d+):(?P<elem>\d+)(?:/(?P<bit>\d+))?$",
    re.IGNORECASE,
)


class MockDriver(BaseDriver):
    """Simulated in-memory PLC with pre-populated N7, B3, and F8 data files.

    Supports both word-level (`N7:10`, `B3:0`, `F8:2`) and bit-level
    (`B3:0/1`, `N7:25/0`) addressing, plus optional lightweight process
    simulation so the shop-floor UI reacts dynamically out of the box.
    """

    driver_name = "mock"

    def __init__(self, simulate_process: bool = True) -> None:
        super().__init__()
        self.simulate_process = simulate_process
        self._lock = asyncio.Lock()
        self._fault_injected: bool = False
        self._fault_reason: str = "Simulated PLC link loss"
        self._last_tick = time.monotonic()

        # Pre-populated SLC 500 / PLC-5 register tables
        # N7: Integer file (16-bit signed words)
        self.n7: dict[int, int] = {
            0: 1,       # System mode (1 = AUTO, 0 = MANUAL)
            1: 0,       # Active recipe number
            10: 1180,   # Line speed (RPM)
            11: 1200,   # Line speed setpoint (RPM)
            12: 428,    # Shift batch counter
            13: 500,    # Shift batch target
            14: 18,     # Main motor current (Amps)
            15: 64,     # Conveyor load (%)
            16: 320,    # Mixer speed (RPM)
            20: 104,    # Active product SKU code
            25: 0,      # Fault status word (bit-addressed faults)
        }

        # B3: Binary file (16-bit words; bits accessed via B3:<word>/<0..15>)
        # B3:0 bits:
        #   /0 = Start command latch
        #   /1 = Main Motor Running
        #   /2 = Conveyor Jog (Momentary)
        #   /3 = Mixer Running
        #   /4 = Inlet Valve Open
        #   /5 = Discharge Valve Open
        #   /6 = Auto Mode Selected
        #   /7 = Emergency Stop Active (Alarm!)
        #   /8 = Guard Door Open (Alarm!)
        #   /9 = Motor Overload Fault (Alarm!)
        #   /10 = Alarm Reset (Momentary)
        #   /11 = Horn Silence
        self.b3: dict[int, int] = {
            0: (1 << 1) | (1 << 3) | (1 << 4) | (1 << 6),  # Running, Mixer ON, Inlet Open, Auto
            1: (1 << 1),  # B3:1/0 = Reset Bumps, B3:1/1 = Upper Breaker active, B3:1/2 = Lower Breaker active
            2: 0,
        }

        # F8: Floating-point file
        self.f8: dict[int, float] = {
            0: 24.5,    # Ambient temp (C)
            1: 68.4,    # Supply air pressure (PSI)
            2: 54.2,    # Mix Tank Level (%)
            3: 72.6,    # Tank Temperature (C)
            4: 41.8,    # Discharge Pressure (PSI)
            5: 12.4,    # Flow Rate (GPM)
            6: 7.15,    # Batch pH
            # Breaker Application Adjustment parameters (matching shop-floor PanelMate screen)
            10: 100.0,  # Length Tip Correction - Lower
            11: 100.0,  # Length Tip Correction - Upper
            12: 2.0,    # Tip Correc Leading Edge - Lower
            13: 5.5,    # Tip Correc Leading Edge - Upper
            14: -2.0,   # Tip Correc Trailing Edge - Lower
            15: 1.5,    # Tip Correc Trailing Edge - Upper
            16: 0.3,    # Offset Leading Edge - Lower
            17: -1.4,   # Offset Leading Edge - Upper
            18: 0.0,    # Offset Trailing Edge - Lower
            19: 1.3,    # Offset Trailing Edge - Upper
        }

        # Extra generic fallback store for custom tags in converted projects
        self._extra: dict[str, Any] = {}

    async def connect(self) -> None:
        if self._fault_injected:
            self._connected = False
            self._last_error = self._fault_reason
            raise PLCDriverError(self._fault_reason)
        self._connected = True
        self._last_error = None
        self._last_tick = time.monotonic()

    async def disconnect(self) -> None:
        self._connected = False

    def set_fault_mode(self, enabled: bool, reason: str = "Simulated PLC link loss") -> None:
        """Toggle simulated communication loss for testing the disconnect overlay."""
        self._fault_injected = enabled
        self._fault_reason = reason
        if enabled:
            self._connected = False
            self._last_error = reason
        else:
            self._connected = True
            self._last_error = None

    def _get_bit(self, word: int, bit: int) -> int:
        if not 0 <= bit <= 15:
            raise PLCDriverError(f"Bit index out of range (0-15): {bit}")
        return (word >> bit) & 1

    def _set_bit(self, word: int, bit: int, value: Any) -> int:
        if not 0 <= bit <= 15:
            raise PLCDriverError(f"Bit index out of range (0-15): {bit}")
        if bool(int(value)) if isinstance(value, (int, float, bool)) else bool(value):
            return word | (1 << bit)
        return word & ~(1 << bit)

    def _read_single(self, address: str) -> Any:
        addr = address.strip().upper()
        match = _ADDR_RE.match(addr)
        if not match:
            return self._extra.get(addr, 0)

        file_type = match.group("file").upper()
        file_num = int(match.group("file_num"))
        elem = int(match.group("elem"))
        bit_str = match.group("bit")

        if file_type == "N" and file_num == 7:
            word = self.n7.get(elem, 0)
            return self._get_bit(word, int(bit_str)) if bit_str is not None else word

        if file_type == "B" and file_num == 3:
            word = self.b3.get(elem, 0)
            return self._get_bit(word, int(bit_str)) if bit_str is not None else word

        if file_type == "F" and file_num == 8:
            if bit_str is not None:
                raise PLCDriverError(f"Bit addressing not supported on float tag: {address}")
            return round(self.f8.get(elem, 0.0), 3)

        return self._extra.get(addr, 0)

    def _write_single(self, address: str, value: Any) -> None:
        addr = address.strip().upper()
        match = _ADDR_RE.match(addr)
        if not match:
            self._extra[addr] = value
            return

        file_type = match.group("file").upper()
        file_num = int(match.group("file_num"))
        elem = int(match.group("elem"))
        bit_str = match.group("bit")

        if file_type == "N" and file_num == 7:
            if bit_str is not None:
                cur = self.n7.get(elem, 0)
                self.n7[elem] = self._set_bit(cur, int(bit_str), value)
            else:
                self.n7[elem] = int(round(float(value)))
            return

        if file_type == "B" and file_num == 3:
            if bit_str is not None:
                bit_idx = int(bit_str)
                cur = self.b3.get(elem, 0)
                self.b3[elem] = self._set_bit(cur, bit_idx, value)
                # Realistic interlock side-effects in mock PLC logic
                if elem == 0:
                    self._apply_plc_ladder_logic(bit_idx, bool(value))
                elif elem == 1:
                    self._apply_breaker_ladder_logic(bit_idx, bool(value))
            else:
                self.b3[elem] = int(value) & 0xFFFF
            return

        if file_type == "F" and file_num == 8:
            if bit_str is not None:
                raise PLCDriverError(f"Bit addressing not supported on float tag: {address}")
            self.f8[elem] = float(value)
            return

        self._extra[addr] = value

    def _apply_plc_ladder_logic(self, bit_idx: int, state: bool) -> None:
        """Emulate simple PLC ladder rungs for natural operator feedback."""
        b0 = self.b3.get(0, 0)
        estop = bool((b0 >> 7) & 1)
        overload = bool((b0 >> 9) & 1)

        if bit_idx == 7 and state:
            # E-Stop pressed: drop motor run, jog, mixer, inlet valve
            b0 &= ~((1 << 1) | (1 << 2) | (1 << 3) | (1 << 4))
            self.b3[0] = b0
        elif bit_idx == 10 and state:
            # Alarm Reset clears latched motor overload if E-Stop is clear
            if not estop:
                b0 &= ~(1 << 9)
                self.n7[25] = 0
                self.b3[0] = b0
        elif bit_idx == 1 and state and (estop or overload):
            # Interlock prevents motor start while E-Stop or overload is active
            b0 &= ~(1 << 1)
            self.b3[0] = b0

    def _apply_breaker_ladder_logic(self, bit_idx: int, state: bool) -> None:
        """Emulate Breaker Application Adjustment rungs (Reset Bumps & Upper/Lower select)."""
        if bit_idx == 0 and state:
            # RESET BUMPS zeroes tip correction and offset bump registers (F8:12..F8:19)
            for reg in range(12, 20):
                self.f8[reg] = 0.0
        elif bit_idx == 1 and state:
            # Select UPPER BREAKER, deselect LOWER BREAKER
            self.b3[1] = (self.b3.get(1, 0) | (1 << 1)) & ~(1 << 2)
        elif bit_idx == 2 and state:
            # Select LOWER BREAKER, deselect UPPER BREAKER
            self.b3[1] = (self.b3.get(1, 0) | (1 << 2)) & ~(1 << 1)

    def _step_simulation(self) -> None:
        """Advance lightweight process dynamics when simulate_process is enabled."""
        if not self.simulate_process:
            return
        now = time.monotonic()
        dt = min(now - self._last_tick, 1.0)
        if dt < 0.05:
            return
        self._last_tick = now

        b0 = self.b3.get(0, 0)
        motor_run = bool((b0 >> 1) & 1)
        jog_active = bool((b0 >> 2) & 1)
        mixer_run = bool((b0 >> 3) & 1)
        inlet_open = bool((b0 >> 4) & 1)
        discharge_open = bool((b0 >> 5) & 1)
        estop = bool((b0 >> 7) & 1)

        if estop:
            motor_run = False
            jog_active = False
            mixer_run = False
            self.b3[0] = b0 & ~((1 << 1) | (1 << 2) | (1 << 3))

        # Target speed based on motor run / jog state
        setpoint = max(0, min(1800, self.n7.get(11, 1200)))
        if motor_run:
            target_speed = setpoint + int(round(12 * math.sin(now * 1.3)))
        elif jog_active:
            target_speed = 350
        else:
            target_speed = 0

        current_speed = self.n7.get(10, 0)
        delta_speed = (target_speed - current_speed) * min(1.0, dt * 3.0)
        if abs(target_speed - current_speed) <= 3:
            new_speed = target_speed
        else:
            new_speed = int(round(current_speed + delta_speed))
        self.n7[10] = max(0, new_speed)

        # Motor current tracks speed
        self.n7[14] = int(round((new_speed / 1200.0) * 18.0 + (2 if mixer_run else 0)))
        self.n7[15] = int(round(min(100, (new_speed / 1800.0) * 85 + (8 if jog_active else 0))))
        self.n7[16] = 320 + int(round(8 * math.cos(now * 2.0))) if mixer_run else 0

        # Tank level (F8:2) gently moves with inlet/discharge valves
        level = self.f8.get(2, 54.0)
        net_flow = (1.6 if inlet_open else 0.0) - (1.8 if discharge_open else 0.0)
        if inlet_open and not discharge_open and level > 78.0:
            # Gentle oscillation in normal auto band unless manually overridden
            net_flow = -0.4 * math.sin(now * 0.5)
        elif not inlet_open and not discharge_open:
            net_flow = 0.08 * math.sin(now * 0.6)
        self.f8[2] = round(max(0.0, min(100.0, level + net_flow * dt)), 2)

        # Temperature (F8:3) & Pressure (F8:4) & Flow (F8:5)
        target_temp = 74.0 if mixer_run else 52.0
        temp = self.f8.get(3, 72.0)
        self.f8[3] = round(temp + (target_temp - temp) * dt * 0.15 + 0.12 * math.sin(now * 0.7), 2)
        self.f8[4] = round(
            (42.0 if motor_run else 12.0) + 1.4 * math.sin(now * 1.1), 2
        )
        self.f8[5] = round(
            (12.5 if inlet_open else 0.0) + (0.4 * math.sin(now * 1.7) if inlet_open else 0.0), 2
        )

        # Increment batch counter slowly while running
        if motor_run and int(now * 2) % 10 == 0 and dt >= 0.15:
            self.n7[12] = (self.n7.get(12, 0) + 1) % 10000

    async def read(self, addresses: list[str]) -> dict[str, Any]:
        async with self._lock:
            if self._fault_injected or not self._connected:
                raise PLCDriverError(self._fault_reason or "Mock PLC disconnected")
            self._step_simulation()
            return {addr: self._read_single(addr) for addr in addresses}

    async def write(self, address: str, value: Any) -> bool:
        async with self._lock:
            if self._fault_injected or not self._connected:
                raise PLCDriverError(self._fault_reason or "Mock PLC disconnected")
            self._write_single(address, value)
            return True

    def get_status(self) -> dict[str, Any]:
        status = super().get_status()
        status["simulate_process"] = self.simulate_process
        status["fault_injected"] = self._fault_injected
        return status
