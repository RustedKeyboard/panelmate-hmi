"""Allen-Bradley PLC-5 / SLC 500 driver via pycomm3 over EtherNet/IP -> 1756-DHRIO -> DH+.

Supports:
- Single-PLC or multi-PLC routing through a ControlLogix 1756-DHRIO bridge
- Octal or decimal DH+ node addressing (converted cleanly to pycomm3 ``dhrio-a`` / ``dhrio-b``)
- SLC 500 / SLC 5/04 PCCC reads & writes (with ``B<file>/<bit>`` normalization to bypass
  pycomm3's float-division bug on shorthand binary addresses)
- PLC-5 PCCC Typed Read (``0x0F/0x68``), Read-Modify-Write atomic bit write (``0x0F/0x26``),
  and Word Range Write (``0x0F/0x00``) supporting PLC-5 file numbers ``0..999``
- Hardware-safe ``read_only`` shadow mode blocking all PLC writes at the driver layer
"""

from __future__ import annotations

import asyncio
import re
import struct
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from typing import Any

from .base import BaseDriver, PLCDriverError

try:
    from pycomm3 import SLCDriver
    from pycomm3.cip import UINT
    from pycomm3.packets import SendUnitDataRequestPacket
    from pycomm3.slc_driver import SLC_REPLY_START, request_status
except ImportError:  # pragma: no cover - optional runtime dependency fallback
    SLCDriver = None  # type: ignore[assignment,misc]
    UINT = None  # type: ignore[assignment,misc]
    SendUnitDataRequestPacket = None  # type: ignore[assignment,misc]
    SLC_REPLY_START = 61
    request_status = None  # type: ignore[assignment,misc]

# Canonical shorthand binary address: B3/7, B10/33, B300/106
_SHORTHAND_BIT_RE = re.compile(r"^([BN])(\d+)/(\d+)$", re.IGNORECASE)
# Full PLC-5 / SLC data-table address: B300:6/10, N7:60, F8:14, T4:0.ACC, T4:0.DN, I:1/0
_PLC5_ADDR_RE = re.compile(
    r"^(?P<ftype>[NBFSTCRIO])(?P<file>\d*):(?P<elem>\d+)(?:/(?P<bit>\d+)|\.(?P<field>ACC|PRE|EN|TT|DN|CU|CD|OV|UN))?$",
    re.IGNORECASE,
)

# Timer / Counter bit offsets in word 0 of a 3-word T/C structure (PLC-5 / SLC)
_TC_FIELD_MAP: dict[str, tuple[int, int | None]] = {
    "PRE": (1, None),
    "ACC": (2, None),
    "EN": (0, 15),
    "TT": (0, 14),
    "DN": (0, 13),
    "CU": (0, 15),
    "CD": (0, 14),
    "OV": (0, 12),
    "UN": (0, 11),
}

_PCCC_CMD = b"\x0f"
_PLC5_FNC_WORD_RANGE_WRITE = b"\x00"
_PLC5_FNC_RMW = b"\x26"
_PLC5_FNC_TYPED_READ = b"\x68"


@dataclass(frozen=True)
class ResolvedPLCRoute:
    alias: str
    path: str
    plc_type: str  # "plc5" or "slc500"


def normalize_dhrio_path(path: str) -> str:
    """Normalize shorthand DH+ channel segments (`/a/`, `/b/`) to pycomm3's `/dhrio-a/`, `/dhrio-b/`."""
    parts = [p for p in path.strip().split("/") if p]
    if len(parts) >= 2:
        for i in range(1, len(parts) - 1, 2):
            low = parts[i].lower()
            if low in ("a", "dhp-a", "ch-a"):
                parts[i] = "dhrio-a"
            elif low in ("b", "dhp-b", "ch-b"):
                parts[i] = "dhrio-b"
    return "/".join(parts)


def parse_dhplus_node(node: str | int, octal: bool = True) -> int:
    """Convert an Allen-Bradley DH+ station ID (octal 0..77 or decimal 0..63) to decimal."""
    raw = str(node).strip()
    try:
        dec = int(raw, 8) if octal else int(raw, 10)
    except ValueError as exc:
        base_name = "octal" if octal else "decimal"
        raise ValueError(f"Invalid {base_name} DH+ node address '{node}'") from exc
    if not (0 <= dec <= 63):
        raise ValueError(f"DH+ node '{node}' (decimal {dec}) is out of valid range 0..63 (octal 0..77)")
    return dec


