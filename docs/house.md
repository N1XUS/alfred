# House model + floor plan

Alfred knows how the house actually looks: floors, room outlines in metres, walls, doors, windows, stairs, heat emitters and where each device hangs. The UI draws it as a live 3D/2D house; heating uses it for physics priors.

## Getting your house in

Four ways, all ending in the same validated plan:

- **Photo / scan / PDF of a floor plan** — attach it in chat (assistant calls `read_floor_plan`), or the upload button on the house card (Heating page / Home) when no plan exists.
  - Hub sends the picture to the configured AI provider (vision; Anthropic supports images + PDF pages, OpenAI-compatible: images only).
  - Model transcribes rooms (polygons + written m²), doors, windows, stairs, terraces/balconies into JSON, using dimension labels on the plan.
  - Multi-dwelling sheets (semi-detached halves, units A–D): only one dwelling — the one in the user's hint ("unit C"), else the first.
  - Scale: dimension labels → metres; else written room areas (k = √(Σpx² / Σm²)); else `needs_scale` ("How long is the bottom wall of the living room?"); answer once, everything is scaled.
  - Self-check (up to 3 rounds, `vision::REFINE_ROUNDS`): hub draws the transcription (`house/render.rs`, PNG, numbered rooms, doors red, windows blue) → model gets picture + drawing + legend + drawn-vs-written area check → returns corrected JSON or `done`. Rounds logged in `notes`.
  - Chat result = draft + preview card; `house.apply_draft {draft_id}` saves it after the user agrees.
  - Hub validates: closed outlines, no overlaps (> 0.25 m²), vertices snapped (1 cm grid, neighbouring walls within 15 cm merged), openings snapped onto walls, rooms matched to existing areas by name (missing areas created on confirm).
  - Preview drawn with the real renderer → Confirm saves.
- **Chat** — tell Alfred: "the kitchen is 4 by 3.5 and it's north of the living room", "move the bathroom radiator to the outer wall", "the hall sensor hangs at 1.5 m", "add a window on the east wall of the office". The assistant calls `house.*` services (below); read `house.describe` first.
- **Import files** (`house.import` service or the upload button):
  - Apple RoomPlan: the JSON variant of `CapturedRoom` / `CapturedStructure` (iOS 17 multi-room, `sections` labels → room names, `story` → floor). Walls are chained into room outlines; doors, openings and windows (with sill height) come along; furniture objects are ignored. USDZ is not parsed: export JSON from the scanning app (`CapturedRoom` is `Codable`; most RoomPlan apps offer "Export JSON").
  - SVG floor plan: closed `path` / `rect` / `polygon` shapes with a label (`data-room`, `inkscape:label`, `<title>`, a meaningful `id`, or a `<text>` inside) become rooms; groups labelled "… floor" / "level" become floors; scale from `data-px-per-m` on `<svg>`, a `px_per_m` field, or one known length.
  - ha-floorplan SVG: ids `area.<id>` / `room.<id>` are rooms linked to areas; ids that are entity ids (`light.kitchen`, `binary_sensor.door`) become device placements.
  - Magicplan XML (rooms only, best effort). Magicplan CSV has no geometry: not supported.
  - Sketch JSON (`{floors:[{rooms:[{name, rect:[x0,y0,x1,y1]}]}]}`) and plain plan JSON.
- **By hand**: the editor (below); in the house view, drag a device dot to move it; "Place device" → tap the plan.

## Data model (`house/plan` in storage)

- Coordinates: metres, x right, y down (like images). `north_deg` = compass bearing of plan-up (0 = up is north). No address / geolocation.
- Floors: `id, name, level (0 = ground), height_m` (slab to slab).
- Rooms: `id, name, area_id, polygon, ceiling_m, kind` (`balcony` / `terrace` = outdoor: no walls; `garage` = unheated).
- Doors / windows: point on a wall + width (windows: height, sill); `entity_id` of the contact / lock / garage cover.
- Stairs: polygon + `to_level`.
- Room / emitter `assumed: true` = guessed (not in source plan, unknown size/power); confirm with user.
- Emitters: `radiator | underfloor | mat | ac | wall_heating`, room, position (radiators / AC snap to the wall, 8 cm in) or coverage polygon, circuit, `entity_id`, `power_w` / `w_per_m2`. Water-heated floors / walls: `extra_valves` = further valves of the same area (one per pipe loop); running when any is open; tidied on save (no repeats, `entity_id` always the first).
  - `wall_heating` (water "underwall" heating): `at` (panel centre) + `length_m` (default: the free stretch of wall around `at`, clear of doors / windows by 0.1 m and corners by 0.2 m, max 4 m) + `height_m` (1.6) + `bottom_m` (0.3); snapped onto the nearest wall of its room (3 cm in, centre kept ≥ length/2 from the corners); power = 100 W/m² × panel area unless `w_per_m2` / `power_w`. Hydronic: boiler flow lines like underfloor.
