"""Unit tests for MockDriver, Pycomm3DHPlusDriver, and OpcUaDriver."""

from __future__ import annotations

import asyncio
import threading
from types import SimpleNamespace

import pytest

from runtime.drivers import (
    MockDriver,
    OpcUaDriver,
    PLCDriverError,
    Pycomm3DHPlusDriver,
)


def test_mock_driver_reads_writes_and_bit_interlocks():
    async def _run():
        drv = MockDriver(simulate_process=False)
        await drv.connect()
        assert drv.connected is True

        # Initial pre-populated tables
        vals = await drv.read(["N7:10", "B3:0/1", "F8:2"])
        assert vals["N7:10"] == 1180
        assert vals["B3:0/1"] == 1
        assert vals["F8:2"] == pytest.approx(54.2, rel=1e-2)

        # Bit-level write on B3 and N7
        await drv.write("B3:0/2", 1)
        assert (await drv.read(["B3:0/2"]))["B3:0/2"] == 1
        await drv.write("N7:25/4", 1)
        assert (await drv.read(["N7:25", "N7:25/4"])) == {"N7:25": 16, "N7:25/4": 1}

        # E-stop interlock drops motor run bit
        await drv.write("B3:0/7", 1)
        assert (await drv.read(["B3:0/1", "B3:0/7"])) == {"B3:0/1": 0, "B3:0/7": 1}

        # Fault mode persists across reconnect attempts until explicitly cleared
        drv.set_fault_mode(True, "Cable unplugged")
        assert drv.connected is False
        with pytest.raises(PLCDriverError, match="Cable unplugged"):
            await drv.connect()
        with pytest.raises(PLCDriverError, match="Cable unplugged"):
            await drv.read(["N7:10"])

        drv.set_fault_mode(False)
        assert drv.connected is True
        await drv.disconnect()
        assert drv.connected is False

    asyncio.run(_run())


def test_pycomm3_dhplus_driver_uses_executor_and_routing_path():
    main_thread_id = threading.get_ident()
    observed_threads: list[int] = []
    observed_calls: list[tuple] = []

    class FakeSLCDriver:
        def __init__(self, path: str, init_tags: bool = False):
            self.path = path
            self.init_tags = init_tags
            self._cfg = {}
            observed_calls.append(("init", path, init_tags))

        def open(self) -> bool:
            observed_threads.append(threading.get_ident())
            observed_calls.append(("open", self.path))
            return True

        def close(self) -> None:
            observed_calls.append(("close",))

        def read(self, *tags):
            observed_threads.append(threading.get_ident())
            observed_calls.append(("read", tags))
            if len(tags) == 1:
                return SimpleNamespace(tag=tags[0], value=123, error=None)
            return [SimpleNamespace(tag=t, value=idx + 10, error=None) for idx, t in enumerate(tags)]

        def write(self, pair):
            observed_threads.append(threading.get_ident())
            observed_calls.append(("write", pair))
            return SimpleNamespace(tag=pair[0], value=pair[1], error=None)

    async def _run():
        drv = Pycomm3DHPlusDriver(
            path="192.168.1.10/bp/3/a/12",
            init_tags=False,
            timeout=3.0,
            slc_driver_cls=FakeSLCDriver,
        )
        await drv.connect()
        assert drv.connected is True

        # Single read
        single = await drv.read(["N7:10"])
        assert single == {"N7:10": 123}

        # Batch read
        batch = await drv.read(["N7:10", "B3:0/1", "F8:2"])
        assert batch == {"N7:10": 10, "B3:0/1": 11, "F8:2": 12}

        # Write
        assert await drv.write("B3:0/2", 1) is True
        await drv.disconnect()
        assert drv.connected is False

    asyncio.run(_run())
    assert ("init", "192.168.1.10/bp/3/a/12", False) in observed_calls
    # Confirm every blocking SLCDriver call ran off the asyncio event-loop thread
    assert observed_threads and all(tid != main_thread_id for tid in observed_threads)


