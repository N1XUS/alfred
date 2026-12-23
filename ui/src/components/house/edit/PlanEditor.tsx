// i18n: strict
// Hand editor for the house plan (#64): a top-down drawing of one floor. Drag a room to move it, its corners and
// walls to reshape it (snapping to the grid and to neighbouring walls), with the wall lengths beside them; rename, split, merge, delete rooms, set
// ceiling heights; place radiators, heated floors and walls, the boiler, equipment and devices (Things.tsx); add, rename, reorder and delete floors. Every change is saved at once through house.set_plan
// (the hub validates it, house/derive.rs) with Undo / Redo; the house behind the dialog follows live.
// Keyboard: Tab to a room or a handle, arrows move it (Shift = 50 cm), Delete removes, Enter on a wall adds a
// corner, Enter on the selected room renames it (as a double click does); while placing, Enter on a room puts it there; the menu key on a handle opens the point menu, Ctrl/Cmd+Z / Shift+Ctrl/Cmd+Z undo / redo, Escape deselects.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack, type Signal } from "@rivetjs/reactivity";
import { clientEffect, For, ref, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Dropdown } from "@rivetjs/ui/dropdown";
import { Label } from "@rivetjs/ui/label";
import { Modal } from "@rivetjs/ui/modal";
import { Segment } from "@rivetjs/ui/segment";
import { Spinner } from "@rivetjs/ui/spinner";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ArrowDown, ArrowUp, Check, Combine, Layers, Maximize, Minus, Plus, Redo2, Scissors, SquarePlus, Trash2, Undo2 } from "lucide";
import { api, errorMessage } from "../../../api/client.ts";
import { house, loadHouse, type Floor, type HousePlan, type Room } from "../../../api/house.ts";
import { areas } from "../../../api/store.ts";
import { t } from "../../../lib/i18n.ts";
import { FIELD, FormDialog } from "../../common.tsx";
import { confirm } from "../../confirm.tsx";
import { NumInput } from "../../DateTimeInputs.tsx";
import { Tip } from "../../Tip.tsx";
import { HouseScene } from "../HouseScene.tsx";
import {
  add,
  area,
  bbox,
  centroid,
  contains,
  edgeNormal,
  adoptAreas,
  dist,
  freeName,
  freeSpot,
  insertCorner,
  mergePolygons,
  moveEdge,
  neighbours,
  outlineAt,
  pinchView,
  problem,
  pushEdge,
  resizeCursor,
  segDist,
  snapDelta,
  snapEdgeOffset,
  snapPoint,
  splitInHalf,
  sub,
  tidy,
  wallLabels,
  type Box,
  type PolygonProblem,
  type Pt,
  type View,
  zoneProblem,
} from "./geometry.ts";
import { badgeBox, newThingName, PlaceMenu, ThingBadge, ThingBody, thingName, ThingPanel } from "./Things.tsx";
import { cover, inRoom, isZone, keyOf, moveThing, placeThing, recordOf, refitCovers, removeThing, roomAt, roomOf, samePolygon, shiftBy, sketchZone, thingsOn, type NewThing, type Thing, type ThingKind, type ThingRef } from "./things.ts";

const GRID = 0.1;
/** Snap distance and handle sizes, in screen pixels. */
const SNAP_PX = 10;
const HANDLE_PX = 7;
/** Reach of a handle under a finger, screen pixels (never more than a third of its wall, so the room stays draggable). */
const TOUCH_PX = 18;
/** Width of the strip along a selected room's wall that drags the wall, screen pixels. */
const WALL_PX = 10;
/** Cursor over a wall, by the direction it moves in. */
const WALL_CURSOR = { ew: "cursor-ew-resize", ns: "cursor-ns-resize", nwse: "cursor-nwse-resize", nesw: "cursor-nesw-resize" };
/** Text on the drawing: a surface-coloured outline keeps it readable over lines. */
const HALO = "pointer-events-none stroke-surface [paint-order:stroke] [stroke-linejoin:round]";
/** Two taps on a room or a handle within this time are a double tap (ms). */
const DOUBLE_TAP_MS = 350;
/** A finger held still this long opens the point menu (ms; iOS sends no contextmenu event). */
const LONG_PRESS_MS = 500;
/** Undo entries kept. */
const HISTORY = 50;
/** Keyboard moves of the same thing within this time are one undo step (ms). */
const COALESCE_MS = 1500;

const clone = (p: HousePlan): HousePlan => structuredClone(p);
const newId = (prefix: string) => `${prefix}_${Math.random().toString(36).slice(2, 8)}`;
/** Isolated left to right, or Hebrew and Arabic would show "m² 6.8". */
const fmtArea = (m2: number) => `\u2066${m2.toFixed(1)} m²\u2069`;
const fmtLength = (m: number) => `\u2066${m.toFixed(2)} m\u2069`;

/** Where a room's name and area go, and the space they take. */
function nameLabel(name: string, poly: Pt[], mpp: number) {
  const [x, y] = centroid(poly);
  const [x0, , x1] = bbox(poly);
  // shrink the name to fit the room (down to 8 px); the area line only where there is room for it
  const widthPx = (x1 - x0) / mpp - 8;
  const size = Math.max(8, Math.min(12, widthPx / Math.max(3, name.length * 0.6)));
  const showArea = widthPx > 56 && size >= 10;
  const half = Math.max(name.length * size * 0.3, showArea ? 22 : 0) * mpp;
  const box: Box = [x - half, y - size * mpp, x + half, y + (showArea ? 18 : 3) * mpp];
  return { x, y, size, showArea, box };
}

// Saves outlive the dialog (closing it right after a change still saves), so the queue is shared: a dialog opened
// again meanwhile starts from the plan still on its way, not from the older one the hub has.
let inflight: Promise<void> = Promise.resolve();
let unsaved: HousePlan | null = null;

/** The editor dialog; `open` is two-way. */
export function PlanEditor(props: { open: Signal<boolean> }) {
  // re-created only when the dialog opens (saves reload the house; the editor keeps its own copy and history)
  const ready = computed(() => props.open() && !!house()?.plan);
  return (
    <Modal.Content isOpen={props.open} size="full" isKeyboardDismissDisabled class="[@media(max-height:520px)]:p-3">
      {() => (ready() ? untrack(() => <Editor onClose={() => props.open.set(false)} />) : null)}
    </Modal.Content>
  );
}

type Drag =
  | { kind: "corner"; room: string; i: number; start: Pt; orig: Pt[]; moved: boolean }
  | { kind: "edge"; room: string; i: number; start: Pt; orig: Pt[]; moved: boolean }
  | { kind: "room"; room: string; start: Pt; orig: Pt[]; moved: boolean }
  | { kind: "thing"; thing: Thing; start: Pt; moved: boolean }
  | { kind: "draw"; what: NewThing & { kind: ThingKind }; start: Pt; moved: boolean }
  | { kind: "pan"; start: Pt; view: View; mpp: number; moved: boolean }
  | { kind: "pinch"; view: View; from: [Pt, Pt]; moved: boolean };
/** What the corner and wall handles act on: the selected room, or a heated floor / solar array (`zone`). */
interface Shape {
  /** Room id, or the key of the zone. */
  id: string;
  name: string;
  polygon: Pt[];
  zone: Thing | null;
}
interface Live {
  /** Id of the shape. */
  room: string;
  poly: Pt[];
  problem: PolygonProblem | null;
  /** How the room changed: wall i moved by `by`, or the whole room by `delta` (things on its walls come along). */
  edge?: { i: number; by: number };
  delta?: Pt;
}

