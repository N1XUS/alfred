#!/usr/bin/env python3
"""Tiny fake Alfred hub for developing and testing process plugins.

Spawns a plugin from its ``plugin.toml``, sends ``initialize``, implements the
plugin->hub methods from docs/plugins.md in memory, prints all traffic, and
lets you poke the plugin interactively or from argv.

    python3 sdk/testing/fake_hub.py plugins/examples/openweather \\
        --config '{"latitude": 52.52, "longitude": 13.41}' \\
        -e 'sleep 3' -e 'call openweather.update' -e 'states'

Without ``-e`` it starts a REPL (type ``help``). Commands:

    call <domain.service> [entity_id[,entity_id...]] [json-data]
    state <entity_id> <state> [json-attrs]   set a hub-owned state (fires state_changed)
    event <event_type> [json-data]           fire an event
    config <json>                            send config_updated
    states [domain]                          print all states
    get <entity_id>                          print one state
    wait <entity_id> <state> [timeout_s]     wait until entity has state (exit 1 on timeout)
    wait-entities <n> [timeout_s]            wait until plugin registered >= n entities
    sleep <seconds>
    quit                                     send shutdown and exit

  SDK v2 (``api = "2"``, ``multi_entry``; ``-c`` becomes the first entry):

    entry-add <json-options> [title]         setup_entry for a new entry
    entry-remove <entry_id>                  unload_entry
    entries                                  list entries
    flow [json-discovery]                    flow_start (source user / discovery)
    flow-step <step_id> [json-input]         flow_step for the current flow (menu pick:
                                             flow-step <option>)
    flow-back                                show the previous form / menu again, with the
                                             values entered (like the hub's Back; the
                                             plugin is not called)
    diag [entry_id]                          diagnostics

  OAuth2 (manifest ``[oauth2]``; the fake hub plays the provider) and reauth:

    oauth-token <entry_id> [json-token]      set the entry's token (access_token, expires_at)
    revoke <entry_id>                        refresh refused: next oauth2_token fails,
                                             entry -> reauth_required (like invalid_grant)
    reauth <entry_id>                        Reconnect: [oauth2] -> new token + setup_entry
                                             again; else the plugin's reauth flow
                                             (finish it with flow-step)

Calls to services the plugin does not own are emulated: switch/light/fan/
input_boolean turn_on/turn_off/toggle flip the target's state, notify.* is
printed, anything else is logged and answered with an empty result.

Python >= 3.11 (tomllib). No third-party deps.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import platform
import re
import shlex
import sys
import tempfile
import time
import tomllib
import uuid
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional

HUB_VERSION = "0.0.0-fakehub"
HUB_API = 2
ENTITY_V2_FIELDS = ("device_class", "unit_of_measurement", "state_class", "entity_category", "translation_key",
                    "supported_features", "suggested_display_precision", "options")

C = {
    "dim": "\033[2m", "red": "\033[31m", "green": "\033[32m", "yellow": "\033[33m",
    "blue": "\033[34m", "magenta": "\033[35m", "cyan": "\033[36m", "reset": "\033[0m",
}
if not sys.stdout.isatty() or os.environ.get("NO_COLOR"):
    C = {k: "" for k in C}


def now_iso() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="seconds").replace("+00:00", "Z")


def slug(s: str) -> str:
    return re.sub(r"_+", "_", re.sub(r"[^a-z0-9]+", "_", s.lower())).strip("_") or "unnamed"


def rust_arch() -> str:
    m = platform.machine().lower()
    return {"arm64": "aarch64", "aarch64": "aarch64", "x86_64": "x86_64", "amd64": "x86_64",
            "armv7l": "arm", "armv6l": "arm", "i686": "x86", "i386": "x86"}.get(m, m)


def as_list(v: Any) -> List[str]:
    if v is None:
        return []
    if isinstance(v, str):
        return [x.strip() for x in v.split(",") if x.strip()]
    return [str(x) for x in v]


def back_to(prev: dict, data: Optional[dict]) -> dict:
    """A remembered step shown again: the values entered as ``default``s (not secrets), no errors."""
    r = json.loads(json.dumps(prev))
    r.pop("errors", None)
    props = (r.get("schema") or {}).get("properties") or {}
    for k, v in (data or {}).items():
        if k in props and props[k].get("format") != "password" and v is not None:
            props[k]["default"] = v
    return r


# Event types only the hub fires (mirror of RESERVED_EVENTS in crates/alfred/src/plugins/manifest.rs).
RESERVED_EVENTS = {
    "state_changed", "call_service", "service_registered", "homeassistant_start", "homeassistant_started",
    "homeassistant_stop", "homeassistant_close", "homeassistant_final_write", "automation_triggered",
    "script_started", "agent_action", "ai_confirmations", "mcp_confirmation_created", "mcp_confirmation_resolved",
    "persistent_notification", "persistent_notifications_updated", "mobile_notification_action", "webhook",
    "core_config_updated", "entity_registry_updated", "device_registry_updated", "area_registry_updated",
    "user_added", "user_removed", "themes_updated", "component_loaded", "discovery_updated", "house_updated",
    "heating_updated", "tag_scanned", "mqtt_message_received", "mqtt_device_trigger", "bluetooth_device_event",
    "wifi_sensing_calibrated", "frigate_event", "matter_event", "zwave_js_notification",
    "zwave_js_value_notification", "zwave_js_inclusion", "nanoleaf_event", "zigbee2mqtt_event", "zigbee2mqtt_updated",
}


class FakeHub:
    def __init__(self, plugin_dir: Path, config: dict, data_dir: Path, verbose: bool, quiet: bool):
        self.dir = plugin_dir.resolve()
        self.manifest = tomllib.loads((self.dir / "plugin.toml").read_text())
        self.plugin_id = self.manifest.get("id", self.dir.name)
        self.config = {**self.schema_defaults(), **config}
        self.data_dir = data_dir
        self.verbose = verbose
        self.command_override: Optional[str] = None
        self.quiet = quiet
        self.states: Dict[str, dict] = {}
        self.registry: Dict[str, dict] = {}       # entity_id -> registration
        self.owned: set = set()                   # entity_ids owned by plugin
        self.services: Dict[tuple, dict] = {}     # services announced by plugin
        self.subs: Dict[int, Optional[str]] = {}
        self.next_sub = 1
        self.next_id = 1
        self.pending: Dict[int, asyncio.Future] = {}
        self.store_path = data_dir / "store.json"
        self.store: Dict[str, Any] = json.loads(self.store_path.read_text()) if self.store_path.exists() else {}
        self.proc: Optional[asyncio.subprocess.Process] = None
        self.exited = asyncio.Event()
        self.changed = asyncio.Condition()
        api = self.manifest.get("api", 1)
        self.api = min(HUB_API, int(str(api).split(".")[0]))
        self.multi_entry = bool(self.manifest.get("multi_entry")) and self.api >= 2
        self.entries: Dict[str, dict] = {}
        self.flow: Optional[dict] = None
        self.next_entry = 1
        # OAuth2 (manifest [oauth2]): tokens by entry id / flow id, as the hub
        # keeps them. Plugins only ever get the access token.
        self.oauth2 = self.manifest.get("oauth2") if self.multi_entry else None
        self.tokens: Dict[str, dict] = {}
        self.flow_tokens: Dict[str, dict] = {}
        self.next_token = 1
        self.notifications: List[dict] = []

    # ------------------------------------------------------------------ util

    def schema_defaults(self) -> dict:
        props = (self.manifest.get("config_schema") or {}).get("properties") or {}
        return {k: v["default"] for k, v in props.items() if isinstance(v, dict) and "default" in v}

    def say(self, color: str, prefix: str, text: str) -> None:
        print(f"{C[color]}{prefix}{C['reset']} {text}", flush=True)

    def trace(self, direction: str, msg: dict) -> None:
        if self.quiet:
            return
        text = json.dumps(msg, ensure_ascii=False, separators=(",", ":"))
        if not self.verbose and len(text) > 400:
            text = text[:400] + f"{C['dim']}…(+{len(text) - 400}){C['reset']}"
        color = "cyan" if direction == "hub→plugin" else "magenta"
        print(f"{C['dim']}{time.strftime('%H:%M:%S')}{C['reset']} {C[color]}{direction}{C['reset']} {text}", flush=True)

    def command(self) -> List[str]:
        if self.command_override:
            return shlex.split(self.command_override)
        by_arch = (self.manifest.get("command_by_arch") or {}).get(rust_arch())
        cmd = self.manifest.get("command")
        if by_arch:
            exe = by_arch[0]
            if "/" in exe and not (self.dir / exe).exists():
                # e.g. linux-arm64 binary not built on a Mac dev box
                self.say("yellow", "[hub]", f"command_by_arch.{rust_arch()} {exe} not found, using `command`")
            else:
                cmd = by_arch
        if not cmd:
            raise SystemExit(f"plugin.toml has no command for arch {rust_arch()}")
        return list(cmd)

    # ------------------------------------------------------------------ transport

    async def start(self) -> None:
        env = {**os.environ, **{k: str(v) for k, v in (self.manifest.get("env") or {}).items()}}
        cmd = self.command()
        self.say("blue", "[hub]", f"spawning {self.plugin_id}: {' '.join(cmd)} (cwd {self.dir})")
        self.proc = await asyncio.create_subprocess_exec(
            *cmd, cwd=self.dir, env=env,
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
            limit=16 * 1024 * 1024,
        )
        asyncio.ensure_future(self.read_stdout())
        asyncio.ensure_future(self.read_stderr())
        asyncio.ensure_future(self.wait_exit())

    async def wait_exit(self) -> None:
        assert self.proc
        code = await self.proc.wait()
        self.say("yellow" if code == 0 else "red", "[hub]", f"plugin exited with code {code}")
        self.exited.set()
        for f in self.pending.values():
            if not f.done():
                f.set_exception(RuntimeError("plugin exited"))

    async def read_stderr(self) -> None:
        assert self.proc and self.proc.stderr
        async for line in self.proc.stderr:
            print(f"{C['yellow']}[stderr]{C['reset']} {line.decode(errors='replace').rstrip()}", flush=True)

    async def read_stdout(self) -> None:
        assert self.proc and self.proc.stdout
        async for raw in self.proc.stdout:
            raw = raw.strip()
            if not raw:
                continue
            try:
                msg = json.loads(raw)
            except ValueError:
                self.say("red", "[hub]", f"PROTOCOL VIOLATION: non-JSON on stdout: {raw[:200]!r}")
                continue
            self.trace("plugin→hub", msg)
            if "method" in msg:
                asyncio.ensure_future(self.handle(msg))
            else:
                fut = self.pending.pop(msg.get("id"), None)
                if fut and not fut.done():
                    if msg.get("error"):
                        fut.set_exception(RuntimeError(f"plugin error {msg['error']}"))
                    else:
                        fut.set_result(msg.get("result"))

    def send(self, msg: dict) -> None:
        if not self.proc or not self.proc.stdin or self.proc.stdin.is_closing():
            return
        self.trace("hub→plugin", msg)
        self.proc.stdin.write((json.dumps(msg) + "\n").encode())

    async def request(self, method: str, params: Any, timeout: float = 30) -> Any:
        rid = self.next_id
        self.next_id += 1
        fut = asyncio.get_running_loop().create_future()
        self.pending[rid] = fut
        self.send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        return await asyncio.wait_for(fut, timeout)

    def notify(self, method: str, params: Any) -> None:
        self.send({"jsonrpc": "2.0", "method": method, "params": params})

    # ------------------------------------------------------------------ plugin → hub

    async def handle(self, msg: dict) -> None:
        method, params, rid = msg["method"], msg.get("params") or {}, msg.get("id")
        try:
            fn = getattr(self, "m_" + method, None)
            if fn is None:
                raise LookupError(f"method not found: {method}")
            result = await fn(params)
            if rid is not None:
                self.send({"jsonrpc": "2.0", "id": rid, "result": result})
        except Exception as e:  # noqa: BLE001
            code = -32601 if isinstance(e, LookupError) else -32000
            self.say("red", "[hub]", f"{method} failed: {e}")
            if rid is not None:
                self.send({"jsonrpc": "2.0", "id": rid, "error": {"code": code, "message": str(e)}})

    async def m_log(self, p: dict) -> None:
        color = {"error": "red", "warn": "yellow", "info": "green"}.get(p.get("level"), "dim")
        self.say(color, f"[log:{p.get('level')}]", str(p.get("message")))

    async def m_register_entity(self, p: dict) -> dict:
        for k in ("unique_id", "domain", "name"):
            if not p.get(k):
                raise ValueError(f"register_entity: missing {k}")
        uid = f"{p['entry_id']}:{p['unique_id']}" if p.get("entry_id") else p["unique_id"]
        if p.get("entry_id") and p["entry_id"] not in self.entries:
            raise ValueError(f"unknown entry_id {p['entry_id']}")
        existing = next((e for e, r in self.registry.items() if r.get("_uid", r["unique_id"]) == uid), None)
        p = {**p, "_uid": uid}
        eid = existing or p.get("entity_id")
        if not eid:
            base = f"{p['domain']}.{slug(p['name'])}"
            eid, n = base, 2
            while eid in self.states:
                eid, n = f"{base}_{n}", n + 1
        self.registry[eid] = p
        self.owned.add(eid)
        name = p["name"]
        dev = p.get("device") or {}
        if p.get("has_entity_name") and dev.get("name"):
            name = f"{dev['name']} {name}" if name and name != dev["name"] else dev["name"]
        attrs = {"friendly_name": name, **({"icon": p["icon"]} if p.get("icon") else {}), **(p.get("attributes") or {}),
                 **{k: p[k] for k in ENTITY_V2_FIELDS if p.get(k) is not None}}
        if p.get("entity_category") not in (None, "config", "diagnostic"):
            raise ValueError("entity_category must be config or diagnostic")
        old = self.states.get(eid)
        self.write_state(eid, p.get("state") or (old or {}).get("state") or "unknown", attrs, merge=bool(old))
        self.say("green", "[hub]", f"registered {eid} ({p['domain']}, unique_id={p['unique_id']})")
        return {"entity_id": eid}

    # ------------------------------------------------------------------ scope (plugin.toml declarations)

    def declared(self, key: str) -> List[str]:
        return list(self.manifest.get(key) or [])

    def check_owned(self, method: str, eid: str) -> None:
        if eid not in self.owned:
            raise ValueError(f"{method} {eid}: not registered by plugin {self.plugin_id} "
                             "(plugins write only their own entities; call register_entity first)")

    def may_read(self, eid: str) -> bool:
        return eid in self.owned or any(d in ("*", eid.split(".")[0]) for d in self.declared("read_states"))

    async def m_set_state(self, p: dict) -> dict:
        eid = p["entity_id"]
        self.check_owned("set_state", eid)
        return self.write_state(eid, str(p["state"]), p.get("attributes") or {}, merge=p.get("merge", True))

    async def m_set_states(self, p: dict) -> dict:
        count, errors = 0, []
        for it in p.get("states") or []:
            eid = it.get("entity_id")
            if eid not in self.owned:
                errors.append({"entity_id": eid, "error": "not registered by this plugin"})
                continue
            self.write_state(eid, str(it.get("state", "unknown")), it.get("attributes") or {}, merge=it.get("merge", True))
            count += 1
        return {"count": count, "errors": errors}

    async def m_remove_entity(self, p: dict) -> dict:
        eid = p["entity_id"]
        self.check_owned("remove_entity", eid)
        old = self.states.pop(eid, None)
        self.registry.pop(eid, None)
        self.owned.discard(eid)
        self.fire("state_changed", {"entity_id": eid, "old_state": old, "new_state": None})
        return {}

    async def m_fire_event(self, p: dict) -> dict:
        et = p["event_type"]
        if et in RESERVED_EVENTS:
            raise ValueError(f"fire_event {et}: fired only by the hub (not allowed in fire_events)")
        if et not in self.declared("fire_events"):
            raise ValueError(f'fire_event {et}: not declared — add "{et}" to fire_events in plugin.toml')
        self.fire(p["event_type"], p.get("data") or {})
        return {}

    async def m_call_service(self, p: dict) -> dict:
        # The fake hub has no access levels: a "domain.*" entry covers every service here,
        # while the real hub needs admin / configure / sensitive services named.
        full = f"{p['domain']}.{p['service']}"
        own = (p["domain"], p["service"]) in self.services
        if not own and full not in self.declared("call_services") and f"{p['domain']}.*" not in self.declared("call_services"):
            raise ValueError(f'call_service {full}: not declared — add "{full}" (or "{p["domain"]}.*") to call_services in plugin.toml')
        target = dict(p.get("target") or {})
        data = dict(p.get("data") or {})
        return await self.call_service(p["domain"], p["service"], target, data)

    async def m_get_state(self, p: dict) -> Optional[dict]:
        eid = p["entity_id"]
        if not self.may_read(eid):
            raise ValueError(f'get_state {eid}: not readable — add "{eid.split(".")[0]}" to read_states in plugin.toml')
        return self.states.get(eid)

    async def m_get_states(self, p: dict) -> List[dict]:
        d = p.get("domain")
        return [s for e, s in self.states.items() if (not d or e.split(".")[0] == d) and self.may_read(e)]

    async def m_subscribe_events(self, p: dict) -> dict:
        et, subs = p.get("event_type"), self.declared("subscribe_events")
        if "*" not in subs and et not in subs:
            raise ValueError(f'subscribe_events {et}: not declared — add "{et}" to subscribe_events in plugin.toml' if et
                             else 'subscribe_events without event_type needs subscribe_events = ["*"] in plugin.toml')
        sub = self.next_sub
        self.next_sub += 1
        self.subs[sub] = p.get("event_type")
        return {"subscription": sub}

    async def m_register_service(self, p: dict) -> dict:
        self.services[(p["domain"], p["service"])] = p
        self.say("green", "[hub]", f"service registered: {p['domain']}.{p['service']}")
        return {}

    async def m_store_get(self, p: dict) -> Any:
        return self.store.get(p["key"])

    async def m_store_set(self, p: dict) -> dict:
        self.store[p["key"]] = p.get("value")
        self.store_path.write_text(json.dumps(self.store, indent=2))
        return {}

    async def m_oauth2_token(self, p: dict) -> dict:
        """``oauth2_token {entry_id | flow_id, force_refresh?}`` (v2, ``[oauth2]``)."""
        if not self.oauth2:
            raise ValueError("plugin.toml has no [oauth2]")
        if p.get("flow_id"):
            t = self.flow_tokens.get(p["flow_id"])
            if not t:
                raise ValueError(f"flow {p['flow_id']} has no sign-in (yet)")
            return {"access_token": t["access_token"], "token_type": "Bearer"}
        eid = p.get("entry_id")
        if not eid:
            raise ValueError("entry_id or flow_id required")
        if eid not in self.entries:
            raise ValueError(f"entry {eid} does not belong to this plugin")
        t = self.tokens.get(eid)
        if not t:
            raise ValueError("not connected: use Connect to sign in")
        if t.get("reauth"):
            raise ValueError("the sign-in expired or was revoked: use Reconnect")
        expired = bool(t.get("expires_at")) and t["expires_at"] - 60 <= time.time()
        if p.get("force_refresh") or expired:
            if t.get("revoked"):
                # invalid_grant: the hub marks the entry and asks for Reconnect.
                t["reauth"] = True
                self.mark_reauth(eid, "the sign-in was revoked or expired")
                raise ValueError("the sign-in was revoked or expired: use Reconnect")
            t.update(self.new_token())
            self.say("green", "[oauth2]", f"refreshed token of {eid}")
        return {"access_token": t["access_token"], "token_type": "Bearer", "expires_at": t.get("expires_at", 0)}

    async def m_request_reauth(self, p: dict) -> dict:
        """``request_reauth {entry_id, message?}`` (v2): the entry waits for Reconnect."""
        eid = p.get("entry_id")
        if not eid:
            raise ValueError("entry_id required")
        if eid not in self.entries:
            raise ValueError(f"unknown entry_id {eid}")
        self.mark_reauth(eid, str(p.get("message") or "credentials rejected")[:300])
        return {}

    # ------------------------------------------------------------------ oauth2 / reauth

    def new_token(self) -> dict:
        n = self.next_token
        self.next_token += 1
        return {"access_token": f"fake-access-{n}", "expires_at": int(time.time()) + 3600}

    def mark_reauth(self, eid: str, message: str) -> None:
        e = self.entries[eid]
        first = e.get("state") != "reauth_required"
        e["state"], e["error"] = "reauth_required", f"reauth required: {message}"
        self.say("yellow", "[hub]", f"entry {eid} ({e['title']}) needs Reconnect: {message}")
        if first:
            self.notifications.append({"title": f"{e['title']}: sign in again", "entry_id": eid})

    async def setup_entry(self, eid: str) -> bool:
        e = self.entries[eid]
        try:
            await self.request("setup_entry", {"entry_id": eid, "title": e["title"], "options": e["options"]}, timeout=60)
        except Exception as ex:  # noqa: BLE001
            msg = str(ex)
            if "reauth required" in msg.lower():
                e["state"], e["error"] = "reauth_required", msg
                self.say("yellow", "[hub]", f"entry {eid} ({e['title']}) needs Reconnect: {msg}")
            else:
                e["state"], e["error"] = "failed", msg
                self.say("red", "[hub]", f"entry {eid} ({e['title']}) failed: {msg}")
                self.failed = True
            return False
        e["state"], e["error"] = "loaded", None
        self.say("green", "[hub]", f"entry {eid} ({e['title']}) loaded")
        return True

    async def reauth(self, eid: str) -> None:
        """Reconnect: OAuth2 entries sign in again (new token, same entry);
        others run the plugin's ``reauth`` flow."""
        e = self.entries.get(eid)
        if e is None:
            raise ValueError(f"unknown entry_id {eid}")
        if self.oauth2:
            self.tokens[eid] = self.new_token()
            self.say("green", "[oauth2]", f"entry {eid} signed in again")
            await self.request("unload_entry", {"entry_id": eid})
            await self.setup_entry(eid)
            return
        self.flow = {"flow_id": uuid.uuid4().hex, "entry_id": eid}
        r = await self.request("flow_start", {"flow_id": self.flow["flow_id"], "source": "reauth", "step_id": "reauth",
                                              "context": {}, "discovery": {}, "entry": self.public_entry(e),
                                              "entries": [self.public_entry(x) for x in self.entries.values() if x is not e]})
        await self.flow_result(r)

    @staticmethod
    def public_entry(e: dict) -> dict:
        return {k: e[k] for k in ("entry_id", "title", "options")}

    async def flow_result(self, r: dict) -> None:
        flow = self.flow
        self.show_flow(r)
        if r.get("type") != "create_entry" or not flow:
            if r.get("type") == "abort" and flow:
                self.flow_tokens.pop(flow["flow_id"], None)
            return
        data = {**(r.get("data") or {}), **(r.get("options") or {})}
        token = self.flow_tokens.pop(flow["flow_id"], None)
        if flow.get("entry_id"):
            # Entry flow: merge into the same entry and reload it.
            eid = flow["entry_id"]
            e = self.entries[eid]
            e["options"] = {k: v for k, v in {**e["options"], **data}.items() if v is not None}
            if token:
                self.tokens[eid] = token
            await self.request("unload_entry", {"entry_id": eid})
            await self.setup_entry(eid)
        else:
            await self.entry_add(data, r.get("title", ""), token)

    # ------------------------------------------------------------------ state machine

    def write_state(self, eid: str, state: str, attrs: dict, merge: bool = True) -> dict:
        old = self.states.get(eid)
        new_attrs = {**(old["attributes"] if old and merge else {}), **attrs}
        ts = now_iso()
        new = {
            "entity_id": eid, "state": state, "attributes": new_attrs,
            "last_changed": ts if not old or old["state"] != state else old["last_changed"],
            "last_updated": ts,
            "context": {"id": uuid.uuid4().hex, "user_id": None, "parent_id": None},
        }
        self.states[eid] = new
        if not old or old["state"] != state or old["attributes"] != new_attrs:
            self.say("green", "[state]", f"{eid} = {state} {json.dumps(new_attrs, ensure_ascii=False) if self.verbose else ''}".rstrip())
            self.fire("state_changed", {"entity_id": eid, "old_state": old, "new_state": new})
        asyncio.ensure_future(self._notify_changed())
        return new

    async def _notify_changed(self) -> None:
        async with self.changed:
            self.changed.notify_all()

    def fire(self, event_type: str, data: dict) -> None:
        event = {"event_type": event_type, "data": data, "origin": "local", "time_fired": now_iso(),
                 "context": {"id": uuid.uuid4().hex, "user_id": None, "parent_id": None}}
        if event_type != "state_changed":
            self.say("blue", "[event]", f"{event_type} {json.dumps(data)}")
        if event_type == "state_changed" and not self.may_read(data.get("entity_id", "")):
            return
        for sub, et in self.subs.items():
            if et is None or et == event_type:
                self.notify("event", {"subscription": sub, "event": event})

    async def call_service(self, domain: str, service: str, target: dict, data: dict) -> dict:
        ids = as_list(target.get("entity_id")) or as_list(data.pop("entity_id", None))
        before = {e: self.states.get(e) for e in self.states}
        response: Any = None
        mine = [e for e in ids if e in self.owned]
        if (domain, service) in self.services or mine:
            params = {"domain": domain, "service": service, "entity_ids": mine or ids, "data": data,
                      "context": {"id": uuid.uuid4().hex, "user_id": None, "parent_id": None}}
            response = await self.request("call_service", params)
            await asyncio.sleep(0.05)
        elif domain in ("switch", "light", "fan", "input_boolean") and service in ("turn_on", "turn_off", "toggle"):
            for e in ids:
                cur = (self.states.get(e) or {}).get("state")
                new = {"turn_on": "on", "turn_off": "off"}.get(service) or ("off" if cur == "on" else "on")
                self.write_state(e, new, {})
            self.say("blue", "[hub]", f"emulated {domain}.{service} on {ids}")
        elif domain == "notify":
            self.say("blue", "[notify]", f"{data.get('title', '')}: {data.get('message', '')}")
        else:
            self.say("yellow", "[hub]", f"no handler for {domain}.{service} (target {ids}) — ignored")
        changed = [s for e, s in self.states.items() if before.get(e) is not s]
        return {"changed_states": changed, "response": response}

    # ------------------------------------------------------------------ commands

    async def initialize(self) -> None:
        self.data_dir.mkdir(parents=True, exist_ok=True)
        result = await self.request("initialize", {
            "hub_version": HUB_VERSION, "api": self.api, "plugin_id": self.plugin_id,
            "config": {} if self.multi_entry else self.config, "multi_entry": self.multi_entry,
            "config_dir": str(self.data_dir),
        })
        for s in (result or {}).get("services") or []:
            self.services[(s["domain"], s["service"])] = s
        names = [f"{d}.{s}" for d, s in self.services]
        self.say("green", "[hub]", f"initialized (api {self.api}); services announced: {names or 'none'}")
        if self.multi_entry and self.config != self.schema_defaults():
            await self.entry_add(self.config, self.manifest.get("name", self.plugin_id))

    async def entry_add(self, options: dict, title: str, token: Optional[dict] = None) -> str:
        eid = f"entry{self.next_entry}"
        self.next_entry += 1
        options = {**self.schema_defaults(), **options}
        self.entries[eid] = {"entry_id": eid, "title": title, "options": options, "state": "not_loaded", "error": None}
        if self.oauth2:
            # The hub signed in before creating the entry (token from the flow, else a fresh one).
            self.tokens[eid] = token or self.new_token()
        await self.setup_entry(eid)
        return eid

    def remember_step(self, prev: Optional[dict], data: Optional[dict], r: dict) -> None:
        """Like the hub: a new form / menu step remembers the one left (Back); progress and
        external steps have side effects, so there is no way back past them."""
        if not self.flow:
            return
        hist = self.flow.setdefault("history", [])
        kind = r.get("type")
        if kind in ("progress", "external"):
            hist.clear()
        elif kind in ("form", "menu") and prev and prev.get("type") in ("form", "menu") \
                and not (prev["type"] == "form" and kind == "form" and prev.get("step_id") == r.get("step_id")):
            hist.append((prev, data))

    def show_flow(self, r: dict) -> None:
        self.say("blue", "[flow]", json.dumps(r, ensure_ascii=False))
        if self.flow is not None:
            self.flow["shown"] = r
        if r.get("type") == "create_entry":
            self.flow = None
        elif r.get("type") == "abort":
            self.flow = None

    async def shutdown(self) -> None:
        if self.exited.is_set():
            return
        try:
            await self.request("shutdown", {}, timeout=5)
        except Exception as e:  # noqa: BLE001
            self.say("yellow", "[hub]", f"shutdown request: {e}")
        try:
            await asyncio.wait_for(self.exited.wait(), 5)
        except asyncio.TimeoutError:
            self.say("red", "[hub]", "plugin did not exit within 5 s — killing")
            assert self.proc
            self.proc.kill()
            await self.exited.wait()

    def print_states(self, domain: Optional[str] = None) -> None:
        for e, s in sorted(self.states.items()):
            if domain and not e.startswith(domain + "."):
                continue
            owner = "plugin" if e in self.owned else "hub"
            print(f"  {e:40} {s['state']!s:14} [{owner}] {json.dumps(s['attributes'], ensure_ascii=False)}")

    async def wait_for(self, pred, timeout: float) -> bool:
        deadline = time.monotonic() + timeout
        async with self.changed:
            while not pred():
                left = deadline - time.monotonic()
                if left <= 0 or self.exited.is_set():
                    return pred()
                try:
                    await asyncio.wait_for(self.changed.wait(), left)
                except asyncio.TimeoutError:
                    return pred()
        return True

    async def run_command(self, line: str) -> bool:
        """Returns False to stop."""
        # A trailing JSON object/array is taken verbatim (no shell quoting needed).
        m = re.search(r"\s([{\[].*)$", line)
        head, js = (line[: m.start()], m.group(1)) if m else (line, None)
        try:
            argv = shlex.split(head) + ([js] if js is not None else [])
        except ValueError as e:
            print(f"parse error: {e}")
            return True
        if not argv:
            return True
        cmd, args = argv[0], argv[1:]
        try:
            if cmd in ("quit", "exit", "shutdown"):
                return False
            elif cmd == "help":
                print(__doc__.split("Commands:")[1].split("Calls to")[0])
            elif cmd == "call":
                domain, _, service = args[0].partition(".")
                target = {"entity_id": as_list(args[1])} if len(args) > 1 and not args[1].startswith("{") else {}
                data_arg = next((a for a in args[1:] if a.startswith("{")), None)
                data = json.loads(data_arg) if data_arg else {}
                res = await self.call_service(domain, service, target, data)
                self.say("blue", "[result]", json.dumps({"response": res["response"],
                                                         "changed": [s["entity_id"] for s in res["changed_states"]]}))
            elif cmd == "state":
                attrs = json.loads(args[2]) if len(args) > 2 else {}
                self.write_state(args[0], args[1], attrs)
            elif cmd == "event":
                self.fire(args[0], json.loads(args[1]) if len(args) > 1 else {})
            elif cmd == "config":
                self.config = json.loads(args[0])
                self.notify("config_updated", {"config": self.config})
            elif cmd == "states":
                self.print_states(args[0] if args else None)
            elif cmd == "get":
                print(json.dumps(self.states.get(args[0]), indent=2, ensure_ascii=False))
            elif cmd == "sleep":
                await asyncio.sleep(float(args[0]))
            elif cmd == "wait":
                eid, want = args[0], args[1]
                ok = await self.wait_for(lambda: (self.states.get(eid) or {}).get("state") == want,
                                         float(args[2]) if len(args) > 2 else 10)
                self.say("green" if ok else "red", "[wait]", f"{eid} == {want}: {'ok' if ok else 'TIMEOUT'}")
                if not ok:
                    self.failed = True
            elif cmd == "wait-entities":
                n = int(args[0])
                ok = await self.wait_for(lambda: len(self.owned) >= n, float(args[1]) if len(args) > 1 else 10)
                self.say("green" if ok else "red", "[wait]", f"{len(self.owned)} entities registered (want {n}): {'ok' if ok else 'TIMEOUT'}")
                if not ok:
                    self.failed = True
            elif cmd == "entry-add":
                await self.entry_add(json.loads(args[0]) if args else {}, args[1] if len(args) > 1 else self.manifest.get("name", self.plugin_id))
            elif cmd == "entry-remove":
                await self.request("unload_entry", {"entry_id": args[0]})
                self.entries.pop(args[0], None)
                self.tokens.pop(args[0], None)
            elif cmd == "entries":
                for e in self.entries.values():
                    err = f" {C['red']}{e['error']}{C['reset']}" if e.get("error") else ""
                    print(f"  {e['entry_id']:10} {e['title']:24} {e.get('state', '?'):16} {json.dumps(e['options'], ensure_ascii=False)}{err}")
            elif cmd == "flow":
                disc = json.loads(args[0]) if args else {}
                self.flow = {"flow_id": uuid.uuid4().hex}
                if self.oauth2:
                    # The hub runs the sign-in (oauth_app / oauth steps) before the plugin's first step.
                    self.flow_tokens[self.flow["flow_id"]] = self.new_token()
                    self.say("green", "[oauth2]", "signed in (simulated) for the new flow")
                r = await self.request("flow_start", {"flow_id": self.flow["flow_id"], "source": "discovery" if disc else "user",
                                                      "context": {}, "discovery": disc,
                                                      "entries": [self.public_entry(e) for e in self.entries.values()]})
                await self.flow_result(r)
            elif cmd == "flow-step":
                if not self.flow:
                    raise ValueError("no flow in progress (run 'flow')")
                fid = self.flow["flow_id"]
                prev = self.flow.get("shown")
                data = json.loads(args[1]) if len(args) > 1 else None
                r = await self.request("flow_step", {"flow_id": fid, "step_id": args[0], "input": data,
                                                     "entries": [self.public_entry(e) for e in self.entries.values()]})
                self.remember_step(prev, data, r)
                await self.flow_result(r)
            elif cmd == "flow-back":
                if not self.flow or not self.flow.get("history"):
                    raise ValueError("no previous step to go back to")
                prev, data = self.flow["history"].pop()
                self.show_flow(back_to(prev, data))
            elif cmd == "oauth-token":
                if args[0] not in self.entries:
                    raise ValueError(f"unknown entry_id {args[0]}")
                self.tokens[args[0]] = {**self.new_token(), **(json.loads(args[1]) if len(args) > 1 else {})}
            elif cmd == "revoke":
                t = self.tokens.get(args[0])
                if t is None:
                    raise ValueError(f"entry {args[0]} has no token")
                t["revoked"] = True
                t["expires_at"] = 1
                self.say("yellow", "[oauth2]", f"token of {args[0]} revoked: the next refresh is refused")
            elif cmd == "reauth":
                await self.reauth(args[0])
            elif cmd == "diag":
                r = await self.request("diagnostics", {"entry_id": args[0] if args else None})
                print(json.dumps(r, indent=2, ensure_ascii=False))
            else:
                print(f"unknown command {cmd!r} (try 'help')")
        except Exception as e:  # noqa: BLE001
            self.say("red", "[hub]", f"{cmd} failed: {e}")
            self.failed = True
        return True

    failed = False