def test_opcua_driver_topic_prefix_and_operations():
    requested_nodes: list[str] = []

    class FakeNode:
        def __init__(self, node_id: str, store: dict):
            self.node_id = node_id
            self.store = store

        async def read_value(self):
            return self.store.get(self.node_id, 0)

        async def write_value(self, val):
            # Handle either raw scalar or asyncua DataValue(Variant(x))
            raw = val.Value.Value if hasattr(val, "Value") and hasattr(val.Value, "Value") else val
            self.store[self.node_id] = raw

    class FakeClient:
        def __init__(self, url: str, timeout: float = 5.0):
            self.url = url
            self.timeout = timeout
            self.store = {"ns=2;s=[Line4_PLC5]N7:10": 1450}

        async def connect(self):
            return None

        async def disconnect(self):
            return None

        def get_node(self, node_id: str):
            requested_nodes.append(node_id)
            return FakeNode(node_id, self.store)

    async def _run():
        drv = OpcUaDriver(
            endpoint="opc.tcp://192.168.1.20:4840",
            namespace_index=2,
            topic_prefix="[Line4_PLC5]",
            client_cls=FakeClient,
        )
        assert drv.format_node_id("N7:10") == "ns=2;s=[Line4_PLC5]N7:10"
        assert drv.format_node_id("B3:0/1") == "ns=2;s=[Line4_PLC5]B3:0/1"

        await drv.connect()
        assert (await drv.read(["N7:10"])) == {"N7:10": 1450}
        assert await drv.write("B3:0/1", 1) is True
        assert (await drv.read(["B3:0/1"])) == {"B3:0/1": 1}
        await drv.disconnect()

    asyncio.run(_run())
    assert "ns=2;s=[Line4_PLC5]N7:10" in requested_nodes
    assert "ns=2;s=[Line4_PLC5]B3:0/1" in requested_nodes


def test_pycomm3_dhrio_multi_plc_routing_octal_normalization_and_read_only():
    from runtime.drivers.pycomm3_dhplus import (
        build_dhrio_path,
        encode_plc5_logical_address,
        normalize_dhrio_path,
        normalize_slc_address,
        parse_plc5_address,
    )

    # Path & octal node helpers (octal 21 = decimal 17, octal 22 = decimal 18)
    assert normalize_dhrio_path("192.168.1.10/bp/3/a/2") == "192.168.1.10/bp/3/dhrio-a/2"
    assert normalize_dhrio_path("192.168.1.10/bp/3/b/17") == "192.168.1.10/bp/3/dhrio-b/17"
    assert build_dhrio_path("192.168.1.10", 3, "a", "21", octal=True) == "192.168.1.10/bp/3/dhrio-a/17"
    assert build_dhrio_path("192.168.1.10", 3, "b", "21", octal=False) == "192.168.1.10/bp/3/dhrio-b/21"

    # B<file>/<bit> normalization fixes pycomm3 float-division bug
    assert normalize_slc_address("B10/33") == "B10:2/1"
    assert normalize_slc_address("B300/106") == "B300:6/10"

    # PLC-5 address parsing & >255 file logical binary address encoding
    p5 = parse_plc5_address("B300/106")
    assert p5["file_type"] == "B" and p5["file_number"] == 300 and p5["element"] == 6 and p5["bit"] == 10
    assert encode_plc5_logical_address(300, 6) == b"\x07\x00\xff\x2c\x01\x06"
    assert encode_plc5_logical_address(7, 10) == b"\x07\x00\x07\x0a"

    opened_paths: list[str] = []
    read_log: list[tuple[str, tuple]] = []

    class FakeMultiSLC:
        def __init__(self, path: str, init_tags: bool = False):
            self.path = path
            self._cfg = {}

        def open(self) -> bool:
            opened_paths.append(self.path)
            return True

        def close(self) -> None:
            pass

        def read(self, *tags):
            read_log.append((self.path, tags))
            if len(tags) == 1:
                return SimpleNamespace(tag=tags[0], value=42, error=None)
            return [SimpleNamespace(tag=t, value=100 + i, error=None) for i, t in enumerate(tags)]

        def write(self, pair):
            return SimpleNamespace(tag=pair[0], value=pair[1], error=None)

    async def _run():
        drv = Pycomm3DHPlusDriver(
            gateway_ip="192.168.1.10",
            dhrio_slot=3,
            dhrio_channel="a",
            dhplus_nodes_octal=True,
            default_plc="PLC1",
            plcs={
                "PLC1": {"plc_type": "plc5", "dhplus_node": "2"},
                "PLC2": {"plc_type": "slc500", "dhplus_node": "21"},
            },
            read_only=True,
            slc_driver_cls=FakeMultiSLC,
        )
        await drv.connect()
        assert opened_paths == [
            "192.168.1.10/bp/3/dhrio-a/2",
            "192.168.1.10/bp/3/dhrio-a/17",
        ]

        vals = await drv.read(["N7:10", "PLC2.B10/33"])
        assert vals == {"N7:10": 42, "PLC2.B10/33": 42}
        # Verify B10/33 was normalized to B10:2/1 and routed to PLC2 (decimal 17 = octal 21)
        assert ("192.168.1.10/bp/3/dhrio-a/2", ("N7:10",)) in read_log
        assert ("192.168.1.10/bp/3/dhrio-a/17", ("B10:2/1",)) in read_log

        # Read-only shadow lock MUST reject all writes
        with pytest.raises(PLCDriverError, match="Read-only shadow mode"):
            await drv.write("PLC2.B10/33", 1)

        await drv.disconnect()

    asyncio.run(_run())