function Editor(props: { onClose: () => void }) {
  const draft = signal<HousePlan>(clone(unsaved ?? untrack(house)!.plan!));
  const past = signal<HousePlan[]>([]);
  const future = signal<HousePlan[]>([]);
  let lastKey = "";
  let lastAt = 0;
  let saved = untrack(draft);

  const floors = computed(() => [...draft().floors].sort((a, b) => a.level - b.level));
  const floorKey = signal<string | number | null>(untrack(floors)[0]?.id ?? null);
  const floorId = computed(() => (floors().some((f) => f.id === floorKey()) ? String(floorKey()) : (floors()[0]?.id ?? "")));
  const floor = computed(() => draft().floors.find((f) => f.id === floorId()) ?? null);
  const rooms = computed(() => floor()?.rooms ?? []);
  const below = computed(() => {
    const f = floor();
    if (!f) return [];
    const lower = floors().filter((x) => x.level < f.level);
    return lower.at(-1)?.rooms ?? [];
  });
  const sel = signal<string | null>(null);
  const selRoom = computed(() => rooms().find((r) => r.id === sel()) ?? null);
  const live = signal<Live | null>(null);
  /** A thing being dragged: the plan as it would be saved. */
  const liveThing = signal<{ key: string; plan: HousePlan } | null>(null);
  const things = computed(() => thingsOn(liveThing()?.plan ?? draft(), floorId()));
  /** Selected thing (never together with a room). */
  const pick = signal<string | null>(null);
  const picked = computed(() => things().find((x) => x.key === pick()) ?? null);
  /** Waiting for a tap on the plan that says where this goes. */
  const placing = signal<NewThing | null>(null);
  const select = (room: string | null) => {
    pick.set(null);
    sel.set(room);
  };
  const selectThing = (key: string) => {
    sel.set(null);
    pick.set(key);
  };
  /** Gone from the plan (undo) = not selected. */
  const pickedKey = computed(() => picked()?.key ?? null);
  const shape = computed((): Shape | null => {
    const x = picked();
    if (x?.polygon) return { id: x.key, name: thingName(x), polygon: x.polygon, zone: x };
    const room = selRoom();
    return room && { id: room.id, name: room.name, polygon: room.polygon, zone: null };
  });
  const note = signal("");
  const saving = signal<"idle" | "saving" | "saved" | "error">("idle");

  // ---------------------------------------------------------------- view (zoom / pan)
  const svg = ref<SVGSVGElement>();
  const px = signal<[number, number]>([800, 500]);
  const fit = (): View => {
    // an empty floor shows the one below it (its ghost), to draw on
    const list = rooms().length ? rooms() : below();
    const all = list.flatMap((r) => r.polygon);
    const [x0, y0, x1, y1] = all.length ? bbox(all) : [0, 0, 8, 6];
    const pad = 1.5;
    // more room at the bottom, under the status line
    return [x0 - pad, y0 - pad, Math.max(4, x1 - x0) + 2 * pad, Math.max(3, y1 - y0) + 3.5 * pad];
  };
  const view = signal<View>(untrack(fit));
  /** The view grown to the canvas's shape (what is actually on screen). */
  const shown = computed((): View => {
    const [x, y, w, h] = view();
    const [pw, ph] = px();
    const aspect = ph / Math.max(1, pw);
    if (h / w > aspect) {
      const nw = h / aspect;
      return [x - (nw - w) / 2, y, nw, h];
    }
    const nh = w * aspect;
    return [x, y - (nh - h) / 2, w, nh];
  });
  /** Metres per screen pixel. */
  const mpp = computed(() => shown()[2] / Math.max(1, px()[0]));
  clientEffect(() => {
    const el = svg();
    if (!el) return;
    const ro = new ResizeObserver(() => {
      const b = el.getBoundingClientRect();
      if (b.width && b.height) px.set([b.width, b.height]);
    });
    ro.observe(el);
    const wheel = (e: WheelEvent) => {
      e.preventDefault();
      zoomAt(toPlan(e), e.deltaY > 0 ? 1.15 : 1 / 1.15);
    };
    el.addEventListener("wheel", wheel, { passive: false });
    return () => {
      ro.disconnect();
      el.removeEventListener("wheel", wheel);
    };
  });
  const zoomAt = (at: Pt, k: number) =>
    view.update(([x, y, w, h]) => {
      const nw = Math.min(200, Math.max(2, w * k));
      const f = nw / w;
      return [at[0] - (at[0] - x) * f, at[1] - (at[1] - y) * f, nw, h * f];
    });
  const zoomCenter = (k: number) => {
    const [x, y, w, h] = view();
    zoomAt([x + w / 2, y + h / 2], k);
  };
  const toPlan = (e: { clientX: number; clientY: number }): Pt => {
    const el = svg();
    const m = el?.getScreenCTM();
    if (!el || !m) return [0, 0];
    const p = new DOMPoint(e.clientX, e.clientY).matrixTransform(m.inverse());
    return [p.x, p.y];
  };
  // a floor switch shows the whole floor
  clientEffect(() => {
    floorId();
    view.set(untrack(fit));
    select(null);
    placing.set(null);
  });

  // ---------------------------------------------------------------- saving + history
  let timer: ReturnType<typeof setTimeout> | undefined;
  const save = () => {
    clearTimeout(timer);
    saving.set("saving");
    unsaved = draft();
    timer = setTimeout(() => {
      inflight = inflight.then(store);
    }, 450);
  };
  const store = async () => {
    const plan = draft();
    if (plan === saved) {
      // undone back to what the hub has, or a refused save already put it back
      if (unsaved === plan) unsaved = null;
      if (saving() === "saving") saving.set("saved");
      return;
    }
    try {
      await api.callService("house", "set_plan", { plan, create_areas: true });
    } catch (e) {
      clearTimeout(timer);
      saving.set("error");
      toast.danger(t("home.planedit.save_failed"), { description: errorMessage(e), timeout: 9000 });
      // back to what the hub has, and to its place in the history
      const p = past().lastIndexOf(saved);
      if (p >= 0) past.set(past().slice(0, p));
      const f = future().indexOf(saved);
      if (f >= 0) future.set(future().slice(f + 1));
      draft.set(saved);
      unsaved = null;
      return;
    }
    const before = saved;
    saved = plan;
    if (unsaved === plan) unsaved = null;
    if (draft() === plan) saving.set("saved");
    await loadHouse();
    const hub = house()?.plan;
    if (!hub) return;
    renameAreas(before, plan, hub);
    // The hub gave new rooms their areas: keep the ids everywhere, or the next save of a renamed room would look
    // like a room without an area and get a second one.
    const seen = new Map<HousePlan, HousePlan>();
    const adopt = (p: HousePlan) => {
      const next = seen.get(p) ?? adoptAreas(p, hub);
      seen.set(p, next);
      return next;
    };
    const wasUnsaved = unsaved;
    saved = adopt(saved);
    past.update((l) => l.map(adopt));
    future.update((l) => l.map(adopt));
    draft.set(adopt(draft()));
    if (wasUnsaved) unsaved = adopt(wasUnsaved);
  };
  /** A renamed room's area follows (also on undo / redo) while it still has the room's old name. */
  const renameAreas = (before: HousePlan, after: HousePlan, hub: HousePlan) => {
    const old = new Map(before.floors.flatMap((f) => f.rooms).map((r) => [r.id, r.name]));
    const ids = new Map(hub.floors.flatMap((f) => f.rooms).map((r) => [r.id, r.area_id]));
    for (const r of after.floors.flatMap((f) => f.rooms)) {
      const was = old.get(r.id);
      const id = ids.get(r.id);
      if (!id || was === undefined || was === r.name) continue;
      // not in the list yet: just made by the hub, under the old name
      const a = areas().find((x) => x.id === id);
      if (!a || a.name === was) void api.updateArea(id, { name: r.name }).catch(() => {});
    }
  };
  const commit = (next: HousePlan, key = "") => {
    const now = Date.now();
    const same = key !== "" && key === lastKey && now - lastAt < COALESCE_MS;
    lastKey = key;
    lastAt = now;
    if (!same) past.update((p) => [...p.slice(-(HISTORY - 1)), draft()]);
    future.set([]);
    draft.set(next);
    note.set("");
    save();
  };
  const undo = () => {
    const p = past();
    if (!p.length) return;
    future.update((f) => [draft(), ...f]);
    draft.set(p[p.length - 1]);
    past.set(p.slice(0, -1));
    lastKey = "";
    save();
  };
  const redo = () => {
    const f = future();
    if (!f.length) return;
    past.update((p) => [...p, draft()]);
    draft.set(f[0]);
    future.set(f.slice(1));
    lastKey = "";
    save();
  };
  /** Change the draft through a copy; `fn` returns false to cancel. */
  const edit = (fn: (p: HousePlan, f: Floor) => boolean | void, key = "") => {
    const p = clone(draft());
    const f = p.floors.find((x) => x.id === floorId());
    if (!f || fn(p, f) === false) return;
    commit(p, key);
  };

  // ---------------------------------------------------------------- room geometry
  const others = (roomId: string) => rooms().filter((r) => r.id !== roomId).map((r) => r.polygon);
  const check = (id: string, zone: Thing | null | undefined, poly: Pt[]): PolygonProblem | null => {
    if (!zone) return problem(poly, others(id));
    const f = floor();
    if (!inRoom(zone.kind) || !f) return zoneProblem(poly, null);
    // it may go to another room, but not lie across two
    const room = roomOf(f, poly);
    return room ? zoneProblem(poly, room.polygon) : "outside";
  };
  const opts = () => ({ grid: GRID, tol: SNAP_PX * mpp() });
  const explain = (p: PolygonProblem) => note.set(t(`home.planedit.problem.${p}`));

  /** Save a new outline for a room; doors and windows on a moved wall, and what stands in a moved room, come along. */
  const reshape = (l: Live, key = "") => {
    if (l.problem) return explain(l.problem);
    const zone = things().find((x) => x.key === l.room);
    if (zone) return edit((p, f) => moveThing(p, f, zone.ref, { polygon: l.poly }), key);
    edit((p, f) => {
      const r = f.rooms.find((x) => x.id === l.room);
      if (!r) return false;
      const old = r.polygon;
      r.polygon = l.poly.map(tidy);
      if (!l.delta) refitCovers(f, r.id, old, r.polygon);
      const shift = (at: Pt, by: Pt): Pt => tidy(add(at, by));
      if (l.delta) {
        const d = l.delta;
        const onWall = (at: Pt) => old.some((q, i) => segDist(at, q, old[(i + 1) % old.length]).d < 0.15);
        for (const o of [...f.doors, ...f.windows]) if (onWall(o.at)) o.at = shift(o.at, d);
        for (const e of f.emitters) {
          if (e.room_id !== r.id) continue;
          if (e.at) e.at = shift(e.at, d);
          if (e.polygon) e.polygon = e.polygon.map((q) => shift(q, d));
        }
        for (const q of f.equipment ?? []) {
          if (!contains(old, q.at)) continue;
          q.at = shift(q.at, d);
          if (q.polygon) q.polygon = q.polygon.map((c) => shift(c, d));
        }
        for (const pl of p.placements)
          if (pl.floor_id === f.id && contains(old, [pl.x, pl.y])) [pl.x, pl.y] = shift([pl.x, pl.y], d);
        if (p.heat_source && p.heat_source.floor_id === f.id && contains(old, p.heat_source.at)) p.heat_source.at = shift(p.heat_source.at, d);
      } else if (l.edge) {
        const n = edgeNormal(old, l.edge.i);
        const by: Pt = [n[0] * l.edge.by, n[1] * l.edge.by];
        const a = old[l.edge.i];
        const b = old[(l.edge.i + 1) % old.length];
        for (const o of [...f.doors, ...f.windows]) if (segDist(o.at, a, b).d < 0.15) o.at = shift(o.at, by);
        for (const e of f.emitters) if (e.room_id === r.id && e.at && segDist(e.at, a, b).d < 0.3) e.at = shift(e.at, by);
        for (const q of f.equipment ?? []) if (contains(old, q.at) && segDist(q.at, a, b).d < 0.5) q.at = shift(q.at, by);
        const hs = p.heat_source;
        if (hs && hs.floor_id === f.id && contains(old, hs.at) && segDist(hs.at, a, b).d < 0.5) hs.at = shift(hs.at, by);
      }
    }, key);
  };

  const step = (e: KeyboardEvent) => (e.shiftKey ? 0.5 : GRID);
  const arrow = (e: KeyboardEvent): Pt | null => {
    const s = step(e);
    return e.key === "ArrowLeft" ? [-s, 0] : e.key === "ArrowRight" ? [s, 0] : e.key === "ArrowUp" ? [0, -s] : e.key === "ArrowDown" ? [0, s] : null;
  };

  const moveCornerBy = (x: Shape, i: number, d: Pt) => {
    const poly = x.polygon.map((q, k) => (k === i ? tidy(add(q, d)) : q));
    reshape({ room: x.id, poly, problem: check(x.id, x.zone, poly) }, `corner:${x.id}:${i}`);
  };
  const moveRoomBy = (room: Room, d: Pt) => {
    const poly = room.polygon.map((q) => tidy(add(q, d)));
    reshape({ room: room.id, poly, problem: problem(poly, others(room.id)), delta: d }, `room:${room.id}`);
  };
  const moveEdgeBy = (x: Shape, i: number, by: number) => {
    const poly = (x.zone ? pushEdge : moveEdge)(x.polygon, i, by);
    reshape({ room: x.id, poly, problem: check(x.id, x.zone, poly), edge: { i, by } }, `edge:${x.id}:${i}`);
  };
  const removeCorner = (x: Shape, i: number) => {
    if (x.polygon.length <= 3) return note.set(t("home.planedit.problem.corners"));
    const poly = x.polygon.filter((_, k) => k !== i);
    reshape({ room: x.id, poly, problem: check(x.id, x.zone, poly) });
  };
  const addCorner = (x: Shape, i: number, at?: Pt) => reshape({ room: x.id, poly: insertCorner(x.polygon, i, at), problem: null });

  // ---------------------------------------------------------------- things
  const startPlacing = (what: NewThing) => {
    select(null);
    note.set("");
    placing.set(what);
  };
  /** At the tapped spot, or with the outline drawn by dragging. */
  const putAt = (p: Pt, outline?: Pt[]) => {
    const what = placing();
    if (!what) return;
    let ref: ThingRef | null = null;
    const id = newId(what.type === "emitter" || what.type === "equipment" ? what.kind : what.type);
    edit((plan, f) => {
      ref = placeThing(plan, f, what, p, id, newThingName({ type: "source" }), outline);
      return ref !== null;
    });
    // still placing: the next tap can be a better one
    if (!ref) return note.set(t("home.planedit.need_room"));
    placing.set(null);
    selectThing(keyOf(ref));
  };
  /** `plan` with the thing moved by `d` (null = it can't go there). */
  const movedThing = (x: Thing, d: Pt, snap: boolean): { plan: HousePlan; problem: PolygonProblem | null } | null => {
    const plan = clone(draft());
    const f = plan.floors.find((y) => y.id === floorId());
    if (!f) return null;
    if (x.polygon) {
      const poly = shiftBy(x.polygon, snap ? snapDelta(x.polygon, d, others(""), opts()) : d);
      return moveThing(plan, f, x.ref, { polygon: poly }) ? { plan, problem: check(x.key, x, poly) } : null;
    }
    return moveThing(plan, f, x.ref, { at: add(x.at, d) }) ? { plan, problem: null } : null;
  };
  const moveThingBy = (x: Thing, d: Pt) => {
    const m = movedThing(x, d, false);
    if (!m) return note.set(t("home.planedit.need_room"));
    if (m.problem) return explain(m.problem);
    commit(m.plan, `thing:${x.key}`);
  };
  const deleteThing = (x: Thing) => {
    edit((plan) => removeThing(plan, x.ref));
    select(null);
    note.set("");
  };
  const patchThing = (ref: ThingRef, fields: Record<string, unknown>, key: string) =>
    edit((plan, f) => {
      const x = recordOf(plan, ref);
      if (!x) return false;
      Object.assign(x, fields);
      if (ref.type === "emitter") delete (x as { assumed?: boolean }).assumed;
      // a longer radiator or a bigger tank may need another spot on its wall
      const now = thingsOn(plan, f.id).find((y) => y.key === keyOf(ref));
      if (now?.width && ("length_m" in fields || "capacity_l" in fields)) moveThing(plan, f, ref, { at: now.at });
    }, key && `${keyOf(ref)}:${key}`);

  // ---------------------------------------------------------------- pointer
  let drag: Drag | null = null;
  /** Why the dragged heated floor can't be dropped here. */
  const thingProblem = signal<PolygonProblem | null>(null);
  /** The heated floor / solar array being drawn. */
  const sketch = signal<{ poly: Pt[]; problem: PolygonProblem | null } | null>(null);
  /** The menu of a corner or wall: what it is for, and where it opens (px in the canvas). */
  const menu = signal<{ x: Shape; corner: number | null; wall: number; at: Pt } | null>(null);
  const menuOpen = signal(false);
  const menuAt = signal<Pt>([0, 0]);
  let holding: ReturnType<typeof setTimeout> | undefined;
  /** Fingers (or the mouse) that are down, in screen pixels. */
  const down = new Map<number, Pt>();
  let lastTap = { id: "", at: 0 };
  const begin = (e: PointerEvent, d: Drag) => {
    e.stopPropagation();
    (e.currentTarget as Element).setPointerCapture?.(e.pointerId);
    if (e.isPrimary) down.clear();
    down.set(e.pointerId, [e.clientX, e.clientY]);
    clearTimeout(holding);
    if (down.size === 1) {
      drag = d;
      if (e.pointerType === "touch" && !placing()) holding = setTimeout(() => !d.moved && openMenu(e, TOUCH_PX), LONG_PRESS_MS);
    } else {
      // a second finger: whatever the first one was dragging goes back, the two zoom and pan
      live.set(null);
      liveThing.set(null);
      sketch.set(null);
      const [a, b] = [...down.values()];
      drag = down.size === 2 ? { kind: "pinch", view: shown(), from: [a, b], moved: true } : null;
    }
  };
  const grab = (e: PointerEvent, kind: "corner" | "edge", i: number) => {
    const x = shape();
    if (x) begin(e, { kind, room: x.id, i, start: toPlan(e), orig: x.polygon, moved: false });
  };
  /** Right click or long press: the menu for the corner or wall there. The selected shape comes first, then a heated
   * floor under the pointer, then the room. */
  const openMenu = (e: { clientX: number; clientY: number }, reachPx: number) => {
    if (placing() || menuOpen()) return;
    const p = toPlan(e);
    const tol = reachPx * mpp();
    const hit = (x: Shape) => outlineAt(x.polygon, p, tol, GRID);
    let x = shape();
    if (!x || (hit(x).d > tol && !(x.zone && contains(x.polygon, p)))) {
      const [zone] = things()
        .filter((y) => y.polygon && contains(y.polygon, p))
        .sort((a, b) => area(a.polygon!) - area(b.polygon!));
      const room = rooms().find((r) => contains(r.polygon, p));
      if (zone) selectThing(zone.key);
      else if (room) select(room.id);
      else return;
      x = shape();
      if (!x) return;
    }
    // the press belongs to the menu now
    drag = null;
    down.clear();
    live.set(null);
    liveThing.set(null);
    thingProblem.set(null);
    const h = hit(x);
    menu.set("corner" in h ? { x, corner: h.corner, wall: 0, at: p } : { x, corner: null, wall: h.wall, at: h.at });
    const box = svg()?.getBoundingClientRect();
    menuAt.set([e.clientX - (box?.left ?? 0), e.clientY - (box?.top ?? 0)]);
    menuOpen.set(true);
  };
  const onMenu = (k: string | number) => {
    const m = menu();
    if (!m) return;
    if (k === "add") addCorner(m.x, m.wall, m.at);
    else if (k === "remove" && m.corner !== null) removeCorner(m.x, m.corner);
  };
  const onMove = (e: PointerEvent) => {
    if (!down.has(e.pointerId)) return;
    down.set(e.pointerId, [e.clientX, e.clientY]);
    const d = drag;
    if (!d) return;
    if (d.kind === "pinch") {
      const box = svg()?.getBoundingClientRect();
      const [a, b] = [...down.values()];
      if (box) view.set(pinchView(d.view, [box.left, box.top, box.width, box.height], d.from, [a, b]));
      return;
    }
    const at = toPlan(e);
    if (d.kind === "pan") {
      // the view moves under the pointer: measure against the view the drag started with
      const m = d.mpp;
      const dx = (e.clientX - d.start[0]) * m;
      const dy = (e.clientY - d.start[1]) * m;
      if (Math.abs(dx) + Math.abs(dy) > 2 * m) d.moved = true;
      view.set([d.view[0] - dx, d.view[1] - dy, d.view[2], d.view[3]]);
      return;
    }
    const raw = sub(at, d.start);
    if (!d.moved && Math.hypot(raw[0], raw[1]) < 3 * mpp()) return;
    d.moved = true;
    if (d.kind === "draw") {
      const f = floor();
      const poly = f && sketchZone(f, d.what.kind, d.start, at);
      note.set(poly ? "" : t("home.planedit.need_room"));
      const room = poly && f && inRoom(d.what.kind) ? roomOf(f, poly) : null;
      sketch.set(poly && { poly, problem: zoneProblem(poly, room?.polygon ?? null) });
      return;
    }
    if (d.kind === "thing") {
      const m = movedThing(d.thing, raw, true);
      note.set(m ? "" : t("home.planedit.need_room"));
      thingProblem.set(m?.problem ?? null);
      // no spot under the pointer: it waits at the last one
      if (m) liveThing.set({ key: d.thing.key, plan: m.plan });
      return;
    }
    const o = others(d.room);
    const zone = shape()?.id === d.room ? shape()?.zone : null;
    if (d.kind === "corner") {
      const p = snapPoint(add(d.orig[d.i], raw), o, opts());
      const poly = d.orig.map((q, k) => (k === d.i ? p : q));
      live.set({ room: d.room, poly, problem: check(d.room, zone, poly) });
    } else if (d.kind === "edge") {
      const n = edgeNormal(d.orig, d.i);
      const by = snapEdgeOffset(d.orig, d.i, raw[0] * n[0] + raw[1] * n[1], o, opts());
      const poly = (zone ? pushEdge : moveEdge)(d.orig, d.i, by);
      live.set({ room: d.room, poly, problem: check(d.room, zone, poly), edge: { i: d.i, by } });
    } else {
      const delta = snapDelta(d.orig, raw, o, opts());
      const poly = d.orig.map((q) => tidy(add(q, delta)));
      live.set({ room: d.room, poly, problem: problem(poly, o), delta });
    }
  };
  const onUp = (e: PointerEvent) => {
    if (!down.delete(e.pointerId)) return;
    const d = drag;
    drag = null;
    const l = live();
    const lt = liveThing();
    const bad = thingProblem();
    const s = sketch();
    clearTimeout(holding);
    sketch.set(null);
    live.set(null);
    liveThing.set(null);
    thingProblem.set(null);
    // the system took the touch away (a gesture, a call): leave the room as it was
    if (!d || d.kind === "pinch" || e.type === "pointercancel") return;
    if (d.kind === "pan") {
      if (d.moved) return;
      if (placing()) putAt(toPlan(e));
      else select(null);
      return;
    }
    if (d.kind === "draw") {
      // too small or outside: still placing, the next try can be a better one
      if (!d.moved) putAt(d.start);
      else if (s?.problem) explain(s.problem);
      else if (s) putAt(d.start, s.poly);
      return;
    }
    if (d.kind === "thing") {
      if (bad) explain(bad);
      else if (d.moved && lt) commit(lt.plan);
      return;
    }
    if (d.moved) {
      if (l) reshape(l);
      return;
    }
    tap(d);
  };
  /** Double click / double tap on a room or a handle (browsers don't all send dblclick for touch). */
  const tap = (d: { kind: "room"; room: string } | { kind: "corner" | "edge"; room: string; i: number }) => {
    const id = d.kind === "room" ? `room:${d.room}` : `${d.kind}:${d.room}:${d.i}`;
    const now = Date.now();
    const twice = lastTap.id === id && now - lastTap.at < DOUBLE_TAP_MS;
    lastTap = twice ? { id: "", at: 0 } : { id, at: now };
    if (!twice) return;
    const r = selRoom();
    const x = shape();
    if (d.kind === "room") return r ? askName(r) : undefined;
    if (!x) return;
    if (d.kind === "corner") removeCorner(x, d.i);
    else addCorner(x, d.i);
  };

  // ---------------------------------------------------------------- room actions
  const selectNeighbours = computed(() => {
    const r = selRoom();
    if (!r) return [];
    const list = rooms();
    return neighbours(
      r.polygon,
      list.map((x) => x.polygon),
    )
      .map((i) => list[i])
      .filter((x) => x.id !== r.id);
  });
  /** Of the whole house: the hub finds a new room's area by its name. */
  const roomNames = (p: HousePlan) => p.floors.flatMap((f) => f.rooms.map((r) => r.name));
  const addRoom = () => {
    const id = newId("room");
    edit((p, f) => {
      const name = freeName(roomNames(p), f.rooms.length + 1, (n) => t("home.planedit.new_room", { n }));
      f.rooms.push({ id, name, area_id: null, polygon: freeSpot(f.rooms.map((r) => r.polygon), 3, 3), ceiling_m: null, kind: null });
    });
    select(id);
    view.set(fit());
  };
  const split = (room: Room) => {
    const parts = splitInHalf(room.polygon, GRID);
    if (!parts) return note.set(t("home.planedit.split_failed"));
    const id = newId("room");
    edit((p, f) => {
      const r = f.rooms.find((x) => x.id === room.id);
      if (!r) return false;
      r.polygon = parts[0];
      f.rooms.push({ id, name: freeName(roomNames(p), 2, (n) => `${room.name} ${n}`), area_id: null, polygon: parts[1], ceiling_m: room.ceiling_m, kind: room.kind });
      // emitters go with the half they are in
      const halves: Floor["emitters"] = [];
      for (const e of f.emitters) {
        if (e.room_id !== room.id) continue;
        // a heated floor wall to wall becomes one in each half
        if (e.polygon && inRoom(e.kind) && samePolygon(e.polygon, cover(room.polygon))) {
          e.polygon = cover(parts[0]);
          halves.push({ ...e, id: newId(e.kind), polygon: cover(parts[1]), room_id: id });
          continue;
        }
        const at = e.at ?? (e.polygon ? centroid(e.polygon) : null);
        if (at && contains(parts[1], at)) e.room_id = id;
      }
      f.emitters.push(...halves);
    });
    note.set(t("home.planedit.split_done"));
  };
  const merge = (room: Room, other: Room) => {
    const poly = mergePolygons(room.polygon, other.polygon);
    if (!poly) return note.set(t("home.planedit.merge_failed"));
    edit((_, f) => {
      const r = f.rooms.find((x) => x.id === room.id);
      if (!r) return false;
      r.polygon = poly;
      f.rooms = f.rooms.filter((x) => x.id !== other.id);
      for (const e of f.emitters) if (e.room_id === other.id) e.room_id = room.id;
    });
  };
  const removeRoom = async (room: Room) => {
    const f = floor();
    if (!f) return;
    const devices = draft().placements.filter((p) => p.floor_id === f.id && contains(room.polygon, [p.x, p.y])).length;
    const ok = await confirm({
      title: t("home.planedit.delete_room_title", { name: room.name }),
      body: devices ? t("home.planedit.delete_room_devices", { n: devices }) : t("home.planedit.delete_room_body"),
      confirmLabel: t("home.planedit.delete_room"),
    });
    if (!ok) return;
    edit((_, fl) => {
      fl.rooms = fl.rooms.filter((x) => x.id !== room.id);
      fl.emitters = fl.emitters.filter((e) => e.room_id !== room.id);
    });
    sel.set(null);
  };
  const rename = (room: Room, name: string) => {
    const v = name.trim();
    if (!v || v === room.name) return;
    edit((_, f) => {
      const r = f.rooms.find((x) => x.id === room.id);
      if (r) r.name = v;
    });
  };
  const renameOpen = signal(false);
  const renaming = signal<string | null>(null);
  const newName = signal("");
  const askName = (room: Room) => {
    renaming.set(room.id);
    newName.set(room.name);
    renameOpen.set(true);
  };
  const saveName = () => {
    const room = rooms().find((r) => r.id === renaming());
    if (!newName().trim()) return;
    renameOpen.set(false);
    if (room) rename(room, newName());
  };
  const setCeiling = (room: Room, v: number | null) =>
    edit((_, f) => {
      const r = f.rooms.find((x) => x.id === room.id);
      if (!r) return false;
      if (v !== null && (v < 1.8 || v > 8)) return note.set(t("home.planedit.ceiling_range")), false;
      r.ceiling_m = v;
    }, `ceiling:${room.id}`);

  // ---------------------------------------------------------------- floor actions
  const addFloor = () => {
    const id = newId("floor");
    const top = floors().at(-1);
    edit((p) => {
      p.floors.push({ id, name: freeName(p.floors.map((f) => f.name), p.floors.length + 1, (n) => t("home.planedit.new_floor", { n })), level: (top?.level ?? -1) + 1, height_m: top?.height_m ?? 2.8, rooms: [], doors: [], windows: [], stairs: [], emitters: [] });
    });
    floorKey.set(id);
  };
  const renameFloor = (name: string) => {
    const v = name.trim();
    if (!v || v === floor()?.name) return;
    edit((_, f) => {
      f.name = v;
    });
  };
  const setFloorHeight = (v: number | null) =>
    edit((_, f) => {
      if (v === null || v < 2 || v > 8) return note.set(t("home.planedit.height_range")), false;
      f.height_m = v;
    }, `height:${floorId()}`);
  const shiftFloor = (dir: -1 | 1) =>
    edit((p, f) => {
      const sorted = [...p.floors].sort((a, b) => a.level - b.level);
      const i = sorted.findIndex((x) => x.id === f.id);
      const other = sorted[i + dir];
      if (!other) return false;
      [f.level, other.level] = [other.level, f.level];
    });
  const removeFloor = async () => {
    const f = floor();
    if (!f || f.rooms.length || floors().length < 2) return;
    if (!(await confirm({ title: t("home.planedit.delete_floor_title", { name: f.name }), body: t("home.planedit.delete_floor_body"), confirmLabel: t("home.planedit.delete_floor") }))) return;
    edit((p) => {
      p.floors = p.floors.filter((x) => x.id !== f.id);
      p.placements = p.placements.filter((x) => x.floor_id !== f.id);
      if (p.heat_source?.floor_id === f.id) p.heat_source = null;
    });
    floorKey.set(floors().find((x) => x.id !== f.id)?.id ?? null);
  };

  // ---------------------------------------------------------------- keyboard (whole dialog)
  const onKey = (e: KeyboardEvent) => {
    const mod = e.metaKey || e.ctrlKey;
    const typing = (e.target as HTMLElement | null)?.closest?.("input, textarea");
    if (mod && e.key.toLowerCase() === "z" && !typing) {
      e.preventDefault();
      if (e.shiftKey) redo();
      else undo();
    } else if (mod && e.key.toLowerCase() === "y" && !typing) {
      e.preventDefault();
      redo();
    } else if (e.key === "Escape" && !typing) {
      if (placing()) {
        e.preventDefault();
        placing.set(null);
      } else if (sel() || pick()) {
        e.preventDefault();
        select(null);
      } else props.onClose();
    }
  };

  // ---------------------------------------------------------------- render
  const polyOf = (r: Room) => {
    const l = live();
    return l && l.room === r.id ? l.poly : r.polygon;
  };
  const grid = computed(() => {
    const [x, y, w, h] = shown();
    const m = mpp();
    // 1 m lines; 10 cm lines once they are far enough apart to see
    const lines: { d: string; minor: boolean }[] = [];
    const steps = m < 0.012 ? [0.1, 1] : [1];
    for (const s of steps) {
      const d: string[] = [];
      for (let gx = Math.ceil(x / s) * s; gx < x + w; gx += s) if (s === 1 || Math.abs(gx - Math.round(gx)) > 1e-6) d.push(`M${gx.toFixed(2)} ${y}V${y + h}`);
      for (let gy = Math.ceil(y / s) * s; gy < y + h; gy += s) if (s === 1 || Math.abs(gy - Math.round(gy)) > 1e-6) d.push(`M${x} ${gy.toFixed(2)}H${x + w}`);
      lines.push({ d: d.join(""), minor: s < 1 });
    }
    return lines;
  });
  /** Wall lengths: all of the selected room's, the others' where they fit. */
  const lengths = computed(() => {
    const m = mpp();
    const list = rooms().map((r) => ({ id: r.id, name: r.name, poly: polyOf(r), selected: r.id === sel() }));
    const taken = list.map((r) => nameLabel(r.name, r.poly, m).box);
    for (const x of things()) taken.push(badgeBox(x, m));
    // the selected room picks its spots first
    list.sort((a, b) => Number(b.selected) - Number(a.selected));
    return list.flatMap((r) => wallLabels(r.poly, taken, { mpp: m, all: r.selected, format: (l) => `${l.toFixed(2)} m` }).map((l) => ({ ...l, id: `${r.id}:l${l.i}`, selected: r.selected })));
  });
  const handles = computed(() => {
    const r = shape();
    if (!r || placing()) return { corners: [], edges: [] };
    const l = live();
    const poly = l && l.room === r.id ? l.poly : r.polygon;
    const wall = poly.map((p, i) => dist(p, poly[(i + 1) % poly.length]));
    const strip = Math.min(WALL_PX * mpp(), Math.min(...wall) / 3);
    const reach = (m: number) => Math.min(TOUCH_PX * mpp(), m / 3);
    return {
      corners: poly.map((p, i) => ({ id: `${r.id}:c${i}`, i, p, hit: reach(Math.min(wall[i], wall[(i + wall.length - 1) % wall.length])) })),
      edges: poly.map((p, i) => {
        const q = poly[(i + 1) % poly.length];
        return { id: `${r.id}:e${i}`, i, a: p, b: q, strip, length: wall[i], cursor: WALL_CURSOR[resizeCursor(poly, i)], p: [(p[0] + q[0]) / 2, (p[1] + q[1]) / 2] as Pt, vertical: Math.abs(p[0] - q[0]) < Math.abs(p[1] - q[1]), hit: reach(wall[i]) };
      }),
    };
  });
  const liveProblem = computed(() => live()?.problem ?? thingProblem() ?? sketch()?.problem ?? null);
  /** Things as drawn: a heated floor follows its handles, what stands in a dragged room comes along. */
  const drawn = computed(() => {
    const l = live();
    if (!l) return things();
    const d = l.delta;
    return things().map((x) => {
      if (l.room === x.key) return { ...x, polygon: l.poly };
      if (!d || x.room?.id !== l.room) return x;
      return { ...x, at: add(x.at, d), polygon: x.polygon && shiftBy(x.polygon, d), room: { ...x.room, polygon: l.poly } };
    });
  });
  const status = computed(() =>
    liveProblem() ? t(`home.planedit.problem.${liveProblem()!}`) : note() || (placing() ? (drawable(placing()) ? t("home.planedit.draw_where", { name: newThingName(placing()!) }) : t("home.house.tap_where", { name: newThingName(placing()!) })) : saving() === "saving" ? t("home.planedit.saving") : saving() === "saved" ? t("home.planedit.saved") : t("home.planedit.hint")),
  );

  return (
    <div class="flex h-full min-h-0 flex-col" onKeyDown={onKey}>
      <div class="flex flex-wrap items-center gap-2 border-b border-separator pb-3 pe-10 [@media(max-height:520px)]:pb-2">
        <Modal.Heading class="me-auto [@media(max-height:520px)]:sr-only">{t("home.planedit.title")}</Modal.Heading>
        {() => {
          const fl = floors();
          return untrack(() => (
            <Segment aria-label={t("home.house.floor")} size="sm" selectedKey={floorKey}>
              {fl.map((f) => (
                <Segment.Item id={f.id}>{f.name}</Segment.Item>
              ))}
            </Segment>
          ));
        }}
        <PlaceMenu placed={() => new Set(draft().placements.map((p) => p.entity_id))} onPlace={startPlacing} />
        <Tip label={t("home.planedit.add_floor")}>
          <Button size="sm" variant="secondary" isIconOnly aria-label={t("home.planedit.add_floor")} onPress={addFloor}>
            <Icon icon={Layers} size={16} />
          </Button>
        </Tip>
        <span class="mx-1 h-6 w-px bg-separator" aria-hidden="true" />
        <Tip label={t("home.planedit.undo")}>
          <Button size="sm" variant="tertiary" isIconOnly aria-label={t("home.planedit.undo")} isDisabled={past().length === 0} onPress={undo}>
            <Icon icon={Undo2} size={16} />
          </Button>
        </Tip>
        <Tip label={t("home.planedit.redo")}>
          <Button size="sm" variant="tertiary" isIconOnly aria-label={t("home.planedit.redo")} isDisabled={future().length === 0} onPress={redo}>
            <Icon icon={Redo2} size={16} />
          </Button>
        </Tip>
        <Button size="sm" onPress={props.onClose}>
          {saving() === "saving" ? <Spinner size="sm" /> : <Icon icon={Check} size={16} />}
          {t("common.action.done")}
        </Button>
      </div>

      <div class="flex min-h-0 flex-1 flex-col gap-3 pt-3 md:flex-row landscape:flex-row [@media(max-height:520px)]:pt-2">
        <div class="relative min-h-[16rem] min-w-0 flex-1 landscape:min-h-0 overflow-hidden rounded-2xl border border-separator bg-surface-secondary/40">
          <svg
            ref={svg}
            class={["block h-full w-full touch-none select-none", placing() && "cursor-crosshair [&_*]:cursor-crosshair!"]}
            viewBox={shown().join(" ")}
            preserveAspectRatio="xMidYMid meet"
            role="application"
            aria-label={t("home.planedit.canvas", { floor: floor()?.name ?? "" })}
            aria-describedby="plan-editor-status"
            onPointerDownCapture={(e: PointerEvent) => {
              // a right click (Ctrl + click on a Mac) opens the menu, it doesn't drag or select
              if (e.button === 2 || (e.button === 0 && e.ctrlKey)) e.stopPropagation();
            }}
            onContextMenu={(e: MouseEvent) => {
              e.preventDefault();
              openMenu(e, SNAP_PX);
            }}
            onPointerDown={(e: PointerEvent) => {
              const what = placing();
              if (drawable(what)) begin(e, { kind: "draw", what, start: toPlan(e), moved: false });
              else begin(e, { kind: "pan", start: [e.clientX, e.clientY], view: view(), mpp: mpp(), moved: false });
            }}
            onPointerMove={onMove}
            onPointerUp={onUp}
            onPointerCancel={onUp}
          >
            <For each={grid()} by={(g) => `${g.minor}`}>
              {(g) => <path d={g().d} class={g().minor ? "stroke-separator/40" : "stroke-separator"} stroke-width={mpp()} fill="none" />}
            </For>
            <For each={below()} by={(r) => r.id}>
              {(r) => <polygon points={r().polygon.map((p) => p.join(",")).join(" ")} class="fill-muted/10" />}
            </For>
            <For each={rooms()} by={(r) => r.id}>
              {(r) => (
                <RoomShape
                  room={r()}
                  poly={polyOf(r())}
                  selected={sel() === r().id}
                  invalid={live()?.room === r().id && !!live()?.problem}
                  mpp={mpp()}
                  onDown={(e) => {
                    // the tap is the spot (the canvas handles it)
                    if (placing()) return;
                    select(r().id);
                    begin(e, { kind: "room", room: r().id, start: toPlan(e), orig: r().polygon, moved: false });
                  }}
                  onKey={(e) => {
                    const d = arrow(e);
                    if (d) {
                      e.preventDefault();
                      select(r().id);
                      moveRoomBy(r(), d);
                    } else if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      if (placing()) putAt(centroid(r().polygon));
                      else if (e.key === "Enter" && sel() === r().id) askName(r());
                      else select(r().id);
                    } else if (e.key === "Delete" || e.key === "Backspace") {
                      e.preventDefault();
                      void removeRoom(r());
                    }
                  }}
                />
              )}
            </For>
            <For each={drawn()} by={(x) => x.key}>
              {(x) => <ThingBody thing={x()} selected={pick() === x().key} invalid={!!liveProblem() && pick() === x().key} mpp={mpp()} />}
            </For>
            {/* the walls of the floor below stay visible through this floor's rooms */}
            <For each={below()} by={(r) => r.id}>
              {(r) => (
                <polygon
                  points={r().polygon.map((p) => p.join(",")).join(" ")}
                  class="pointer-events-none fill-none stroke-muted/80"
                  stroke-width={1.5 * mpp()}
                  stroke-dasharray={`${6 * mpp()} ${4 * mpp()}`}
                />
              )}
            </For>
            <For each={rooms()} by={(r) => r.id}>
              {(r) => <RoomName name={r().name} poly={polyOf(r())} mpp={mpp()} />}
            </For>
            <For each={lengths()} by={(l) => l.id}>
              {(l) => (
                <text
                  transform={`translate(${l().at[0]} ${l().at[1]}) rotate(${l().angle})`}
                  text-anchor="middle"
                  dominant-baseline="central"
                  stroke-width={3 * mpp()}
                  class={[HALO, "tabular-nums", l().selected ? "fill-accent font-medium" : "fill-muted"]}
                  font-size={10 * mpp()}
                  aria-hidden="true"
                >
                  {l().text}
                </text>
              )}
            </For>
            <For each={drawn()} by={(x) => x.key}>
              {(x) => (
                <ThingBadge
                  thing={x()}
                  selected={pick() === x().key}
                  mpp={mpp()}
                  onDown={(e) => {
                    if (placing()) return;
                    selectThing(x().key);
                    begin(e, { kind: "thing", thing: x(), start: toPlan(e), moved: false });
                  }}
                  onKey={(e) => {
                    const d = arrow(e);
                    if (d) {
                      e.preventDefault();
                      selectThing(x().key);
                      moveThingBy(x(), d);
                    } else if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      if (!placing()) selectThing(x().key);
                    } else if (e.key === "Delete" || e.key === "Backspace") {
                      e.preventDefault();
                      deleteThing(x());
                    }
                  }}
                />
              )}
            </For>
            <For each={handles().edges} by={(h) => h.id}>
              {(h) => (
                <line
                  x1={h().a[0]}
                  y1={h().a[1]}
                  x2={h().b[0]}
                  y2={h().b[1]}
                  class={["stroke-transparent", h().cursor]}
                  stroke-width={h().strip}
                  aria-hidden="true"
                  onPointerDown={(e: PointerEvent) => grab(e, "edge", h().i)}
                />
              )}
            </For>
            <For each={handles().edges} by={(h) => h.id}>
              {(h) => <circle cx={h().p[0]} cy={h().p[1]} r={h().hit} class="hidden fill-transparent pointer-coarse:block" aria-hidden="true" onPointerDown={(e: PointerEvent) => grab(e, "edge", h().i)} />}
            </For>
            <For each={handles().edges} by={(h) => h.id}>
              {(h) => (
                <rect
                  x={h().p[0] - (h().vertical ? 2.5 : 6) * mpp()}
                  y={h().p[1] - (h().vertical ? 6 : 2.5) * mpp()}
                  width={(h().vertical ? 5 : 12) * mpp()}
                  height={(h().vertical ? 12 : 5) * mpp()}
                  rx={2.5 * mpp()}
                  class={["fill-surface stroke-accent outline-none focus-visible:fill-accent", h().cursor]}
                  stroke-width={1.5 * mpp()}
                  tabIndex={0}
                  role="button"
                  aria-label={`${t("home.planedit.wall_handle", { n: h().i + 1, room: shape()?.name ?? "" })} ${fmtLength(h().length)}`}
                  onPointerDown={(e: PointerEvent) => grab(e, "edge", h().i)}
                  onKeyDown={(e: KeyboardEvent) => {
                    const r = shape();
                    if (!r) return;
                    const d = arrow(e);
                    if (d) {
                      e.preventDefault();
                      const n = edgeNormal(r.polygon, h().i);
                      const by = d[0] * n[0] + d[1] * n[1];
                      if (Math.abs(by) > 1e-6) moveEdgeBy(r, h().i, by);
                    } else if (e.key === "Enter") {
                      e.preventDefault();
                      addCorner(r, h().i);
                    }
                  }}
                />
              )}
            </For>
            <For each={handles().corners} by={(h) => h.id}>
              {(h) => <circle cx={h().p[0]} cy={h().p[1]} r={h().hit} class="hidden fill-transparent pointer-coarse:block" aria-hidden="true" onPointerDown={(e: PointerEvent) => grab(e, "corner", h().i)} />}
            </For>
            <For each={handles().corners} by={(h) => h.id}>
              {(h) => (
                <circle
                  cx={h().p[0]}
                  cy={h().p[1]}
                  r={HANDLE_PX * mpp()}
                  class="cursor-grab fill-accent stroke-surface outline-none focus-visible:stroke-foreground"
                  stroke-width={2 * mpp()}
                  tabIndex={0}
                  role="button"
                  aria-label={t("home.planedit.corner_handle", { n: h().i + 1, room: shape()?.name ?? "" })}
                  onPointerDown={(e: PointerEvent) => grab(e, "corner", h().i)}
                  onKeyDown={(e: KeyboardEvent) => {
                    const r = shape();
                    if (!r) return;
                    const d = arrow(e);
                    if (d) {
                      e.preventDefault();
                      moveCornerBy(r, h().i, d);
                    } else if (e.key === "Delete" || e.key === "Backspace") {
                      e.preventDefault();
                      removeCorner(r, h().i);
                    }
                  }}
                />
              )}
            </For>
            <Show when={!!sketch()}>
              <ZoneSketch poly={sketch()?.poly ?? []} invalid={!!sketch()?.problem} mpp={mpp()} />
            </Show>
          </svg>
          <Dropdown isOpen={menuOpen}>
            <Button class="pointer-events-none absolute size-0 min-w-0 overflow-hidden p-0 opacity-0" excludeFromTabOrder aria-label={t("home.planedit.point_menu")} style={{ left: `${menuAt()[0]}px`, top: `${menuAt()[1]}px` }} />
            <Dropdown.Popover placement="bottom start">
              <Dropdown.Menu aria-label={t("home.planedit.point_menu")} onAction={onMenu} disabledKeys={(menu()?.x.polygon.length ?? 0) <= 3 ? ["remove"] : []}>
                {menu()?.corner == null ? (
                  <Dropdown.Item id="add" textValue={t("home.planedit.add_point")}>
                    <Icon icon={Plus} size={16} />
                    <Label>{t("home.planedit.add_point")}</Label>
                  </Dropdown.Item>
                ) : (
                  <Dropdown.Item id="remove" textValue={t("home.planedit.remove_point")}>
                    <Icon icon={Minus} size={16} />
                    <Label>{t("home.planedit.remove_point")}</Label>
                  </Dropdown.Item>
                )}
              </Dropdown.Menu>
            </Dropdown.Popover>
          </Dropdown>
          <div class="absolute end-2 top-2 flex flex-col gap-1">
            <Tip label={t("home.planedit.zoom_in")}>
              <Button size="sm" variant="secondary" isIconOnly aria-label={t("home.planedit.zoom_in")} onPress={() => zoomCenter(1 / 1.3)}>
                <Icon icon={Plus} size={16} />
              </Button>
            </Tip>
            <Tip label={t("home.planedit.zoom_out")}>
              <Button size="sm" variant="secondary" isIconOnly aria-label={t("home.planedit.zoom_out")} onPress={() => zoomCenter(1.3)}>
                <Icon icon={Minus} size={16} />
              </Button>
            </Tip>
            <Tip label={t("home.planedit.fit")}>
              <Button size="sm" variant="secondary" isIconOnly aria-label={t("home.planedit.fit")} onPress={() => view.set(fit())}>
                <Icon icon={Maximize} size={16} />
              </Button>
            </Tip>
          </div>
          <p
            id="plan-editor-status"
            class={["absolute inset-x-2 bottom-2 mx-auto w-fit max-w-[calc(100%-1rem)] rounded-full border border-separator bg-surface/90 px-3 py-1 text-center text-xs shadow-sm backdrop-blur", liveProblem() || note() ? "text-danger" : "text-muted"]}
            role="status"
          >
            {status()}
          </p>
        </div>

        <aside class="flex w-full shrink-0 flex-col gap-3 overflow-y-auto md:w-72 landscape:w-64">
          {() => {
            const id = sel();
            const key = pickedKey();
            return untrack(() =>
              key ? (
                <ThingPanel
                  thing={picked}
                  record={() => (picked() ? recordOf(draft(), picked()!.ref) : null)}
                  patch={(fields, k) => picked() && patchThing(picked()!.ref, fields, k)}
                  onDelete={() => picked() && deleteThing(picked()!)}
                />
              ) : id ? (
                <RoomPanel
                  room={() => rooms().find((r) => r.id === id) ?? null}
                  neighbours={selectNeighbours}
                  onRename={rename}
                  onCeiling={setCeiling}
                  onSplit={split}
                  onMerge={merge}
                  onDelete={(r) => void removeRoom(r)}
                />
              ) : (
                <FloorPanel
                  floor={floor}
                  count={() => floors().length}
                  isLowest={() => floors()[0]?.id === floorId()}
                  isHighest={() => floors().at(-1)?.id === floorId()}
                  onRename={renameFloor}
                  onHeight={setFloorHeight}
                  onShift={shiftFloor}
                  onDelete={() => void removeFloor()}
                  onAddRoom={addRoom}
                />
              ),
            );
          }}
          <Show when={!!house()?.derived}>
            <div class="hidden overflow-hidden rounded-2xl border border-separator md:block">
              <p class="px-3 pt-2 text-xs font-medium text-muted">{t("home.planedit.preview")}</p>
              <HouseScene data={house()!} floorId={floorId()} mode="iso" live={new Map()} compass="none" class="h-48 w-full" />
            </div>
          </Show>
        </aside>
      </div>
      <FormDialog open={renameOpen} title={t("home.planedit.rename_room")} size="sm" placement="center" onSave={saveName}>
        <form
          onSubmit={(e: Event) => {
            e.preventDefault();
            saveName();
          }}
          // typing replaces the old name
          onFocusIn={(e: FocusEvent) => (e.target as Partial<HTMLInputElement>).select?.()}
        >
          <TextField variant={FIELD} label={t("home.planedit.room_name")} value={newName} autoComplete="off" autoFocus isRequired />
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>
    </div>
  );
}

