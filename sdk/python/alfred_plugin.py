"""Alfred process-plugin SDK for Python.

Single file, stdlib only, asyncio. Copy it next to your plugin (or put it on
PYTHONPATH) and write::

    from alfred_plugin import Plugin

    p = Plugin()

    @p.on_init
    async def init(config):
        global light
        light = await p.entity(domain="light", unique_id="desk", name="Desk",
                               state="off")

    @p.service("light", "turn_on")
    async def turn_on(call):
        await light.set("on", brightness=call.data.get("brightness", 255))

    @p.service("light", "turn_off")
    async def turn_off(call):
        await light.set("off")

    p.run()

Protocol: JSON-RPC 2.0, one JSON object per line on stdin/stdout (see
docs/plugins.md). stdout is reserved for the protocol: after ``Plugin()`` is
created ``sys.stdout`` points at stderr, so ``print()`` ends up in the plugin
log instead of corrupting the wire.
"""

from __future__ import annotations

import asyncio
import inspect
import itertools
import json
import os
import signal
import sys
import traceback
from dataclasses import dataclass, field
from typing import Any, Awaitable, Callable, Dict, List, Optional

__all__ = [
    "Plugin",
    "Entity",
    "ServiceCall",
    "RpcError",
    "ENTITY_DOMAINS",
]

__version__ = "0.1.0"

# Domains that the hub knows as entity domains. Services in these domains that
# target entities owned by the plugin are routed to the plugin automatically,
# so the SDK does not announce them via `services` / `register_service`
# (unless `register=True` is passed to `@p.service`).
ENTITY_DOMAINS = frozenset(
    """light switch fan cover climate lock media_player sensor binary_sensor
    button number select input_boolean scene script automation camera weather
    sun person device_tracker siren vacuum water_heater humidifier text
    """.split()
)

JSONRPC_PARSE_ERROR = -32700
JSONRPC_INVALID_REQUEST = -32600
JSONRPC_METHOD_NOT_FOUND = -32601
JSONRPC_INVALID_PARAMS = -32602
JSONRPC_SERVER_ERROR = -32000


class RpcError(Exception):
    """A JSON-RPC error, either received from the hub or raised by a handler."""

    def __init__(self, message: str, code: int = JSONRPC_SERVER_ERROR, data: Any = None):
        super().__init__(message)
        self.code = code
        self.message = message
        self.data = data

    def to_json(self) -> dict:
        err = {"code": self.code, "message": self.message}
        if self.data is not None:
            err["data"] = self.data
        return err


@dataclass
class ServiceCall:
    """An incoming `call_service` request routed to this plugin."""

    domain: str
    service: str
    entity_ids: List[str] = field(default_factory=list)
    data: Dict[str, Any] = field(default_factory=dict)
    context: Any = None

    @property
    def name(self) -> str:
        return f"{self.domain}.{self.service}"


class Entity:
    """Handle to an entity registered by this plugin."""

    def __init__(self, plugin: "Plugin", entity_id: str, unique_id: str, domain: str):
        self._plugin = plugin
        self.entity_id = entity_id
        self.unique_id = unique_id
        self.domain = domain
        self.state: Any = None
        self.attributes: Dict[str, Any] = {}

    async def set(self, state: Any, merge: bool = True, **attributes: Any) -> dict:
        """Publish a new state. ``attributes`` are merged into the existing
        attributes unless ``merge=False``. Returns the hub's ``State``."""
        if not isinstance(state, str):
            state = _state_str(state)
        result = await self._plugin.set_state(self.entity_id, state, attributes, merge=merge)
        self.state = state
        self.attributes = {**self.attributes, **attributes} if merge else dict(attributes)
        return result

    async def remove(self) -> None:
        await self._plugin.request("remove_entity", {"entity_id": self.entity_id})
        self._plugin._entities.pop(self.entity_id, None)

    def __repr__(self) -> str:
        return f"<Entity {self.entity_id} state={self.state!r}>"


def _state_str(v: Any) -> str:
    if v is None:
        return "unknown"
    if v is True:
        return "on"
    if v is False:
        return "off"
    if isinstance(v, float):
        return f"{v:g}" if abs(v) < 1e15 else str(v)
    return str(v)