- Equipment (`floor.equipment`, omitted when empty): `{id, kind, name?, at, angle_deg?, entity_id?, power_entity?}` + per kind:
  - `hot_water_tank` (DHW cylinder / accumulator): `capacity_l` (default 200 → Ø 0.55 m × ~1.1 m).
  - `water_pump` (circulation pump).
  - `battery`: `capacity_kwh` (default 10; cabinet 0.6 × 0.24 m, height from kWh).
  - `solar_panels`: `polygon`, or `size [along, across]` centred on `at` + `angle_deg`; `tilt_deg`, `peak_kw`. Over an indoor room of the top floor = on the roof (laid on the drawn gable roof); else terrace / garden rows (default tilt 15°).
  - Tank / pump / battery stand flat against the nearest wall within 0.8 m (`edit::snap_to_wall`, inset = half depth) unless `angle_deg` given.
  - Live: `entity_id` = state (heater / pump switch, inverter, battery state of charge %); `power_entity` = W / kW sensor (solar output, battery + charge / − discharge).
- Placements: `entity_id → (floor, x, y, height_m)`.
- Heat source: boiler / heat pump position, `entity_id`, `power_entity` (drives the energy lines).

## Derived data

Computed on read (`GET /api/house`, `house.get`):

- Walls split into exterior / interior pieces from polygon adjacency; exterior pieces carry outward normal + orientation N/E/S/W (north angle).
  - Edges facing each other across ≤ 0.35 m = one shared wall (sketches/scans omit wall thickness).
  - Uncovered edge facing another room within 3 m (unassigned hall, stairwell) = inner wall; stubs ≤ 0.35 m at partition ends = inner.
  - Roof/ground cover: storey whose rooms + stairs fill ≥ 85 % of its bbox counts as a full slab (gaps, voids covered).
  - Stairs drawn on both floors counted once; upstairs void links to nearest touching room.
- Doors / windows snapped to walls: interior (2 rooms) or exterior, orientation, window area.
- Per room: area m², volume, perimeter, ceiling, exterior wall length per orientation, window area per orientation, roof area (not covered by the floor above), ground area, label point.
- Adjacency graph: shared walls (m), doors, floor/ceiling overlaps between levels (m²), stairs.
- Equipment: room, wall angle, solar footprint polygon, `on_roof`, tilt default, body size (`width_m`/`depth_m`/`height_m`; solar `width_m` = footprint m²).
- Wall heating emitters: effective `length_m` / `height_m` / `bottom_m`, `coverage_m2` = panel area.
- Placements: room, area, sensor role from height: ≤ 0.3 m `floor_surface`, ≤ 0.8 m from a radiator/AC `near_heat_source`, ≥ ceiling − 0.5 m `room_air`, 0.9–2 m `occupant_zone`.

## What heating gains

Read API (`crate::house`): `facts(hub)`, `area_facts(hub, area_id)`, `entity_facts(hub, entity_id)`; same data via `house.get`.

- `loss_per_h` prior (1/h, heating model unit) = UA × 3.6 / C:
  - UA = U_wall 0.35 × net exterior wall + U_window 1.3 × windows + U_roof 0.2 × roof + U_ground 0.3 × ground + 0.34 × 0.5 ACH × volume (W/K).
  - C = 1.2 kJ/K·m³ air + 15 kJ/K per m² floor (furniture + surface layer).
- Neighbour coupling priors (W/K and 1/h): internal wall 1.8 W/m²K × shared wall × height, open door ~8 W/K per m width, slab 1.2 W/m²K × overlap, stairs 40 W/K.
- Mat / underfloor power = W/m² × coverage area (mat default 150, underfloor 70); wall heating 100 W/m² × panel area; radiator ≈ 1 kW per metre unless `power_w` given.
- Sensors within 0.8 m of a radiator / AC / wall-heating panel = `near_heat_source`.
- Solar gain: `solar_aperture_m2` = Σ window area × g 0.6 × orientation factor (S 1, E/W 0.6, N 0.15); × irradiance (W/m²) = gain in W.
- Sensor role per placed sensor (height + distance to emitters); placing a device also moves the entity into the room's area and writes `options.house = {floor_id, room_id, height_m, sensor_role}`.