function RoomShape(props: { room: Room; poly: Pt[]; selected: boolean; invalid: boolean; mpp: number; onDown: (e: PointerEvent) => void; onKey: (e: KeyboardEvent) => void }) {
  return (
    <polygon
      points={props.poly.map((p) => p.join(",")).join(" ")}
      class={[
        "cursor-move outline-none transition-[fill] duration-100",
        props.invalid ? "fill-danger/20 stroke-danger" : props.selected ? "fill-accent/15 stroke-accent" : "fill-surface stroke-foreground/70 hover:fill-accent/5 focus-visible:fill-accent/10",
      ]}
      stroke-width={(props.selected ? 2.5 : 1.5) * props.mpp}
      stroke-linejoin="round"
      tabIndex={0}
      role="button"
      aria-label={t("home.planedit.room_label", { name: props.room.name, area: fmtArea(area(props.poly)) })}
      aria-pressed={props.selected}
      onPointerDown={props.onDown}
      onKeyDown={props.onKey}
    />
  );
}

/** Heated floors, mats and solar panels are drawn by dragging. */
const drawable = (n: NewThing | null): n is NewThing & { kind: ThingKind } => !!n && "kind" in n && isZone(n.kind);

/** The area being drawn, with its size. */
function ZoneSketch(props: { poly: Pt[]; invalid: boolean; mpp: number }) {
  const box = computed(() => bbox(props.poly));
  return (
    <g class="pointer-events-none" aria-hidden="true">
      <polygon points={props.poly.map((p) => p.join(",")).join(" ")} class={props.invalid ? "fill-danger/20 stroke-danger" : "fill-orange-500/25 stroke-orange-500"} stroke-width={2 * props.mpp} />
      <text
        x={(box()[0] + box()[2]) / 2}
        // clear of the room's name in the middle
        y={box()[1] + 14 * props.mpp}
        text-anchor="middle"
        dominant-baseline="central"
        stroke-width={3 * props.mpp}
        class={[HALO, "fill-foreground font-medium tabular-nums"]}
        font-size={12 * props.mpp}
      >
        {`\u2066${(box()[2] - box()[0]).toFixed(1)} × ${(box()[3] - box()[1]).toFixed(1)} m\u2069`}
      </text>
    </g>
  );
}

