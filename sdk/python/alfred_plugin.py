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

Scope: the hub lets a plugin write only entities it registered. Calling hub
services, firing / subscribing to events and reading other entities' states
must be declared in ``plugin.toml`` (``call_services``, ``fire_events``,
``subscribe_events``, ``read_states``); undeclared requests raise an error
naming the missing entry (docs/plugins.md, "Scope").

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
    "Entry",
    "Flow",
    "ServiceCall",
    "RpcError",
    "AuthFailed",
    "ENTITY_DOMAINS",
    "API_VERSION",
]

__version__ = "0.3.0"

# Plugin protocol major this SDK speaks (manifest `api = "2"`). Against a v1
# hub the v2 extras (entries, flows, entity v2 fields) are simply unused.
API_VERSION = 2

# Entity metadata the v2 hub takes as first-class `register_entity` fields
# (v1 hubs get them as plain attributes).
ENTITY_V2_FIELDS = frozenset(
    """device_class unit_of_measurement state_class entity_category translation_key
    supported_features suggested_display_precision options""".split()
)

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


class AuthFailed(RpcError):
    """Raise from ``on_setup_entry`` (or a flow) when the hub-side credentials
    are rejected: the entry waits for the user's Reconnect (state
    ``reauth_required``) instead of being retried."""

    def __init__(self, message: str = "credentials rejected"):
        super().__init__(f"reauth required: {message}")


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


class Entry:
    """A config entry handed to ``@p.on_setup_entry`` (SDK v2, ``multi_entry``)."""

    def __init__(self, plugin: "Plugin", entry_id: str, title: str, options: Dict[str, Any]):
        self._plugin = plugin
        self.entry_id = entry_id
        self.title = title
        self.options = options
        self.entities: Dict[str, Entity] = {}
        self.tasks: List[asyncio.Task] = []
        self.data: Dict[str, Any] = {}  # free per-entry state for the plugin

    async def entity(self, domain: str, unique_id: str, name: str, **kw: Any) -> Entity:
        """Register an entity belonging to this entry (unloading the entry
        marks it unavailable; deleting the entry removes it)."""
        ent = await self._plugin.entity(domain, unique_id, name, entry_id=self.entry_id, **kw)
        self.entities[ent.entity_id] = ent
        return ent

    def every(self, seconds: float, fn: "Handler", *, immediately: bool = True) -> "asyncio.Task":
        """Periodic task cancelled when the entry is unloaded."""
        t = self._plugin.every(seconds, fn, immediately=immediately)
        self.tasks.append(t)
        return t

    def __repr__(self) -> str:
        return f"<Entry {self.entry_id} {self.title!r}>"