- What the house view shows as heating: a zone whose `area_id` is the room's area, or an emitter linked to one of the zone's valves. Zones with neither heat unseen (new plan, renamed rooms, demo heating):
  - repair `heating:plan` (info, can be ignored until it changes) → notice on Home and Heating → dialog *Match rooms*
  - `heating.check_plan` finds them and guesses rooms by name; `heating.match_rooms` moves the zone to the room's area
  - assistant: told to run `list_repairs` / `heating.check_plan` when heating is on but the view shows none

## Services (`house.*`, all return response data, exposed to the assistant / MCP automatically)

- `get`, `describe`, `validate {plan?}`, `set_plan {plan, create_areas}`, `clear`, `import {format, data, px_per_m?, apply?}`, `apply_draft {draft_id}` (save a chat draft; last 10 kept, `GET /api/house/drafts/{id}` previews one), `undo_replace` (put back the plan a whole-plan replacement overwrote)
- `set_north {north_deg}`, `set_floor {floor, name?, level?, height_m?}`
- `update_room {room, polygon | size + relative_to + side + align | size + at, name?, kind?, ceiling_m?, area_id?, floor?}`, `remove {id}`
- `add_door {at | between [a, b] | room + side, width_m, entity_id}`, `add_window {at | room + side + offset, width_m, height_m, sill_m, entity_id}`, `add_stairs`
- `add_emitter {kind, room, at | wall, polygon?, circuit, entity_id, extra_valves, power_w, w_per_m2, length_m, height_m, bottom_m}` (kind aliases: `underwall`, `wall`, `water_wall_heating` → `wall_heating`), `move_emitter {id | room + kind, at | to: exterior|north|…, entity_id (null = unlink), extra_valves (replaces the list), length_m, height_m}`
- `set_equipment {id?, kind, at | room (+ wall) | polygon, floor?, angle_deg?, entity_id, power_entity (null = unlink), capacity_l, capacity_kwh, peak_kw, size, tilt_deg}`: add, or change / move by id; `remove {id}` deletes it.
- `place_device {entity_id, floor, x, y | room, height_m}`, `move_device {entity_id, …}`, `set_heat_source`
- Every edit re-validates; a change that breaks the plan (overlap, broken outline) is refused and nothing is saved. Event `house_updated` after each change.

## Drawing

- 3D (`ui/src/components/house/three/`): radiators / AC / wall-heating panel (thin panel on the wall face, warm while heating); tank = tall cylinder (heating band glows when on), pump = motor + volute on a pipe (impeller spins when on), battery = cabinet with a charge bar (red ≤ 15 %), solar = merged dark-blue panel grid (lit while `power_entity` > 0). Tap an emitter / equipment (or its badge) → chip: name (fallback "Room kind"), kind, room, power, state, linked entity's quick action or Boost of the room's zone, "Link a device" (`move_emitter` / `set_equipment`), "Show room".
- Device glyphs (`live.ts` `devLive`, by domain / device_class):
  - `climate` that can cool (`hvac_modes` has cool / dry / fan_only, or id like `ac`, `aircon`, `split`) = AC box; other `climate` = `thermostat`: wall dial with a ring (warm while heating) and two ticks: current (neutral) and target (orange), 5–30 °C over ±135°.
  - `sensor` temperature = `temperature` wall puck with a thermometer; temperature with a humidity sibling (same registry `device_id`, else same id with temperature ↔ humidity) or a humidity sensor = `temp_humidity` (square puck, thermometer + droplet).
  - `cover` with device_class / id curtain | blind | shade | shutter | awning = `curtain`: rail + fabric on the nearest wall, width of the nearest window + 0.3 m; curtains gather to the sides, blinds roll up with `current_position`.
  - `binary_sensor` motion / occupancy / presence = PIR dome; floor pulse only while detected.
  - `vacuum` = low disc on the floor at its placement (dock); circles the dock while `cleaning` (no integration reports map positions yet).
  - Wall glyphs sit on the face of the nearest wall within 0.4 m, facing into the room.
