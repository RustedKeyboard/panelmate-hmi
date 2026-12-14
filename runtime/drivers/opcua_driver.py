"""OPC UA driver stub using asyncua for future Ethernet / FactoryTalk Linx Gateway migration."""

from __future__ import annotations

from typing import Any

from .base import BaseDriver, PLCDriverError

try:
    from asyncua import Client as OpcUaClient
    from asyncua import ua
except ImportError:  # pragma: no cover - optional runtime dependency fallback
    OpcUaClient = None  # type: ignore[assignment,misc]
    ua = None  # type: ignore[assignment]


class OpcUaDriver(BaseDriver):
    """Transport-agnostic OPC UA driver stub built on ``asyncua``.

    Translates canonical PLC addresses from ``project.json`` (e.g. ``N7:10``,
    ``B3:0/1``) into OPC UA string NodeIds by prepending the configured
    FactoryTalk Linx / OPC topic prefix (e.g. ``ns=2;s=[Line4_PLC5]N7:10``).
    """

    driver_name = "opcua"

    def __init__(
        self,
        endpoint: str,
        namespace_index: int = 2,
        topic_prefix: str = "[TopicName]",
        timeout: float = 5.0,
        client_cls: Any | None = None,
    ) -> None:
        super().__init__()
        self.endpoint = endpoint
        self.namespace_index = namespace_index
        self.topic_prefix = topic_prefix
        self.timeout = timeout
        self._client_cls = client_cls or OpcUaClient
        self._client: Any | None = None

    def format_node_id(self, address: str) -> str:
        """Build an OPC UA string NodeId with the configured topic prefix."""
        clean_addr = address.strip()
        prefix = self.topic_prefix or ""
        return f"ns={self.namespace_index};s={prefix}{clean_addr}"

    async def connect(self) -> None:
        if self._client_cls is None:
            self._connected = False
            self._last_error = "asyncua is not installed"
            raise PLCDriverError("asyncua is not installed. Install with: pip install asyncua")

        try:
            self._client = self._client_cls(url=self.endpoint, timeout=self.timeout)
            await self._client.connect()
            self._connected = True
            self._last_error = None
        except Exception as exc:
            self._connected = False
            self._last_error = str(exc)
            self._client = None
            raise PLCDriverError(f"OPC UA connect failed ({self.endpoint}): {exc}") from exc

    async def disconnect(self) -> None:
        if self._client is not None:
            try:
                await self._client.disconnect()
            except Exception:
                pass
            finally:
                self._client = None
        self._connected = False

    async def read(self, addresses: list[str]) -> dict[str, Any]:
        if not self._connected or self._client is None:
            raise PLCDriverError(f"OPC UA driver not connected to {self.endpoint}")
        if not addresses:
            return {}

        try:
            nodes = [self._client.get_node(self.format_node_id(addr)) for addr in addresses]
            if hasattr(self._client, "read_values"):
                values = await self._client.read_values(nodes)
            else:
                values = [await node.read_value() for node in nodes]
            return dict(zip(addresses, values))
        except Exception as exc:
            self._connected = False
            self._last_error = str(exc)
            raise PLCDriverError(f"OPC UA read error: {exc}") from exc

    async def write(self, address: str, value: Any) -> bool:
        if not self._connected or self._client is None:
            raise PLCDriverError(f"OPC UA driver not connected to {self.endpoint}")
        try:
            node = self._client.get_node(self.format_node_id(address))
            if ua is not None and hasattr(ua, "DataValue") and hasattr(ua, "Variant"):
                await node.write_value(ua.DataValue(ua.Variant(value)))
            else:
                await node.write_value(value)
            return True
        except Exception as exc:
            self._connected = False
            self._last_error = str(exc)
            raise PLCDriverError(f"OPC UA write error ({address}): {exc}") from exc

    def get_status(self) -> dict[str, Any]:
        status = super().get_status()
        status["endpoint"] = self.endpoint
        status["topic_prefix"] = self.topic_prefix
        status["namespace_index"] = self.namespace_index
        return status