class Flow:
    """One setup flow in progress (``@p.flow_step``).

    ``source``: ``user`` / ``discovery`` start at step ``user``; entry flows
    (``reauth``, ``reconfigure``, ``options``) start at the step named like the
    source and carry ``entry`` (``{entry_id, title, options}``). Their
    ``create_entry`` result updates that entry (options merged, same id)."""

    def __init__(self, flow_id: str, source: str, discovery: Dict[str, Any], entries: List[dict],
                 entry: Optional[dict] = None):
        self.flow_id = flow_id
        self.source = source
        self.discovery = discovery or {}
        self.entries = entries or []
        self.entry: Optional[dict] = entry
        self.context: Dict[str, Any] = {}  # kept between steps

    def update_entry(self, data: Dict[str, Any]) -> dict:
        """Entry flows: finish by merging ``data`` into the entry's options."""
        return Flow.create_entry((self.entry or {}).get("title") or "Entry", data)

    def configured(self, key: str, value: Any) -> bool:
        """An existing entry has ``options[key] == value``."""
        return any((e.get("options") or {}).get(key) == value for e in self.entries)

    # ---- results
    @staticmethod
    def form(step_id: str, schema: Optional[dict] = None, *, errors: Optional[dict] = None,
             description: Optional[str] = None, last_step: Optional[bool] = None,
             title: Optional[str] = None, total_steps: Optional[int] = None) -> dict:
        """A form. Multi-step: ``last_step`` (submit finishes), ``title`` (step header),
        ``total_steps`` ("Step 2 of 3"). The hub keeps earlier steps for Back."""
        r: Dict[str, Any] = {"type": "form", "step_id": step_id,
                             "schema": schema or {"type": "object", "properties": {}}}
        if errors:
            r["errors"] = errors
        if description:
            r["description"] = description
        if last_step is not None:
            r["last_step"] = last_step
        return Flow._step(r, title, total_steps)

    @staticmethod
    def menu(step_id: str, options: Any, *, description: Optional[str] = None,
             title: Optional[str] = None, total_steps: Optional[int] = None) -> dict:
        """A menu: ``["a", "b"]``, ``[{"id", "label"}]`` or ``{"a": "Label"}`` (shown sorted by id);
        the pick is the next step id (its handler runs with ``data`` None)."""
        r = {"type": "menu", "step_id": step_id, "options": options}
        if description:
            r["description"] = description
        return Flow._step(r, title, total_steps)

    @staticmethod
    def _step(r: Dict[str, Any], title: Optional[str], total_steps: Optional[int]) -> Dict[str, Any]:
        if title:
            r["title"] = title
        if total_steps:
            r["total_steps"] = total_steps
        return r

    @staticmethod
    def progress(step_id: str, action: str = "", *, description: Optional[str] = None) -> dict:
        r = {"type": "progress", "step_id": step_id, "progress_action": action}
        if description:
            r["description"] = description
        return r

    @staticmethod
    def external(step_id: str, url: str, *, description: Optional[str] = None) -> dict:
        r = {"type": "external", "step_id": step_id, "url": url}
        if description:
            r["description"] = description
        return r

    @staticmethod
    def create_entry(title: str, data: Dict[str, Any]) -> dict:
        return {"type": "create_entry", "title": title, "data": data}

    @staticmethod
    def abort(reason: str, description: Optional[str] = None) -> dict:
        r = {"type": "abort", "reason": reason}
        if description:
            r["description"] = description
        return r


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
        self.hub_api: int = 1
        self.entries: Dict[str, Entry] = {}
        self.config_dir: Optional[str] = None
        self.log = _Log(self)
        self.store = _Store(self)

        self._ids = itertools.count(1)
        self._pending: Dict[int, asyncio.Future] = {}
        self._services: Dict[tuple, dict] = {}
        self._init_handler: Optional[Handler] = None
        self._shutdown_handlers: List[Handler] = []
        self._config_handlers: List[Handler] = []
        self._setup_entry_handler: Optional[Handler] = None
        self._unload_entry_handler: Optional[Handler] = None
        self._diagnostics_handler: Optional[Handler] = None
        self._flow_steps: Dict[str, Handler] = {}
        self._flows: Dict[str, Flow] = {}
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

    def on_setup_entry(self, fn: Handler) -> Handler:
        """``async def setup(entry: Entry)`` — SDK v2: set up one config entry
        (register its entities with ``entry.entity(...)``). Raise to report a
        failure (the hub retries with back-off unless it looks like bad credentials)."""
        self._setup_entry_handler = fn
        return fn

    def on_unload_entry(self, fn: Handler) -> Handler:
        """``async def unload(entry: Entry)`` — extra cleanup; the SDK already
        cancels ``entry.every`` tasks."""
        self._unload_entry_handler = fn
        return fn

    def on_diagnostics(self, fn: Handler) -> Handler:
        """``async def diag(entry: Optional[Entry]) -> dict`` — support data for
        "Download diagnostics". The hub redacts secrets again."""
        self._diagnostics_handler = fn
        return fn

    def flow_step(self, step_id: str) -> Callable[[Handler], Handler]:
        """``@p.flow_step("user") async def user(flow: Flow, input: dict | None) -> dict``.
        ``input`` is ``None`` when the step is shown, the submitted values when
        submitted. Return ``Flow.form / menu / progress / external / create_entry / abort``.
        Needs ``config_flow = true`` in plugin.toml."""

        def deco(fn: Handler) -> Handler:
            self._flow_steps[step_id] = fn
            return fn

        return deco

    def service(
        self,
        domain: str,
        service: str,
        *,
        name: Optional[str] = None,
        description: str = "",
        fields: Optional[dict] = None,
        register: Optional[bool] = None,
        access: Optional[str] = None,
    ) -> Callable[[Handler], Handler]:
        """Handle ``domain.service``. ``service="*"`` matches any service of the
        domain. ``async def handler(call: ServiceCall) -> any``; the return value
        is passed back to the caller as ``response``.

        ``register`` controls whether the service is announced to the hub
        (initialize result ``services``). Default: announce unless ``domain`` is
        a standard entity domain (``light.turn_on`` for your own lights is
        routed to you anyway).

        ``access``: who may call it. Omitted = admins only (deny by default); pass
        ``"control"`` for services household members may call."""

        def deco(fn: Handler) -> Handler:
            announce = register if register is not None else (domain not in ENTITY_DOMAINS and service != "*")
            desc = {
                "domain": domain,
                "service": service,
                "name": name or service.replace("_", " ").capitalize(),
                "description": description,
                "fields": fields or {},
            }
            # Who may call it: "control" (anyone who may operate its targets),
            # "configure", "admin" (the hub's default when omitted) or "sensitive".
            if access is not None:
                desc["access"] = access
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
        entry_id: Optional[str] = None,
        has_entity_name: Optional[bool] = None,
        suggested_object_id: Optional[str] = None,
        disabled_by_default: Optional[bool] = None,
        **attributes: Any,
    ) -> Entity:
        """Register (or re-register) an entity and return its handle.

        v2 metadata (``device_class``, ``unit_of_measurement``, ``state_class``,
        ``entity_category``, ``translation_key``, ``supported_features`` …) may
        be passed as keyword arguments; the SDK sends them as first-class
        fields to a v2 hub. ``device`` may carry v2 keys too: ``identifiers``,
        ``connections`` (``[["mac", "aa:bb:…"]]``), ``via_device``,
        ``suggested_area``, ``configuration_url``, ``hw_version``, ``serial_number``."""
        params: Dict[str, Any] = {"unique_id": unique_id, "domain": domain, "name": name}
        if self.hub_api >= 2:
            for k in list(attributes):
                if k in ENTITY_V2_FIELDS:
                    params[k] = attributes.pop(k)
            for k, v in (("entry_id", entry_id), ("has_entity_name", has_entity_name),
                         ("suggested_object_id", suggested_object_id),
                         ("disabled_by_default", disabled_by_default)):
                if v is not None:
                    params[k] = v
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

    async def set_states(self, states: List[Any]) -> dict:
        """Publish many states in one call (v2 hub). Items: ``(entity, state)``,
        ``(entity, state, attrs)`` or ``{"entity_id", "state", "attributes"}``;
        ``entity`` is an :class:`Entity` or an entity_id. Returns ``{count, errors}``."""
        items = []
        for it in states:
            if isinstance(it, dict):
                items.append(it)
                continue
            ent, st, *rest = it
            item = {"entity_id": ent.entity_id if isinstance(ent, Entity) else ent,
                    "state": st if isinstance(st, str) else _state_str(st)}
            if rest and rest[0]:
                item["attributes"] = rest[0]
            items.append(item)
        if self.hub_api < 2:  # v1 hub: one call each
            for it in items:
                await self.set_state(it["entity_id"], it["state"], it.get("attributes"))
            return {"count": len(items), "errors": []}
        return await self.request("set_states", {"states": items})

    async def call_service(
        self,
        service: str,
        data: Optional[dict] = None,
        *,
        target: Optional[dict] = None,
        entity_id: Any = None,
    ) -> Any:
        """``await p.call_service("light.turn_on", {"brightness": 100}, entity_id="light.x")``.
        Returns ``{"changed_states", "response"}``. Needs the service in
        ``call_services`` of plugin.toml (own services need no entry)."""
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
        """Own entities, or domains listed in ``read_states``."""
        return await self.request("get_state", {"entity_id": entity_id})

    async def get_states(self, domain: Optional[str] = None) -> List[dict]:
        return await self.request("get_states", {"domain": domain} if domain else {})

    async def fire_event(self, event_type: str, data: Optional[dict] = None) -> None:
        """Needs ``event_type`` in ``fire_events`` (hub types are never allowed)."""
        await self.request("fire_event", {"event_type": event_type, "data": data or {}})

    async def subscribe(self, event_type: Optional[str], handler: Handler) -> int:
        """Subscribe to hub events (``None`` = all). ``handler(event)`` gets the
        full Event dict. Returns the subscription id. Needs the type in
        ``subscribe_events`` (``"*"`` for ``None``); ``state_changed`` arrives
        only for entities the plugin may read."""

        def bind(result: Any) -> None:
            # Runs in the reader before the response is delivered, so events
            # that arrive right after the response are never dropped.
            sub = result["subscription"] if isinstance(result, dict) else result
            self._subscriptions[int(sub)] = handler

        result = await self.request(
            "subscribe_events", {"event_type": event_type} if event_type else {}, _on_result=bind
        )
        return int(result["subscription"] if isinstance(result, dict) else result)

    async def oauth2_token(self, target: Any, force_refresh: bool = False) -> str:
        """Fresh OAuth2 access token (manifest ``[oauth2]``) of an entry
        (:class:`Entry` / entry id) or of a setup flow after its sign-in step
        (:class:`Flow`). The hub refreshes it; the refresh token and client
        secret never leave the hub. ``force_refresh=True`` after a 401."""
        if isinstance(target, Flow):
            params: Dict[str, Any] = {"flow_id": target.flow_id}
        else:
            params = {"entry_id": target.entry_id if isinstance(target, Entry) else str(target)}
        if force_refresh:
            params["force_refresh"] = True
        result = await self.request("oauth2_token", params)
        return result["access_token"]

    async def request_reauth(self, entry: Any, message: str = "") -> None:
        """A running entry's credentials stopped working: the hub marks it
        ``reauth_required`` and asks the user to Reconnect."""
        eid = entry.entry_id if isinstance(entry, Entry) else str(entry)
        await self.request("request_reauth", {"entry_id": eid, "message": message})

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
            elif method == "setup_entry":
                result = await self._on_setup_entry(params)
            elif method == "unload_entry":
                result = await self._on_unload_entry(params)
            elif method == "flow_start":
                flow = Flow(params.get("flow_id", ""), params.get("source", "user"),
                            params.get("discovery") or {}, params.get("entries") or [], params.get("entry"))
                self._flows[flow.flow_id] = flow
                result = await self._run_flow(flow, params.get("step_id") or "user", None)
            elif method == "flow_step":
                flow = self._flows.get(params.get("flow_id", ""))
                if flow is None:
                    raise RpcError("unknown flow (plugin restarted?)", JSONRPC_INVALID_PARAMS)
                flow.entries = params.get("entries") or flow.entries
                result = await self._run_flow(flow, params.get("step_id", ""), params.get("input"))
            elif method == "diagnostics":
                entry = self.entries.get(params.get("entry_id") or "")
                result = await _maybe_await(self._diagnostics_handler(entry)) if self._diagnostics_handler else {}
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
            elif method == "flow_abort":
                self._flows.pop(params.get("flow_id", ""), None)
            elif method == "config_updated":
                self.config = params.get("config") or {}
                for h in self._config_handlers:
                    await _maybe_await(h(self.config))
        except Exception:  # noqa: BLE001
            self.log.exception(f"error handling {method}")

    async def _on_setup_entry(self, params: dict) -> dict:
        if self._setup_entry_handler is None:
            raise RpcError("plugin has no on_setup_entry handler", JSONRPC_METHOD_NOT_FOUND)
        entry = Entry(self, params["entry_id"], params.get("title", ""), params.get("options") or {})
        old = self.entries.pop(entry.entry_id, None)
        if old is not None:
            await self._unload(old)
        self.entries[entry.entry_id] = entry
        try:
            await _maybe_await(self._setup_entry_handler(entry))
        except Exception:
            self.entries.pop(entry.entry_id, None)
            await self._unload(entry)
            raise
        return {}

    async def _unload(self, entry: Entry) -> None:
        for t in entry.tasks:
            t.cancel()
        if self._unload_entry_handler is not None:
            await _maybe_await(self._unload_entry_handler(entry))

    async def _on_unload_entry(self, params: dict) -> dict:
        entry = self.entries.pop(params.get("entry_id", ""), None)
        if entry is not None:
            await self._unload(entry)
        return {}

    async def _run_flow(self, flow: Flow, step_id: str, user_input: Optional[dict]) -> dict:
        fn = self._flow_steps.get(step_id)
        if fn is None:
            raise RpcError(f"unknown flow step: {step_id}", JSONRPC_INVALID_PARAMS)
        result = await _maybe_await(fn(flow, user_input))
        if not isinstance(result, dict) or "type" not in result:
            raise RpcError(f"flow step {step_id} must return Flow.form/menu/... (got {result!r})")
        if result["type"] in ("create_entry", "abort"):
            self._flows.pop(flow.flow_id, None)
        return result

    def _on_initialize(self, params: dict) -> dict:
        self.config = params.get("config") or {}
        self.hub_api = int(params.get("api") or 1)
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