/** A room's name and area, above the walls of the floor below. */
function RoomName(props: { name: string; poly: Pt[]; mpp: number }) {
  const label = computed(() => nameLabel(props.name, props.poly, props.mpp));
  return (
    <g class={HALO} aria-hidden="true">
      <text x={label().x} y={label().y} text-anchor="middle" class="fill-foreground font-medium" stroke-width={3 * props.mpp} font-size={label().size * props.mpp}>
        {props.name}
      </text>
      <Show when={label().showArea}>
        <text x={label().x} y={label().y + 15 * props.mpp} text-anchor="middle" class="fill-muted tabular-nums" stroke-width={3 * props.mpp} font-size={10.5 * props.mpp}>
          {fmtArea(area(props.poly))}
        </text>
      </Show>
    </g>
  );
}

function RoomPanel(props: {
  room: () => Room | null;
  neighbours: () => Room[];
  onRename: (r: Room, name: string) => void;
  onCeiling: (r: Room, v: number | null) => void;
  onSplit: (r: Room) => void;
  onMerge: (r: Room, other: Room) => void;
  onDelete: (r: Room) => void;
}) {
  const name = signal(untrack(props.room)?.name ?? "");
  // undo / redo change the name too; other changes to the room must not touch what is being typed
  const current = computed(() => props.room()?.name ?? "");
  clientEffect(() => {
    name.set(current());
  });
  const commitName = () => {
    const r = props.room();
    if (r) props.onRename(r, name());
  };
  return (
    <Show when={!!props.room()}>
      <section class="flex flex-col gap-3 rounded-2xl border border-separator p-3" aria-label={t("home.planedit.room_panel")}>
        <form
          class="flex flex-col gap-1"
          onSubmit={(e: Event) => {
            e.preventDefault();
            commitName();
          }}
          onFocusOut={commitName}
        >
          <span class="text-xs font-medium text-muted">{t("home.planedit.room_name")}</span>
          <TextField variant={FIELD} aria-label={t("home.planedit.room_name")} value={name} autoComplete="off" />
        </form>
        <p class="text-sm text-muted tabular-nums">{t("home.planedit.room_area", { area: fmtArea(area(props.room()!.polygon)) })}</p>
        <label class="flex flex-col gap-1">
          <span class="text-xs font-medium text-muted">{t("home.planedit.ceiling")}</span>
          <NumInput
            aria-label={t("home.planedit.ceiling")}
            value={() => props.room()?.ceiling_m ?? undefined}
            placeholder={t("home.planedit.ceiling_default")}
            min={1.8}
            max={8}
            step={0.05}
            onChange={(v) => {
              const r = props.room();
              if (r) props.onCeiling(r, v);
            }}
          />
        </label>
        <div class="flex flex-wrap gap-2">
          <Button size="sm" variant="secondary" onPress={() => props.room() && props.onSplit(props.room()!)}>
            <Icon icon={Scissors} size={16} />
            {t("home.planedit.split")}
          </Button>
          <Dropdown>
            <Button size="sm" variant="secondary" isDisabled={props.neighbours().length === 0}>
              <Icon icon={Combine} size={16} />
              {t("home.planedit.merge")}
            </Button>
            <Dropdown.Popover placement="bottom start">
              <Dropdown.Menu
                aria-label={t("home.planedit.merge_with")}
                onAction={(k: string | number) => {
                  const r = props.room();
                  const o = props.neighbours().find((x) => x.id === k);
                  if (r && o) props.onMerge(r, o);
                }}
              >
                {props.neighbours().map((n) => (
                  <Dropdown.Item id={n.id} textValue={n.name}>
                    <Label>{t("home.planedit.merge_into", { name: n.name })}</Label>
                  </Dropdown.Item>
                ))}
              </Dropdown.Menu>
            </Dropdown.Popover>
          </Dropdown>
          <Button size="sm" variant="danger-soft" onPress={() => props.room() && props.onDelete(props.room()!)}>
            <Icon icon={Trash2} size={16} />
            {t("home.planedit.delete_room")}
          </Button>
        </div>
        <p class="text-xs text-muted">{t("home.planedit.room_tips")}</p>
      </section>
    </Show>
  );
}

