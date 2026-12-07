"""Ping presence example plugin: one presence binary_sensor per host."""

import asyncio
import os
import re
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path[:0] = [HERE, os.path.join(HERE, "..", "..", "..", "sdk", "python")]
from alfred_plugin import Plugin  # noqa: E402

p = Plugin()
hosts = {}  # entity_id -> {"host", "entity", "last_seen"}


async def ping(host: str, timeout_s: float) -> float | None:
    """Return round-trip ms or None. Uses the system `ping` (no root needed)."""
    if sys.platform == "darwin":
        args = ["ping", "-c", "1", "-W", str(int(timeout_s * 1000)), host]  # -W in ms on macOS
    elif sys.platform.startswith("win"):
        args = ["ping", "-n", "1", "-w", str(int(timeout_s * 1000)), host]
    else:
        args = ["ping", "-c", "1", "-W", str(max(1, int(timeout_s))), host]  # seconds on Linux
    try:
        proc = await asyncio.create_subprocess_exec(*args, stdout=asyncio.subprocess.PIPE,
                                                    stderr=asyncio.subprocess.DEVNULL)
        out, _ = await asyncio.wait_for(proc.communicate(), timeout_s + 2)
    except (asyncio.TimeoutError, FileNotFoundError):
        return None
    if proc.returncode != 0:
        return None
    m = re.search(rb"time[=<]([\d.]+)", out)
    return float(m.group(1)) if m else 0.0


async def check(eid: str) -> None:
    h = hosts[eid]
    cfg = p.config
    rtt = await ping(h["host"], float(cfg.get("timeout", 1)))
    now = time.time()
    if rtt is not None:
        h["last_seen"] = now
    home = h["last_seen"] is not None and now - h["last_seen"] <= float(cfg.get("consider_home", 180))
    await h["entity"].set(
        "on" if home else "off",
        host=h["host"],
        round_trip_ms=rtt,
        last_seen=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(h["last_seen"])) if h["last_seen"] else None,
    )


async def check_all() -> None:
    await asyncio.gather(*(check(e) for e in hosts))


@p.on_init
async def init(config):
    targets = config.get("hosts") or []
    if not targets:
        p.log.warn("no hosts configured")
    for t in targets:
        if isinstance(t, str):
            t = {"host": t}
        name = t.get("name") or t["host"]
        ent = await p.entity(domain="binary_sensor", unique_id=f"ping_{t['host']}", name=name,
                             device_class="presence", icon="account")
        hosts[ent.entity_id] = {"host": t["host"], "entity": ent, "last_seen": None}
    p.every(max(5, int(config.get("interval", 30))), check_all)


@p.service("ping_presence", "refresh", description="Ping all hosts now",
           fields={"entity_id": {"description": "Limit to these sensors", "required": False}})
async def refresh(call):
    targets = [e for e in call.entity_ids if e in hosts] or list(hosts)
    await asyncio.gather(*(check(e) for e in targets))
    return {e: hosts[e]["entity"].state for e in targets}


p.run()
