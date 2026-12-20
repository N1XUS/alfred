// "Replace with…" mock (docs/replace-device.md): an old and a new motion sensor, `device.replace` and its undo. Pairs by
// domain + device class only; the hub's real rules are in crates/alfred/src/replace/matching.rs.
const undos = new Map();
let ctx;

export function registerReplaceMock(c) {
  ctx = c;
  const dev = (id, name, model, area_id) => c.devices.push({ id, name, manufacturer: model.split(" ")[0], model, sw_version: null, area_id, platform: "mqtt", identifiers: [] });
  dev("motion_old", "Hallway sensor", "Aqara RTCGQ11LM", "living_room");
  dev("motion_new", "SNZB-03P", "SONOFF SNZB-03P", null);
  const sensor = (device_id, id, state, name, device_class, unit) =>
    c.add(id, state, { friendly_name: name, device_class, ...(unit ? { unit_of_measurement: unit, state_class: "measurement" } : {}) }, null, { device_id });
  sensor("motion_old", "binary_sensor.hallway_motion", "off", "Hallway motion", "motion");
  sensor("motion_old", "sensor.hallway_illuminance", "42", "Hallway illuminance", "illuminance", "lx");
  sensor("motion_old", "sensor.hallway_battery", "8", "Hallway battery", "battery", "%");
  sensor("motion_new", "binary_sensor.snzb_03p_motion", "on", "SNZB-03P motion", "motion");
  sensor("motion_new", "sensor.snzb_03p_battery", "100", "SNZB-03P battery", "battery", "%");
}

const of = (id) => [...ctx.reg.values()].filter((e) => e.device_id === id);
const name = (id) => ctx.states.get(id)?.attributes.friendly_name ?? id;
const kind = (id) => `${id.split(".")[0]}.${ctx.states.get(id)?.attributes.device_class ?? ""}`;

function swap(oldId, newId, pairs) {
  for (const p of pairs) {
    const [a, b] = [ctx.reg.get(p.entity_id), ctx.reg.get(p.new_entity_id)];
    [a.device_id, b.device_id] = [b.device_id, a.device_id];
    const [sa, sb] = [ctx.states.get(p.entity_id), ctx.states.get(p.new_entity_id)];
    [sa.state, sb.state] = [sb.state, sa.state];
  }
  const [a, b] = [oldId, newId].map((id) => ctx.devices.find((d) => d.id === id));
  [a.name, b.name, a.area_id, b.area_id] = [b.name, a.name, b.area_id, a.area_id];
}

/** `device.replace`; undefined when the call is another service. */
export function replaceService(domain, service, body, user) {
  if (domain !== "device" || service !== "replace") return undefined;
  const bad = (message, status = 400) => Object.assign(new Error(message), { status });
  if (!user.is_admin) throw bad("admin only", 403);
  const [oldId, newId] = [body.old_device_id, body.new_device_id];
  if (oldId === newId) throw bad("Pick two different devices.");
  const free = of(newId);
  const pairs = [];
  const left = [];
  for (const e of of(oldId)) {
    const i = free.findIndex((x) => kind(x.entity_id) === kind(e.entity_id));
    if (i < 0) left.push({ entity_id: e.entity_id, name: name(e.entity_id), reason: "no_match" });
    else pairs.push({ entity_id: e.entity_id, name: name(e.entity_id), new_entity_id: free[i].entity_id, new_name: name(free.splice(i, 1)[0].entity_id) });
  }
  if (!pairs.length) throw bad("The two devices have no entities of the same kind, so there is nothing to move.");
  const report = {
    dry_run: !!body.dry_run,
    pairs,
    not_matched: { old: left, new: free.map((e) => ({ entity_id: e.entity_id, name: name(e.entity_id), reason: "no_match" })) },
    references: { automations: [{ id: "hall_light", name: "Hallway light on motion" }], scripts: [], dashboards: [] },
    new_in_use: [],
  };
  if (body.dry_run) return { changed_states: [], response: report };
  swap(oldId, newId, pairs);
  const undo_id = `replace_${Date.now()}`;
  undos.set(undo_id, () => swap(oldId, newId, pairs));
  return { changed_states: [], response: { ...report, failed: [], undo_id, summary: "Replaced" } };
}

/** `POST /api/ai/undo` of a replacement; false when the id is not one. */
export function replaceUndo(id) {
  const back = undos.get(id);
  back?.();
  return undos.delete(id);
}

/** `GET /api/devices/{id}/related`. */
export function relatedDevice(id) {
  const device = ctx.devices.find((d) => d.id === id);
  if (!device) return null;
  const entities = of(id).map((e) => {
    const s = ctx.states.get(e.entity_id);
    return { entity_id: e.entity_id, state: s.state, unit: s.attributes.unit_of_measurement, device_class: s.attributes.device_class, state_class: s.attributes.state_class };
  });
  return { device, area: ctx.areas().find((a) => a.id === device.area_id) ?? null, entities, automations: [], scripts: [], scenes: [], logbook: [] };
}