function FloorPanel(props: {
  floor: () => Floor | null;
  count: () => number;
  isLowest: () => boolean;
  isHighest: () => boolean;
  onRename: (name: string) => void;
  onHeight: (v: number | null) => void;
  onShift: (dir: -1 | 1) => void;
  onDelete: () => void;
  onAddRoom: () => void;
}) {
  const name = signal(untrack(props.floor)?.name ?? "");
  const current = computed(() => props.floor()?.name ?? "");
  clientEffect(() => {
    name.set(current());
  });
  const empty = computed(() => (props.floor()?.rooms.length ?? 0) === 0);
  return (
    <section class="flex flex-col gap-3 rounded-2xl border border-separator p-3" aria-label={t("home.planedit.floor_panel")}>
      <Button size="sm" onPress={props.onAddRoom}>
        <Icon icon={SquarePlus} size={16} />
        {t("home.planedit.add_room")}
      </Button>
      <form
        class="flex flex-col gap-1"
        onSubmit={(e: Event) => {
          e.preventDefault();
          props.onRename(name());
        }}
        onFocusOut={() => props.onRename(name())}
      >
        <span class="text-xs font-medium text-muted">{t("home.planedit.floor_name")}</span>
        <TextField variant={FIELD} aria-label={t("home.planedit.floor_name")} value={name} autoComplete="off" />
      </form>
      <label class="flex flex-col gap-1">
        <span class="text-xs font-medium text-muted">{t("home.planedit.floor_height")}</span>
        <NumInput aria-label={t("home.planedit.floor_height")} value={() => props.floor()?.height_m} min={2} max={8} step={0.05} onChange={props.onHeight} />
      </label>
      <div class="flex flex-wrap gap-2">
        <Button size="sm" variant="secondary" isDisabled={props.isHighest()} onPress={() => props.onShift(1)}>
          <Icon icon={ArrowUp} size={16} />
          {t("home.planedit.floor_up")}
        </Button>
        <Button size="sm" variant="secondary" isDisabled={props.isLowest()} onPress={() => props.onShift(-1)}>
          <Icon icon={ArrowDown} size={16} />
          {t("home.planedit.floor_down")}
        </Button>
        <Button size="sm" variant="danger-soft" isDisabled={!empty() || props.count() < 2} onPress={props.onDelete}>
          <Icon icon={Trash2} size={16} />
          {t("home.planedit.delete_floor")}
        </Button>
      </div>
      <p class="text-xs text-muted">{empty() ? t("home.planedit.floor_tips") : t("home.planedit.floor_delete_hint")}</p>
    </section>
  );
}
