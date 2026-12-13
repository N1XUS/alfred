"""Tests of the fake hub's SDK v2 phase-2 calls (OAuth2 tokens, reauth) against
real plugin processes written with the Python SDK (sdk/python/alfred_plugin.py).

    python3 -m unittest discover -s sdk/testing -v

Stdlib only; nothing leaves the machine (the fake hub plays the OAuth provider).
"""

from __future__ import annotations

import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
SDK = HERE.parent / "python"
sys.path.insert(0, str(HERE))

from fake_hub import FakeHub  # noqa: E402

OAUTH_PLUGIN = '''
from alfred_plugin import AuthFailed, Flow, Plugin

p = Plugin()
seen = {}

@p.flow_step("user")
async def user(flow, data):
    # The hub signed in before the first step: the flow has a token.
    seen["flow_token"] = await p.oauth2_token(flow)
    return Flow.create_entry("Cloud account", {"account": seen["flow_token"]})

@p.on_setup_entry
async def setup(entry):
    token = await p.oauth2_token(entry)
    entry.data["sensor"] = await entry.entity("sensor", "token", "Token", state=token)

@p.service("demo", "refresh")
async def refresh(call):
    return {"token": await p.oauth2_token(call.data["entry_id"], force_refresh=True)}

@p.service("demo", "flow_token")
async def flow_token(call):
    return {"token": seen.get("flow_token")}

@p.service("demo", "foreign")
async def foreign(call):
    return {"token": await p.oauth2_token("not-mine")}

@p.service("demo", "rejected")
async def rejected(call):
    await p.request_reauth(call.data["entry_id"], "401 from cloud")
    return {}

p.run()
'''

PASSWORD_PLUGIN = '''
from alfred_plugin import AuthFailed, Flow, Plugin

p = Plugin()

@p.on_setup_entry
async def setup(entry):
    if entry.options.get("password") != "good":
        raise AuthFailed("wrong password")
    await entry.entity("sensor", "status", "Status", state="ok")

@p.flow_step("reauth")
async def reauth(flow, data):
    if data is None:
        return Flow.form("reauth", {"type": "object", "properties": {"password": {"type": "string", "format": "password"}}})
    return flow.update_entry({"password": data["password"]})

@p.service("demo", "token")
async def token(call):
    return {"token": await p.oauth2_token(call.data["entry_id"])}

p.run()
'''

WIZARD_PLUGIN = '''
from alfred_plugin import Flow, Plugin

p = Plugin()

@p.flow_step("user")
async def user(flow, data):
    return Flow.menu("user", [{"id": "manual", "label": "Enter address"}], title="How", total_steps=3)

@p.flow_step("manual")
async def manual(flow, data):
    if data is None:
        return Flow.form("manual", {"type": "object", "properties": {"host": {"type": "string"}}}, title="Address", total_steps=3)
    flow.context["host"] = data["host"]
    return Flow.form("creds", {"type": "object", "properties": {"user": {"type": "string"}, "password": {"type": "string", "format": "password"}}},
                     last_step=True, title="Sign in", total_steps=3)

@p.flow_step("creds")
async def creds(flow, data):
    if data.get("password") != "pw":
        return Flow.form("creds", {"type": "object", "properties": {"user": {"type": "string"}, "password": {"type": "string", "format": "password"}}},
                         errors={"password": "wrong"}, last_step=True)
    return Flow.create_entry("Box", {"host": flow.context["host"], "password": data["password"]})

@p.on_setup_entry
async def setup(entry):
    pass

p.run()
'''


SCOPE_PLUGIN = '''
from alfred_plugin import Plugin

p = Plugin()

async def attempt(coro):
    try:
        await coro
        return "ok"
    except Exception as e:  # noqa: BLE001
        return str(e)

@p.service("demo", "probe")
async def probe(call):
    mine = await p.entity("sensor", "mine", "Mine", state="1")
    return {
        "own": await attempt(p.set_state(mine.entity_id, "2")),
        "foreign": await attempt(p.set_state("lock.front_door", "unlocked")),
        "remove_foreign": await attempt(p.request("remove_entity", {"entity_id": "lock.front_door"})),
        "undeclared_call": await attempt(p.call_service("lock.unlock", entity_id="lock.front_door")),
        "declared_call": await attempt(p.call_service("demo.probe2")),
        "fire_ok": await attempt(p.fire_event("scope_pressed")),
        "fire_other": await attempt(p.fire_event("other_event")),
        "read_own": await attempt(p.get_state(mine.entity_id)),
        "read_foreign": await attempt(p.get_state("lock.front_door")),
        "read_sensor": await attempt(p.get_state("sensor.outside")),
        "subscribe_all": await attempt(p.subscribe(None, lambda e: None)),
        "subscribe_declared": await attempt(p.subscribe("scope_pressed", lambda e: None)),
    }

@p.service("demo", "probe2")
async def probe2(call):
    return {}

p.run()
'''

