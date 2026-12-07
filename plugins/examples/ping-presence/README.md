# ping-presence (Python)

device_tracker-like presence: one `binary_sensor` (`device_class: presence`) per host, `on` while the host answered a ping within `consider_home` seconds.

Uses the system `ping` binary (no root / raw sockets needed). Phones sleep their Wi-Fi — keep `consider_home` ≥ 180 s.

Attributes: `host`, `round_trip_ms`, `last_seen`.

Service: `ping_presence.refresh` (optional `entity_id` target) — ping now; response `{ entity_id: state }`.

Config:

| key | type | default | |
|---|---|---|---|
| `hosts` | array | – | `"192.168.1.20"` or `{ "host": "192.168.1.20", "name": "Anna's phone" }` |
| `interval` | integer | 30 | seconds between ping rounds |
| `consider_home` | integer | 180 | grace period before `off` |
| `timeout` | number | 1 | per-ping timeout, seconds |

## Try it

```sh
python3 sdk/testing/fake_hub.py plugins/examples/ping-presence \
  -c '{"hosts": [{"host": "127.0.0.1", "name": "Localhost"}, "192.0.2.1"]}' \
  -e 'wait binary_sensor.localhost on 5' -e 'call ping_presence.refresh' -e 'states'
```

Install: copy `sdk/python/alfred_plugin.py` into this folder, then install like any plugin.