def build_dhrio_path(
    gateway_ip: str,
    dhrio_slot: int,
    channel: str,
    dhplus_node: str | int,
    octal: bool = True,
) -> str:
    """Build a pycomm3 CIP path through a ControlLogix 1756-DHRIO module."""
    ch = channel.strip().lower()
    if ch not in ("a", "b"):
        raise ValueError(f"1756-DHRIO channel must be 'a' or 'b', got '{channel}'")
    node_dec = parse_dhplus_node(dhplus_node, octal=octal)
    return f"{gateway_ip.strip()}/bp/{int(dhrio_slot)}/dhrio-{ch}/{node_dec}"


def normalize_slc_address(address: str) -> str:
    """Convert shorthand binary addresses like `B10/33` to `B10:2/1` to avoid pycomm3's float-division bug."""
    addr = address.strip().upper()
    m = _SHORTHAND_BIT_RE.match(addr)
    if m:
        ftype, file_num, bit_pos_str = m.groups()
        bit_pos = int(bit_pos_str)
        word = bit_pos // 16
        bit = bit_pos % 16
        return f"{ftype}{file_num}:{word}/{bit}"
    return addr


def split_plc_alias(address: str, default_alias: str) -> tuple[str, str]:
    """Split an optional logical PLC alias prefix (`AUX.F8:4` -> `('AUX', 'F8:4')`).

    Timer/counter sub-fields (`T4:0.ACC`) are NOT split because their prefix contains `:`.
    """
    addr = address.strip().upper()
    if "." in addr:
        prefix, rest = addr.split(".", 1)
        if prefix and ":" not in prefix and "/" not in prefix:
            return prefix, rest
    return default_alias, addr


def parse_plc5_address(address: str) -> dict[str, Any]:
    """Parse a canonical PLC-5 data-table address into numeric file/element/bit fields."""
    norm = normalize_slc_address(address)
    m = _PLC5_ADDR_RE.match(norm)
    if not m:
        raise PLCDriverError(f"Unsupported PLC-5 address syntax: '{address}'")

    ftype = m.group("ftype").upper()
    file_str = m.group("file")
    if not file_str:
        if ftype == "O":
            file_num = 0
        elif ftype == "I":
            file_num = 1
        elif ftype == "S":
            file_num = 2
        else:
            raise PLCDriverError(f"Missing file number in PLC-5 address '{address}'")
    else:
        file_num = int(file_str)

    if not (0 <= file_num <= 999):
        raise PLCDriverError(f"PLC-5 file number out of range (0..999): {file_num} in '{address}'")

    elem = int(m.group("elem"))
    bit: int | None = int(m.group("bit")) if m.group("bit") is not None else None
    field = m.group("field").upper() if m.group("field") else None
    sub_elem: int | None = None

    if field:
        if ftype not in ("T", "C") or field not in _TC_FIELD_MAP:
            raise PLCDriverError(f"Unsupported field '.{field}' on PLC-5 address '{address}'")
        sub_elem, bit = _TC_FIELD_MAP[field]

    if bit is not None and not (0 <= bit <= 15):
        raise PLCDriverError(f"Bit index out of range (0..15) in '{address}'")

    return {
        "file_type": ftype,
        "file_number": file_num,
        "element": elem,
        "sub_element": sub_elem,
        "bit": bit,
        "normalized": norm,
    }


def _encode_pccc_level(value: int) -> bytes:
    if value < 255:
        return struct.pack("<B", value)
    return b"\xff" + struct.pack("<H", value)