async def repl(hub: FakeHub) -> None:
    loop = asyncio.get_running_loop()
    print("fake hub ready — type 'help'", flush=True)
    while not hub.exited.is_set():
        line = await loop.run_in_executor(None, sys.stdin.readline)
        if not line:
            break
        if not await hub.run_command(line.strip()):
            break


async def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("plugin_dir", type=Path, help="directory containing plugin.toml")
    ap.add_argument("-c", "--config", default="{}", help="user options as JSON, or @file.json")
    ap.add_argument("-e", "--exec", action="append", default=[], dest="commands",
                    help="command to run (repeatable); exits after the last one")
    ap.add_argument("-i", "--interactive", action="store_true", help="REPL after -e commands")
    ap.add_argument("--command", help="override the plugin command (shell-style string)")
    ap.add_argument("--data-dir", type=Path, help="plugin data dir (default: temp dir)")
    ap.add_argument("-v", "--verbose", action="store_true", help="don't truncate traffic, show attributes")
    ap.add_argument("-q", "--quiet", action="store_true", help="don't print raw traffic")
    a = ap.parse_args()

    cfg_text = Path(a.config[1:]).read_text() if a.config.startswith("@") else a.config
    data_dir = a.data_dir or Path(tempfile.mkdtemp(prefix="alfred-fakehub-"))
    hub = FakeHub(a.plugin_dir, json.loads(cfg_text), data_dir, a.verbose, a.quiet)
    hub.command_override = a.command
    try:
        await hub.start()
    except OSError as e:
        hub.say("red", "[hub]", f"cannot start plugin: {e}")
        return 1
    try:
        await hub.initialize()
    except Exception as e:  # noqa: BLE001
        hub.say("red", "[hub]", f"initialize failed: {e}")
        await hub.shutdown()
        return 1
    for c in a.commands:
        if hub.exited.is_set() or not await hub.run_command(c):
            break
    if a.interactive or not a.commands:
        await repl(hub)
    await hub.shutdown()
    print(f"{C['blue']}[hub]{C['reset']} final states:")
    hub.print_states()
    return 1 if hub.failed else 0


if __name__ == "__main__":
    try:
        sys.exit(asyncio.run(main()))
    except KeyboardInterrupt:
        pass