SCOPE_TOML = '''
fire_events = ["scope_pressed"]
subscribe_events = ["scope_pressed"]
read_states = ["sensor"]
'''


def make_plugin(root: Path, plugin_id: str, source: str, oauth2: bool, scope: str = "") -> Path:
    d = root / plugin_id
    d.mkdir()
    (d / "main.py").write_text(textwrap.dedent(source))
    toml = textwrap.dedent(f'''
        id = "{plugin_id}"
        name = "{plugin_id}"
        version = "1.0.0"
        command = [{str(sys.executable)!r}, "-u", "main.py"]
        api = "2"
        multi_entry = true
        config_flow = true
        entry_flows = ["reauth"]
        {scope}
        [env]
        PYTHONPATH = {str(SDK)!r}
        ''').replace("'", '"')
    if oauth2:
        toml += textwrap.dedent('''
            [oauth2]
            authorize_url = "https://provider.invalid/authorize"
            token_url = "https://provider.invalid/token"
            scopes = ["read"]
            ''')
    (d / "plugin.toml").write_text(toml)
    return d


class FakeHubV2Test(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)

    async def asyncTearDown(self) -> None:
        for hub in getattr(self, "hubs", []):
            await hub.shutdown()
        self.tmp.cleanup()

    async def start(self, plugin_id: str, source: str, oauth2: bool, scope: str = "") -> FakeHub:
        d = make_plugin(self.root, plugin_id, source, oauth2, scope)
        hub = FakeHub(d, {}, self.root / f"{plugin_id}-data", verbose=False, quiet=True)
        self.hubs = [*getattr(self, "hubs", []), hub]
        await hub.start()
        await hub.initialize()
        return hub

    async def call(self, hub: FakeHub, service: str, **data) -> dict:
        res = await hub.call_service("demo", service, {}, dict(data))
        return res["response"]

    async def test_oauth2_tokens_refresh_revoke_and_reconnect(self) -> None:
        hub = await self.start("cloudy", OAUTH_PLUGIN, oauth2=True)
        # New entry flow: the hub's sign-in comes first, the plugin reads the flow's token.
        self.assertTrue(await hub.run_command("flow"))
        self.assertEqual((await self.call(hub, "flow_token"))["token"], "fake-access-1")
        self.assertEqual(list(hub.entries), ["entry1"])
        entry = hub.entries["entry1"]
        self.assertEqual((entry["title"], entry["state"]), ("Cloud account", "loaded"))
        self.assertEqual(entry["options"]["account"], "fake-access-1")
        self.assertEqual(hub.states["sensor.token"]["state"], "fake-access-1", "the flow's token moved to the entry")
        self.assertNotIn("refresh_token", str(hub.tokens["entry1"]))

        # force_refresh issues a new access token; an expired one refreshes by itself.
        self.assertEqual((await self.call(hub, "refresh", entry_id="entry1"))["token"], "fake-access-2")
        hub.tokens["entry1"]["expires_at"] = 1
        self.assertEqual((await hub.m_oauth2_token({"entry_id": "entry1"}))["access_token"], "fake-access-3")

        # Only own entries.
        with self.assertRaisesRegex(RuntimeError, "does not belong"):
            await self.call(hub, "foreign")

        # Revoked at the provider: the refresh is refused → reauth_required + one notification.
        self.assertTrue(await hub.run_command("revoke entry1"))
        with self.assertRaisesRegex(RuntimeError, "Reconnect"):
            await self.call(hub, "refresh", entry_id="entry1")
        self.assertEqual(entry["state"], "reauth_required")
        with self.assertRaisesRegex(RuntimeError, "Reconnect"):
            await self.call(hub, "refresh", entry_id="entry1")
        self.assertEqual(len(hub.notifications), 1)

        # Reconnect: new token for the same entry, set up again → loaded.
        hub.failed = False
        self.assertTrue(await hub.run_command("reauth entry1"))
        self.assertEqual((entry["state"], entry["error"]), ("loaded", None))
        self.assertEqual(list(hub.entries), ["entry1"])
        self.assertEqual(hub.states["sensor.token"]["state"], hub.tokens["entry1"]["access_token"])
        self.assertEqual(hub.states["sensor.token"]["state"], "fake-access-4")

        # request_reauth from a running entry (e.g. the cloud answered 401).
        await self.call(hub, "rejected", entry_id="entry1")
        self.assertEqual(entry["state"], "reauth_required")
        self.assertIn("401 from cloud", entry["error"])
        self.assertEqual(len(hub.notifications), 2)
        with self.assertRaisesRegex(RuntimeError, "unknown entry_id"):
            await self.call(hub, "rejected", entry_id="nope")
        self.assertFalse(hub.failed)

    async def test_auth_failed_setup_and_reauth_flow(self) -> None:
        hub = await self.start("locked", PASSWORD_PLUGIN, oauth2=False)
        # AuthFailed in setup_entry → reauth_required, not a plain failure.
        self.assertTrue(await hub.run_command('entry-add {"password": "bad"}'))
        entry = hub.entries["entry1"]
        self.assertEqual(entry["state"], "reauth_required")
        self.assertIn("wrong password", entry["error"])
        self.assertFalse(hub.failed)

        # No [oauth2]: token requests are refused.
        with self.assertRaisesRegex(RuntimeError, r"no \[oauth2\]"):
            await self.call(hub, "token", entry_id="entry1")

        # Reconnect runs the plugin's reauth flow; its result updates the same entry.
        self.assertTrue(await hub.run_command("reauth entry1"))
        self.assertEqual(hub.flow["entry_id"], "entry1")
        self.assertTrue(await hub.run_command('flow-step reauth {"password": "good"}'))
        self.assertIsNone(hub.flow)
        self.assertEqual((entry["state"], entry["options"]["password"]), ("loaded", "good"))
        self.assertEqual(list(hub.entries), ["entry1"])
        self.assertEqual(hub.states["sensor.status"]["state"], "ok")
        self.assertFalse(hub.failed)

    async def test_multi_step_flow_menu_back_and_errors(self) -> None:
        hub = await self.start("wizard", WIZARD_PLUGIN, oauth2=False)
        self.assertTrue(await hub.run_command("flow"))
        menu = hub.flow["shown"]
        self.assertEqual((menu["type"], menu["options"][0]["id"], menu["title"], menu["total_steps"]), ("menu", "manual", "How", 3))
        self.assertTrue(await hub.run_command("flow-step manual"))
        self.assertEqual(hub.flow["shown"]["step_id"], "manual")
        self.assertTrue(await hub.run_command('flow-step manual {"host": "10.0.0.5"}'))
        creds = hub.flow["shown"]
        self.assertEqual((creds["step_id"], creds["last_step"], creds["title"]), ("creds", True, "Sign in"))
        # A rejected password re-shows the step: nothing new to go back to.
        self.assertTrue(await hub.run_command('flow-step creds {"user": "ann", "password": "x"}'))
        self.assertEqual(hub.flow["shown"]["errors"], {"password": "wrong"})
        self.assertEqual(len(hub.flow["history"]), 2)
        # Back: the address form with what was typed, then the menu.
        self.assertTrue(await hub.run_command("flow-back"))
        back = hub.flow["shown"]
        self.assertEqual((back["step_id"], back["schema"]["properties"]["host"]["default"]), ("manual", "10.0.0.5"))
        self.assertTrue(await hub.run_command("flow-back"))
        self.assertEqual(hub.flow["shown"]["type"], "menu")
        self.assertFalse(hub.failed)
        self.assertTrue(await hub.run_command("flow-back"))
        self.assertTrue(hub.failed, "nothing left to go back to")
        hub.failed = False
        # Forward again to the end.
        self.assertTrue(await hub.run_command('flow-step manual {"host": "10.0.0.6"}'))
        self.assertTrue(await hub.run_command('flow-step creds {"password": "pw"}'))
        self.assertIsNone(hub.flow)
        self.assertEqual(hub.entries["entry1"]["options"], {"host": "10.0.0.6", "password": "pw"})
        self.assertFalse(hub.failed)


    async def test_plugin_scope_matches_the_hub(self) -> None:
        hub = await self.start("scoped", SCOPE_PLUGIN, oauth2=False, scope=SCOPE_TOML)
        hub.write_state("lock.front_door", "locked", {})
        hub.write_state("sensor.outside", "3", {})
        r = await self.call(hub, "probe")
        ok = {k for k, v in r.items() if v == "ok"}
        self.assertEqual(ok, {"own", "declared_call", "fire_ok", "read_own", "read_sensor", "subscribe_declared"}, r)
        self.assertIn("register_entity", r["foreign"])
        self.assertIn("register_entity", r["remove_foreign"])
        self.assertIn("call_services", r["undeclared_call"])
        self.assertIn("fire_events", r["fire_other"])
        self.assertIn("read_states", r["read_foreign"])
        self.assertIn("subscribe_events", r["subscribe_all"])
        self.assertEqual(hub.states["lock.front_door"]["state"], "locked")


if __name__ == "__main__":
    unittest.main()