- 2D plan: wall heating = hatched band on the room side of its wall (glow while heating); tank teal circle, pump red disc with a (spinning) arrow, battery box with charge bar, solar = panel grid.
- PNG (`render.rs`, `view_house_plan`): wall heating = peach band inside the wall; tanks teal circles, pumps purple diamonds, batteries green boxes, solar dark-blue areas with a grid.

## HTTP

- `GET /api/house` → `{plan, derived, issues, can_undo}` (plan null when none).
- `PUT /api/house {plan, create_areas}` (admin) → snapshot + `carried {kept, unplaced}`; replaces the stored plan (see Replacing the plan). `DELETE /api/house` (admin).
- `POST /api/house/undo` (admin) → snapshot; puts back the replaced plan (409 when there is none).
- `POST /api/house/preview {plan, scale?}` → `{plan, derived, issues, areas, needs_scale, notes, replaces}`; nothing saved.
- `POST /api/house/import {format: image|pdf|roomplan|svg|ha_svg|magicplan|sketch|json, data (base64 for image/pdf, else text), media_type?, known_length_m?, px_per_m?, hint?}` → preview (25 MB limit).

## Replacing the plan (`house/replace.rs`)

- Whole-plan saves (`PUT /api/house`, `import {apply: true}`, `apply_draft`) replace the stored plan; `set_plan` and the edit services don't.
- Devices carried over by room name (case/space-insensitive): same relative spot in the namesake room (bounding box; label point when that falls outside an odd shape), mounting height kept; same floor level preferred when several floors have the name. Devices the new plan places itself stay as the new plan has them.
- Devices whose room has no namesake (or that stood outside every room) are left off the plan: `unplaced`.
- Previews of a replacement carry the devices already and list them in `replaces {kept, unplaced}`.
- Undo: the replaced plan is kept under `house/plan_prev` until the next save / clear (`can_undo`); `POST /api/house/undo` or `house.undo_replace` puts it back once.
- UI: "Edit house" menu (Home corner tools, Heating house view; admins): Edit rooms and floors (below), Upload a new floor plan (import preview + replace warning + toast with Undo), Redo the house questions (`onboarding.restart`, keeps the plan), Undo the plan replacement.

## Editing by hand (`ui/src/components/house/edit/`)