def encode_plc5_logical_address(
    file_num: int,
    elem_num: int,
    sub_elem: int | None = None,
) -> bytes:
    """Encode a Rockwell DF1/PCCC PLC-5 Logical Binary Address (supports files 0..999)."""
    if sub_elem is not None:
        flags = 0x0F  # Section(0) + File + Element + Sub-element
        return bytes([flags, 0x00]) + _encode_pccc_level(file_num) + _encode_pccc_level(elem_num) + _encode_pccc_level(sub_elem)
    flags = 0x07  # Section(0) + File + Element
    return bytes([flags, 0x00]) + _encode_pccc_level(file_num) + _encode_pccc_level(elem_num)


class Pycomm3DHPlusDriver(BaseDriver):
    """Communicates with one or more PLC-5 and SLC 500 processors over EtherNet/IP
    routed through a ControlLogix 1756-DHRIO bridge using pycomm3.

    Single-PLC example path: ``192.168.1.10/bp/3/dhrio-a/2``
    Multi-PLC config: provide ``gateway_ip``, ``dhrio_slot``, ``dhrio_channel``,
    ``default_plc``, and a ``plcs`` map of logical PLC aliases to DH+ nodes.

    All blocking pycomm3 I/O executes on a dedicated single-thread executor so
    the FastAPI/asyncio event loop is never blocked and CIP requests through
    the 1756-DHRIO are cleanly serialized.
    """

    driver_name = "pycomm3_dhplus"

    def __init__(
        self,
        path: str = "192.168.1.10/bp/3/dhrio-a/2",
        init_tags: bool = False,
        timeout: float = 5.0,
        slc_driver_cls: Any | None = None,
        *,
        plc_type: str = "slc500",
        gateway_ip: str | None = None,
        dhrio_slot: int = 3,
        dhrio_channel: str = "a",
        dhplus_nodes_octal: bool = True,
        default_plc: str = "",
        plcs: dict[str, dict[str, Any]] | None = None,
        read_only: bool = False,
    ) -> None:
        super().__init__(read_only=read_only)
        self.path = path
        self.init_tags = init_tags
        self.timeout = timeout
        self._slc_driver_cls = slc_driver_cls or SLCDriver
        self._executor = ThreadPoolExecutor(max_workers=1, thread_name_prefix="pycomm3-dhp")

        # Build resolved route map (supports both legacy single-path & multi-PLC DHRIO configs)
        self.routes: dict[str, ResolvedPLCRoute] = {}
        if plcs:
            for raw_alias, rcfg in plcs.items():
                alias = raw_alias.strip().upper()
                r_type = str(rcfg.get("plc_type") or plc_type).lower()
                if rcfg.get("path"):
                    r_path = normalize_dhrio_path(str(rcfg["path"]))
                else:
                    if not gateway_ip:
                        raise ValueError(
                            f"PLC route '{alias}' requires either 'path' or top-level 'gateway_ip'"
                        )
                    node = rcfg.get("dhplus_node")
                    if node is None:
                        raise ValueError(f"PLC route '{alias}' requires 'dhplus_node' or 'path'")
                    r_slot = int(rcfg["dhrio_slot"]) if rcfg.get("dhrio_slot") is not None else dhrio_slot
                    r_ch = str(rcfg.get("dhrio_channel") or dhrio_channel)
                    r_octal = (
                        bool(rcfg["dhplus_node_octal"])
                        if rcfg.get("dhplus_node_octal") is not None
                        else dhplus_nodes_octal
                    )
                    r_path = build_dhrio_path(gateway_ip, r_slot, r_ch, node, octal=r_octal)
                self.routes[alias] = ResolvedPLCRoute(alias=alias, path=r_path, plc_type=r_type)
            self.default_plc = default_plc.strip().upper() or next(iter(self.routes.keys()))
            if self.default_plc not in self.routes:
                raise ValueError(
                    f"default_plc '{self.default_plc}' not found in configured plcs: {sorted(self.routes)}"
                )
        else:
            # Preserve exact path string for backward compatibility unless a real SLCDriver requires dhrio-a/b
            resolved = normalize_dhrio_path(path) if slc_driver_cls is None else path
            self.default_plc = (default_plc.strip().upper() or "DEFAULT")
            self.routes[self.default_plc] = ResolvedPLCRoute(
                alias=self.default_plc,
                path=resolved,
                plc_type=plc_type.lower(),
            )

        self._plcs: dict[str, Any] = {}
        self._route_errors: dict[str, str] = {}

    def _ensure_driver_class(self) -> Any:
        if self._slc_driver_cls is None:
            raise PLCDriverError(
                "pycomm3 is not installed. Install with: pip install pycomm3"
            )
        return self._slc_driver_cls

    def _open_route_sync(self, route: ResolvedPLCRoute) -> Any:
        cls = self._ensure_driver_class()
        plc = cls(route.path, init_tags=self.init_tags)
        if hasattr(plc, "_cfg") and isinstance(plc._cfg, dict):
            plc._cfg["socket_timeout"] = self.timeout
        opened = plc.open()
        if not opened:
            raise PLCDriverError(f"Failed to open connection to PLC '{route.alias}' ({route.path})")
        return plc

    def _connect_sync(self) -> None:
        self._close_sync()
        self._route_errors.clear()
        opened_any = False
        first_err: Exception | None = None

        for alias, route in self.routes.items():
            try:
                self._plcs[alias] = self._open_route_sync(route)
                opened_any = True
            except Exception as exc:
                self._route_errors[alias] = str(exc)
                if first_err is None:
                    first_err = exc

        if not opened_any:
            raise PLCDriverError(str(first_err or f"Failed to open connection to '{self.path}'"))

    def _close_sync(self) -> None:
        for plc in list(self._plcs.values()):
            try:
                plc.close()
            except Exception:
                pass
        self._plcs.clear()

    def _plc5_read_single_sync(self, plc: Any, local_addr: str) -> Any:
        """Read a single PLC-5 element or bit via PCCC Typed Read (CMD=0x0F, FNC=0x68)."""
        parsed = parse_plc5_address(local_addr)
        logical = encode_plc5_logical_address(
            parsed["file_number"], parsed["element"], parsed["sub_element"]
        )
        tns = next(plc._sequence)
        msg = b"".join(
            (
                plc._msg_start(),
                _PCCC_CMD,
                b"\x00",
                UINT.encode(tns),
                _PLC5_FNC_TYPED_READ,
                struct.pack("<HH", 0, 1),  # packet_offset=0, total_trans=1
                logical,
                struct.pack("<H", 1),  # size=1 element
            )
        )
        req = SendUnitDataRequestPacket(plc._sequence)
        req.add(msg)
        resp = plc.send(req)
        status = request_status(resp.raw)
        if status is not None:
            raise PLCDriverError(f"PLC-5 read error for {local_addr}: {status}")

        payload = resp.raw[SLC_REPLY_START:]
        ftype = parsed["file_type"]
        if ftype == "F":
            if len(payload) < 5:
                raise PLCDriverError(f"Short PLC-5 float reply for {local_addr} ({len(payload)} bytes)")
            return struct.unpack("<f", payload[-4:])[0]

        if len(payload) < 3:
            raise PLCDriverError(f"Short PLC-5 word reply for {local_addr} ({len(payload)} bytes)")
        word = struct.unpack("<h", payload[-2:])[0]
        if parsed["bit"] is not None:
            return (word >> parsed["bit"]) & 1
        return word

    def _plc5_write_single_sync(self, plc: Any, local_addr: str, value: Any) -> bool:
        """Write a single PLC-5 bit (atomic RMW 0x0F/0x26) or word/float (0x0F/0x00)."""
        parsed = parse_plc5_address(local_addr)
        logical = encode_plc5_logical_address(
            parsed["file_number"], parsed["element"], parsed["sub_element"]
        )
        tns = next(plc._sequence)

        if parsed["bit"] is not None:
            bit_mask = 1 << parsed["bit"]
            if bool(value):
                and_mask = 0xFFFF
                or_mask = bit_mask
            else:
                and_mask = (~bit_mask) & 0xFFFF
                or_mask = 0x0000
            msg = b"".join(
                (
                    plc._msg_start(),
                    _PCCC_CMD,
                    b"\x00",
                    UINT.encode(tns),
                    _PLC5_FNC_RMW,
                    logical,
                    struct.pack("<HH", and_mask, or_mask),
                )
            )
        else:
            ftype = parsed["file_type"]
            if ftype == "F":
                word_count = 2
                raw_val = struct.pack("<f", float(value))
            else:
                word_count = 1
                raw_val = struct.pack("<h", int(value))
            msg = b"".join(
                (
                    plc._msg_start(),
                    _PCCC_CMD,
                    b"\x00",
                    UINT.encode(tns),
                    _PLC5_FNC_WORD_RANGE_WRITE,
                    struct.pack("<HH", 0, word_count),
                    logical,
                    raw_val,
                )
            )

        req = SendUnitDataRequestPacket(plc._sequence)
        req.add(msg)
        resp = plc.send(req)
        status = request_status(resp.raw)
        if status is not None:
            raise PLCDriverError(f"PLC-5 write error for {local_addr}: {status}")
        return True

    def _read_slc_batch_sync(self, plc: Any, items: list[tuple[str, str]]) -> dict[str, Any]:
        """Read a batch of SLC 500 addresses via pycomm3 SLCDriver.read()."""
        slc_addrs = [normalize_slc_address(local) for _, local in items]
        raw = plc.read(*slc_addrs)
        tags = raw if isinstance(raw, list) else [raw]

        if len(tags) != len(items):
            raise PLCDriverError(
                f"Expected {len(items)} tag results from pycomm3, got {len(tags)}"
            )

        results: dict[str, Any] = {}
        errors: list[str] = []
        for (orig_addr, _local), tag in zip(items, tags):
            err = getattr(tag, "error", None)
            if err:
                errors.append(f"{orig_addr}: {err}")
            else:
                results[orig_addr] = getattr(tag, "value", None)

        if errors:
            raise PLCDriverError("PLC read errors: " + "; ".join(errors))
        return results

    def _read_sync(self, addresses: list[str]) -> dict[str, Any]:
        if not self._plcs:
            raise PLCDriverError("SLCDriver is not connected")
        if not addresses:
            return {}

        grouped: dict[str, list[tuple[str, str]]] = {}
        for orig in addresses:
            alias, local = split_plc_alias(orig, self.default_plc)
            if alias not in self.routes:
                raise PLCDriverError(
                    f"Tag '{orig}' targets unconfigured PLC alias '{alias}' "
                    f"(configured: {sorted(self.routes)})"
                )
            grouped.setdefault(alias, []).append((orig, local))

        results: dict[str, Any] = {}
        for alias, items in grouped.items():
            route = self.routes[alias]
            plc = self._plcs.get(alias)
            if plc is None:
                # Attempt lazy reconnect for a previously offline secondary PLC
                plc = self._open_route_sync(route)
                self._plcs[alias] = plc
                self._route_errors.pop(alias, None)

            if route.plc_type == "plc5" and self._slc_driver_cls is SLCDriver:
                for orig, local in items:
                    results[orig] = self._plc5_read_single_sync(plc, local)
            else:
                results.update(self._read_slc_batch_sync(plc, items))

        return results

    def _write_sync(self, address: str, value: Any) -> bool:
        if self.read_only:
            raise PLCDriverError("Read-only shadow mode: PLC writes are disabled")
        if not self._plcs:
            raise PLCDriverError("SLCDriver is not connected")

        alias, local = split_plc_alias(address, self.default_plc)
        if alias not in self.routes:
            raise PLCDriverError(f"Tag '{address}' targets unconfigured PLC alias '{alias}'")
        route = self.routes[alias]
        plc = self._plcs.get(alias)
        if plc is None:
            raise PLCDriverError(f"PLC '{alias}' ({route.path}) is not connected")

        if route.plc_type == "plc5" and self._slc_driver_cls is SLCDriver:
            return self._plc5_write_single_sync(plc, local, value)

        norm_local = normalize_slc_address(local)
        result = plc.write((norm_local, value))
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
        if self.read_only:
            raise PLCDriverError("Read-only shadow mode: PLC writes are disabled")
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
        status["default_plc"] = self.default_plc
        status["plcs"] = {
            alias: {
                "path": r.path,
                "plc_type": r.plc_type,
                "connected": alias in self._plcs,
                "error": self._route_errors.get(alias),
            }
            for alias, r in self.routes.items()
        }
        return status