class _Log:
    """``p.log.info("...")`` → `log` notification to the hub (falls back to
    stderr before the protocol is up)."""

    def __init__(self, plugin: "Plugin"):
        self._p = plugin

    def _emit(self, level: str, msg: Any, *args: Any) -> None:
        text = str(msg) % args if args else str(msg)
        self._p._notify_nowait("log", {"level": level, "message": text})

    def debug(self, msg: Any, *args: Any) -> None:
        self._emit("debug", msg, *args)

    def info(self, msg: Any, *args: Any) -> None:
        self._emit("info", msg, *args)

    def warn(self, msg: Any, *args: Any) -> None:
        self._emit("warn", msg, *args)

    warning = warn

    def error(self, msg: Any, *args: Any) -> None:
        self._emit("error", msg, *args)

    def exception(self, msg: Any, *args: Any) -> None:
        self._emit("error", (str(msg) % args if args else str(msg)) + "\n" + traceback.format_exc())


class _Store:
    """Persistent per-plugin key/value store kept by the hub."""

    def __init__(self, plugin: "Plugin"):
        self._p = plugin

    async def get(self, key: str, default: Any = None) -> Any:
        result = await self._p.request("store_get", {"key": key})
        # The hub may answer either with the raw value or `{ "value": ... }`.
        if isinstance(result, dict) and set(result.keys()) == {"value"}:
            result = result["value"]
        return default if result is None else result

    async def set(self, key: str, value: Any) -> None:
        await self._p.request("store_set", {"key": key, "value": value})


Handler = Callable[..., Awaitable[Any]]