- `PlanEditor.tsx`: full-screen dialog from "Edit house" → "Edit rooms and floors" (admins). Top-down SVG of one floor; floor below as a light footprint with dashed walls, drawn through this floor's rooms; live 3D preview beside it on wide screens.
- Every change saves at once through `house.set_plan` (debounced ~0.5 s, queued) → hub normalizes + validates (`save`); a refused save rolls the editor back and shows the reason. After a save the editor takes over the area ids the hub gave new rooms (else a rename would create a second area). Closing right after a change still saves; reopening meanwhile starts from the unsaved plan. Undo / Redo inside the editor (50 steps; keyboard moves of the same thing within 1.5 s are one step). A hand edit is a save, so it ends the replace-undo window.
- Rooms: drag to move (doors / windows on its walls, emitters, equipment, device placements and the heat source inside come along); select → corner handles (drag; double-click / Delete removes, min 3) and walls (drag the wall or its handle along the wall's normal, resize cursor; double-click / Enter adds a corner); rename (side panel, or double-click / Enter on the selected room opens a dialog; the linked area follows, also on undo / redo, when it still had the old name); ceiling height (1.8–8 m, empty = floor height); split in half (longer side, new room "Name 2" or the next free number, emitters follow their half); merge with a neighbour sharing ≥ 0.3 m of straight wall; delete (devices inside stay, outside any room).
- Wall lengths (metres, 1 cm; follow a drag live): every wall of the selected room, outside when there is no space inside; other rooms show equal parallel walls once, and only where the text fits (`wallLabels`).
- Floors: add (above the top one, same height), rename, height (2–8 m), move up / down (swaps levels), delete only when empty (its placements go).
- Snapping (`geometry.ts`, unit-tested in `geometry.test.ts`): 10 cm grid; corners snap to other rooms' corners, then onto their walls, then line up per axis, within ~10 px; room moves and wall moves snap the same way. Refused before saving: fewer than 3 corners, crossing walls, under 0.5 m², overlapping another room (status line says which).
- Keyboard: Tab to a room or handle; arrows move 10 cm (Shift 50 cm); Ctrl/Cmd+Z, Shift+Ctrl/Cmd+Z or Ctrl+Y; Escape deselects, then closes. Touch: pointer events with capture; pan by dragging the background, two fingers zoom and pan (a drag in progress is dropped), wheel / buttons zoom; handles reach 18 px on coarse pointers; double tap = double click; a cancelled touch changes nothing. Fits a phone in landscape (compact header under 520 px height).
- Things (`Things.tsx`, `things.ts`, unit-tested in `things.test.ts`): "Place" menu → tap the spot (Escape cancels; keyboard: Enter on a room). Thermostat / other device (entity picker, not yet placed ones), radiator, floor heating, heating mat, wall heating, AC, boiler / heat pump, hot-water tank, pump, battery, solar panels.
  - Radiators, AC, wall heating snap to the nearest wall of the room they are dropped in (needs a room); boiler, tank, pump, battery to a wall within 0.8 m, else stand free; devices to a wall within 0.2 m, else 10 cm grid. Same insets as the hub.
  - Floor heating / mat: drag out a rectangle (cut off 10 cm from the walls of the room the drag starts in, follows an L-shaped room; size shown while drawing), or tap: the first in a room covers it (10 cm gap), the next starts as 1 m². One that covers the room follows it when the room is reshaped or split. Must stay inside one room, ≥ 0.2 m². Solar: drag out, or tap for 3.1 × 3.4 m, anywhere.
  - Reshape: corner and wall handles. Pushing the wall beside a point added to a straight edge makes a right-angled step (L-shapes) instead of slanting the neighbour (`pushEdge`; heated areas and solar only).
- Point menu: right-click (Ctrl + click on a Mac) or a 0.5 s long press on an outline → "Add a point here" (nearest edge, 10 cm steps along it) or, on a corner, "Remove this point" (min 3). Works on the selected shape, else the heated area under the pointer, else the room. A point left on a straight edge is dropped by the hub, so it is gone after reopening.
  - One heat source: placing it again moves it (also to another floor), links kept. Same for a device already on the plan.
  - Badge = drag / tap / Tab + arrows / Delete; side panel: name, size, power, linked entities (floor / wall heating: any number of valves), device height; empty number = the hub's default. Removing needs no confirmation (Undo).
  - `set_plan` tells the registry about devices it places, moves to another room / height or removes, like `place_device` (`edit::set_plan`): room's area + `options.house`. An area chosen by hand stays while the device stays in its room.
- Not yet: doors / windows, stairs.

## Demo

- Demo = the sample house, exactly `sketches/house.json` (same as heating reference scenario; room id = area id = heating zone id):
  - Floor 1: Garage (front-left, smart door, unheated), Entrance, Boiler room (`utility`, front right, electric boiler), WC (behind it, no window), Corridor, Living + Kitchen (stairs inside, garden doors).
  - Floor 2: Balcony over garage, Master bedroom, Bedroom 2, Landing (`hall2`, trimmed where sketch rect overlaps secondary bathroom / bedroom 4), Secondary bathroom (`bath_sec`), Bedroom 4, Bathroom (`bath2`, only electric mat; not drawn in sketch, position confirmed).
  - Heating: 18 kW electric boiler (3 × 6 kW, night tariff); floor 1 one water underfloor circuit (slab) + radiators; floor 2 radiators; electric mats 150 W/m² in `bath2` and `bath_sec` (`bath_sec` mat 5 m² = 0.75 kW, `assumed: true`).
  - Devices: TRVs, sensors at floor / 1.5 m / ceiling, contacts, lights, TV, speaker, Wi-Fi router + AP, entrance camera, washing machine plug, boiler. Entities the demo doesn't create = placeholders.
  - Reseeded on start while stored plan still equals the last seed (`house/demo_seed`); user-edited plans kept.

## Auto-layout (`house/layout.rs`)
- Room list → believable plan: default size per kind (living 5.2×4.4, bedroom 3.8×3.4, bath 2.6×2.4 …), squarified treemap into one rectangular footprint shared by all floors (walls line up, rooms tile it exactly).
- `parse_rooms("kitchen, 2 bedrooms and a wc")` → Kitchen, Bedroom 1, Bedroom 2, WC; `kind_of` maps names to kinds.
- Optional assumed emitters (radiators on an exterior wall / underfloor / mixed: underfloor on the ground floor) and heat source (boiler room → garage → kitchen → hall).
- Every room / emitter `assumed: true` (labels show "?"); fix by import, drag, or `house.update_room`.
- Used by the first-run interview (`docs/onboarding.md`).