class Plugin:
    """The plugin runtime. Create one per process, register handlers with the
    decorators, then call :meth:`run`."""

    def __init__(self, request_timeout: float = 30.0):
        self.request_timeout = request_timeout
        self.config: Dict[str, Any] = {}
        self.plugin_id: Optional[str] = None
        self.hub_version: Optional[str] = None
        self.config_dir: Optional[str] = None
        self.log = _Log(self)
        self.store = _Store(self)

        self._ids = itertools.count(1)
        self._pending: Dict[int, asyncio.Future] = {}
        self._services: Dict[tuple, dict] = {}
        self._init_handler: Optional[Handler] = None
        self._shutdown_handlers: List[Handler] = []
        self._config_handlers: List[Handler] = []
        self._subscriptions: Dict[int, Handler] = {}
        self._entities: Dict[str, Entity] = {}
        self._tasks: set = set()
        self._loop: Optional[asyncio.AbstractEventLoop] = None
        self._stopping: Optional[asyncio.Event] = None
        self._exit_code = 0
        self._shutting_down = False

        # stdout belongs to the protocol. Keep a private handle and point
        # sys.stdout at stderr so print() can't corrupt the wire.
        self._out = sys.stdout.buffer
        if sys.stdout is sys.__stdout__:
            sys.stdout = sys.stderr

    # ------------------------------------------------------------------ decorators

    def on_init(self, fn: Handler) -> Handler:
        """``async def init(config)`` — runs once after `initialize`."""
        self._init_handler = fn
        return fn

    def on_shutdown(self, fn: Handler) -> Handler:
        """``async def bye()`` — runs on `shutdown` / stdin EOF / SIGTERM."""
        self._shutdown_handlers.append(fn)
        return fn

    def on_config_updated(self, fn: Handler) -> Handler:
        """``async def changed(config)`` — user edited options in the UI."""
        self._config_handlers.append(fn)
        return fn

    def service(
        self,
        domain: str,
        service: str,
        *,
        name: Optional[str] = None,
        description: str = "",
        fields: Optional[dict] = None,
        register: Optional[bool] = None,
    ) -> Callable[[Handler], Handler]:
        """Handle ``domain.service``. ``service="*"`` matches any service of the
        domain. ``async def handler(call: ServiceCall) -> any``; the return value
        is passed back to the caller as ``response``.

        ``register`` controls whether the service is announced to the hub
        (initialize result ``services``). Default: announce unless ``domain`` is
        a standard entity domain (``light.turn_on`` for your own lights is
        routed to you anyway)."""

        def deco(fn: Handler) -> Handler:
            announce = register if register is not None else (domain not in ENTITY_DOMAINS and service != "*")
            desc = {
                "domain": domain,
                "service": service,
                "name": name or service.replace("_", " ").capitalize(),
                "description": description,
                "fields": fields or {},
            }
            self._services[(domain, service)] = {"fn": fn, "desc": desc, "announce": announce}
            return fn

        return deco

    # ------------------------------------------------------------------ hub API

    async def entity(
        self,
        domain: str,
        unique_id: str,
        name: str,
        *,
        entity_id: Optional[str] = None,
        icon: Optional[str] = None,
        device: Optional[dict] = None,
        area: Optional[str] = None,
        state: Any = None,
        **attributes: Any,
    ) -> Entity:
        """Register (or re-register) an entity and return its handle."""
        params: Dict[str, Any] = {"unique_id": unique_id, "domain": domain, "name": name}
        if entity_id:
            params["entity_id"] = entity_id
        if icon:
            params["icon"] = icon
        if device:
            params["device"] = device
        if area:
            params["area"] = area
        if attributes:
            params["attributes"] = attributes
        if state is not None:
            params["state"] = state if isinstance(state, str) else _state_str(state)
        result = await self.request("register_entity", params)
        eid = result["entity_id"] if isinstance(result, dict) else str(result)
        ent = Entity(self, eid, unique_id, domain)
        ent.state = params.get("state")
        ent.attributes = dict(attributes)
        self._entities[eid] = ent
        return ent

    async def set_state(self, entity_id: str, state: Any, attributes: Optional[dict] = None, merge: bool = True) -> dict:
        params: Dict[str, Any] = {
            "entity_id": entity_id,
            "state": state if isinstance(state, str) else _state_str(state),
            "merge": merge,
        }
        if attributes:
            params["attributes"] = attributes
        return await self.request("set_state", params)

    async def call_service(
        self,
        service: str,
        data: Optional[dict] = None,
        *,
        target: Optional[dict] = None,
        entity_id: Any = None,
    ) -> Any:
        """``await p.call_service("light.turn_on", {"brightness": 100}, entity_id="light.x")``.
        Returns ``{"changed_states", "response"}``."""
        domain, _, svc = service.partition(".")
        if not svc:
            raise ValueError("service must be 'domain.service'")
        params: Dict[str, Any] = {"domain": domain, "service": svc, "data": data or {}}
        if entity_id is not None:
            target = {**(target or {}), "entity_id": entity_id}
        if target:
            params["target"] = target
        return await self.request("call_service", params)

    async def get_state(self, entity_id: str) -> Optional[dict]:
        return await self.request("get_state", {"entity_id": entity_id})

    async def get_states(self, domain: Optional[str] = None) -> List[dict]:
        return await self.request("get_states", {"domain": domain} if domain else {})

    async def fire_event(self, event_type: str, data: Optional[dict] = None) -> None:
        await self.request("fire_event", {"event_type": event_type, "data": data or {}})

    async def subscribe(self, event_type: Optional[str], handler: Handler) -> int:
        """Subscribe to hub events (``None`` = all). ``handler(event)`` gets the
        full Event dict. Returns the subscription id."""

        def bind(result: Any) -> None:
            # Runs in the reader before the response is delivered, so events
            # that arrive right after the response are never dropped.
            sub = result["subscription"] if isinstance(result, dict) else result
            self._subscriptions[int(sub)] = handler

        result = await self.request(
            "subscribe_events", {"event_type": event_type} if event_type else {}, _on_result=bind
        )
        return int(result["subscription"] if isinstance(result, dict) else result)

    async def register_service(self, domain: str, service: str, handler: Handler, **desc: Any) -> None:
        """Register a service at runtime (after init)."""
        self.service(domain, service, register=True, **desc)(handler)
        await self.request("register_service", self._services[(domain, service)]["desc"])

    # ------------------------------------------------------------------ JSON-RPC core

    async def request(self, method: str, params: Any = None, *, timeout: Optional[float] = None, _on_result=None) -> Any:
        """Send a request to the hub and await its result (raises RpcError)."""
        loop = asyncio.get_running_loop()
        rid = next(self._ids)
        fut = loop.create_future()
        fut._alfred_on_result = _on_result  # type: ignore[attr-defined]
        self._pending[rid] = fut
        self._send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params if params is not None else {}})
        try:
            return await asyncio.wait_for(fut, timeout or self.request_timeout)
        except asyncio.TimeoutError:
            raise RpcError(f"timeout waiting for hub reply to {method}", JSONRPC_SERVER_ERROR) from None
        finally:
            self._pending.pop(rid, None)

    def notify(self, method: str, params: Any = None) -> None:
        self._send({"jsonrpc": "2.0", "method": method, "params": params if params is not None else {}})

    _notify_nowait = notify

    def _send(self, msg: dict) -> None:
        line = json.dumps(msg, separators=(",", ":"), default=str) + "\n"
        try:
            self._out.write(line.encode())
            self._out.flush()
        except (BrokenPipeError, ValueError):
            # hub went away
            if self._stopping is not None:
                self._stopping.set()

    def _spawn(self, coro: Awaitable[Any]) -> None:
        task = asyncio.ensure_future(coro)
        self._tasks.add(task)
        task.add_done_callback(self._tasks.discard)

    async def _handle_line(self, line: bytes) -> None:
        try:
            msg = json.loads(line)
        except ValueError:
            self._send({"jsonrpc": "2.0", "id": None, "error": {"code": JSONRPC_PARSE_ERROR, "message": "parse error"}})
            return
        if not isinstance(msg, dict):
            return
        if "method" in msg:
            if "id" in msg and msg["id"] is not None:
                self._spawn(self._handle_request(msg["id"], msg["method"], msg.get("params") or {}))
            else:
                self._spawn(self._handle_notification(msg["method"], msg.get("params") or {}))
            return
        # response
        fut = self._pending.get(msg.get("id"))  # type: ignore[arg-type]
        if fut is None or fut.done():
            return
        if "error" in msg and msg["error"] is not None:
            err = msg["error"]
            fut.set_exception(RpcError(err.get("message", "error"), err.get("code", JSONRPC_SERVER_ERROR), err.get("data")))
        else:
            result = msg.get("result")
            hook = getattr(fut, "_alfred_on_result", None)
            if hook:
                try:
                    hook(result)
                except Exception:  # noqa: BLE001
                    traceback.print_exc()
            fut.set_result(result)

    async def _handle_request(self, rid: Any, method: str, params: dict) -> None:
        try:
            if method == "initialize":
                result = self._on_initialize(params)
            elif method == "call_service":
                result = await self._on_call_service(params)
            elif method == "shutdown":
                self._send({"jsonrpc": "2.0", "id": rid, "result": {}})
                await self._shutdown()
                return
            elif method == "ping":
                result = {}
            else:
                raise RpcError(f"method not found: {method}", JSONRPC_METHOD_NOT_FOUND)
            self._send({"jsonrpc": "2.0", "id": rid, "result": result})
        except RpcError as e:
            self._send({"jsonrpc": "2.0", "id": rid, "error": e.to_json()})
        except Exception as e:  # noqa: BLE001
            traceback.print_exc()
            self._send({"jsonrpc": "2.0", "id": rid, "error": {"code": JSONRPC_SERVER_ERROR, "message": f"{type(e).__name__}: {e}"}})

    async def _handle_notification(self, method: str, params: dict) -> None:
        try:
            if method == "event":
                handler = self._subscriptions.get(params.get("subscription"))  # type: ignore[arg-type]
                if handler is not None:
                    await _maybe_await(handler(params.get("event")))
            elif method == "config_updated":
                self.config = params.get("config") or {}
                for h in self._config_handlers:
                    await _maybe_await(h(self.config))
        except Exception:  # noqa: BLE001
            self.log.exception(f"error handling {method}")

    def _on_initialize(self, params: dict) -> dict:
        self.config = params.get("config") or {}
        self.plugin_id = params.get("plugin_id")
        self.hub_version = params.get("hub_version")
        self.config_dir = params.get("config_dir")
        # Reply first, then run the user's init: entity registration inside
        # on_init then never depends on the hub accepting requests before the
        # initialize response.
        if self._init_handler is not None:
            self._spawn(self._run_init())
        return {"services": [s["desc"] for s in self._services.values() if s["announce"]]}

    async def _run_init(self) -> None:
        try:
            await _maybe_await(self._init_handler(self.config))  # type: ignore[misc]
        except Exception:  # noqa: BLE001
            self.log.exception("on_init failed")
            self._exit_code = 1
            await self._shutdown()

    async def _on_call_service(self, params: dict) -> Any:
        domain, service = params.get("domain", ""), params.get("service", "")
        entry = self._services.get((domain, service)) or self._services.get((domain, "*"))
        if entry is None:
            raise RpcError(f"service not handled by plugin: {domain}.{service}", JSONRPC_METHOD_NOT_FOUND)
        ids = params.get("entity_ids") or []
        if isinstance(ids, str):
            ids = [ids]
        call = ServiceCall(domain, service, list(ids), params.get("data") or {}, params.get("context"))
        return await _maybe_await(entry["fn"](call))

    async def _shutdown(self) -> None:
        if self._stopping is None or self._stopping.is_set() or self._shutting_down:
            return
        self._shutting_down = True
        for h in self._shutdown_handlers:
            try:
                await asyncio.wait_for(_maybe_await(h()), 4.0)
            except Exception:  # noqa: BLE001
                traceback.print_exc()
        self._stopping.set()

    # ------------------------------------------------------------------ main loop

    async def run_async(self) -> int:
        self._loop = asyncio.get_running_loop()
        self._stopping = asyncio.Event()
        reader = asyncio.StreamReader(limit=16 * 1024 * 1024)
        await self._loop.connect_read_pipe(lambda: asyncio.StreamReaderProtocol(reader), sys.stdin)

        for sig in (signal.SIGTERM, signal.SIGINT):
            try:
                self._loop.add_signal_handler(sig, lambda: self._spawn(self._shutdown()))
            except (NotImplementedError, RuntimeError):
                pass

        async def read_loop() -> None:
            while True:
                line = await reader.readline()
                if not line:
                    break  # EOF: hub is gone
                if line.strip():
                    await self._handle_line(line)
            await self._shutdown()

        rl = asyncio.ensure_future(read_loop())
        await self._stopping.wait()
        rl.cancel()
        for t in list(self._tasks):
            if t is not asyncio.current_task():
                t.cancel()
        await asyncio.gather(*self._tasks, return_exceptions=True)
        for fut in self._pending.values():
            if not fut.done():
                fut.cancel()
        return self._exit_code

    def run(self) -> None:
        """Run until the hub sends `shutdown` or closes stdin. Never returns."""
        try:
            code = asyncio.run(self.run_async())
        except KeyboardInterrupt:
            code = 0
        sys.stderr.flush()
        os._exit(code)

    # convenience -----------------------------------------------------------

    def create_task(self, coro: Awaitable[Any]) -> "asyncio.Task":
        """Start a background task that is cancelled on shutdown and whose
        exceptions are logged."""

        async def wrapper() -> None:
            try:
                await coro
            except asyncio.CancelledError:
                raise
            except Exception:  # noqa: BLE001
                self.log.exception("background task failed")

        task = asyncio.ensure_future(wrapper())
        self._tasks.add(task)
        task.add_done_callback(self._tasks.discard)
        return task

    def every(self, seconds: float, fn: Handler, *, immediately: bool = True) -> "asyncio.Task":
        """Call ``fn()`` every ``seconds`` (errors are logged, loop continues)."""

        async def loop() -> None:
            if not immediately:
                await asyncio.sleep(seconds)
            while True:
                try:
                    await _maybe_await(fn())
                except asyncio.CancelledError:
                    raise
                except Exception:  # noqa: BLE001
                    self.log.exception("periodic task failed")
                await asyncio.sleep(seconds)

        return self.create_task(loop())


async def _maybe_await(v: Any) -> Any:
    if inspect.isawaitable(v):
        return await v
    return v
