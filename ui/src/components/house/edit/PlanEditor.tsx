// i18n: strict
// Hand editor for the house plan (#64): a top-down drawing of one floor. Drag a room to move it, its corners and
// walls to reshape it (snapping to the grid and to neighbouring walls); rename, split, merge, delete rooms, set
// ceiling heights; add, rename, reorder and delete floors. Every change is saved at once through house.set_plan
// (the hub validates it, house/derive.rs) with Undo / Redo; the house behind the dialog follows live.
// Keyboard: Tab to a room or a handle, arrows move it (Shift = 50 cm), Delete removes, Enter on a wall adds a
// corner, Ctrl/Cmd+Z / Shift+Ctrl/Cmd+Z undo / redo, Escape deselects.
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
import { FIELD } from "../../common.tsx";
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
  freeSpot,
  insertCorner,
  mergePolygons,
  moveEdge,
  neighbours,
  problem,
  segDist,
  snapDelta,
  snapEdgeOffset,
  snapPoint,
  splitInHalf,
  sub,
  tidy,
  type PolygonProblem,
  type Pt,
} from "./geometry.ts";

const GRID = 0.1;
/** Snap distance and handle sizes, in screen pixels. */
const SNAP_PX = 10;
const HANDLE_PX = 7;
/** Undo entries kept. */
const HISTORY = 50;
/** Keyboard moves of the same thing within this time are one undo step (ms). */
const COALESCE_MS = 1500;

const clone = (p: HousePlan): HousePlan => structuredClone(p);
const newId = (prefix: string) => `${prefix}_${Math.random().toString(36).slice(2, 8)}`;
const fmtArea = (m2: number) => `${m2.toFixed(1)} m²`;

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
  | { kind: "pan"; start: Pt; view: View; mpp: number; moved: boolean };
type View = [number, number, number, number];
interface Live {
  room: string;
  poly: Pt[];
  problem: PolygonProblem | null;
  /** How the room changed: wall i moved by `by`, or the whole room by `delta` (things on its walls come along). */
  edge?: { i: number; by: number };
  delta?: Pt;
}

function Editor(props: { onClose: () => void }) {
  const draft = signal<HousePlan>(clone(untrack(house)!.plan!));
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
    sel.set(null);
  });

  // ---------------------------------------------------------------- saving + history
  let timer: ReturnType<typeof setTimeout> | undefined;
  let inflight: Promise<void> = Promise.resolve();
  const save = () => {
    clearTimeout(timer);
    saving.set("saving");
    timer = setTimeout(() => {
      const plan = draft();
      inflight = inflight.then(async () => {
        try {
          await api.callService("house", "set_plan", { plan, create_areas: true });
          saved = plan;
          if (draft() === plan) saving.set("saved");
          await loadHouse();
        } catch (e) {
          saving.set("error");
          toast.danger(t("home.planedit.save_failed"), { description: errorMessage(e), timeout: 9000 });
          // back to what the hub has
          draft.set(saved);
          past.update((p) => p.slice(0, -1));
        }
      });
    }, 450);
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
  const opts = () => ({ grid: GRID, tol: SNAP_PX * mpp() });
  const explain = (p: PolygonProblem) => note.set(t(`home.planedit.problem.${p}`));

  /** Save a new outline for a room; doors and windows on a moved wall, and what stands in a moved room, come along. */
  const reshape = (l: Live, key = "") => {
    if (l.problem) return explain(l.problem);
    edit((p, f) => {
      const r = f.rooms.find((x) => x.id === l.room);
      if (!r) return false;
      const old = r.polygon;
      r.polygon = l.poly.map(tidy);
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
        for (const q of f.equipment ?? []) if (contains(old, q.at)) q.at = shift(q.at, d);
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
      }
    }, key);
  };

  const step = (e: KeyboardEvent) => (e.shiftKey ? 0.5 : GRID);
  const arrow = (e: KeyboardEvent): Pt | null => {
    const s = step(e);
    return e.key === "ArrowLeft" ? [-s, 0] : e.key === "ArrowRight" ? [s, 0] : e.key === "ArrowUp" ? [0, -s] : e.key === "ArrowDown" ? [0, s] : null;
  };

  const moveCornerBy = (room: Room, i: number, d: Pt) => {
    const poly = room.polygon.map((q, k) => (k === i ? tidy(add(q, d)) : q));
    reshape({ room: room.id, poly, problem: problem(poly, others(room.id)) }, `corner:${room.id}:${i}`);
  };
  const moveRoomBy = (room: Room, d: Pt) => {
    const poly = room.polygon.map((q) => tidy(add(q, d)));
    reshape({ room: room.id, poly, problem: problem(poly, others(room.id)), delta: d }, `room:${room.id}`);
  };
  const moveEdgeBy = (room: Room, i: number, by: number) => {
    const poly = moveEdge(room.polygon, i, by);
    reshape({ room: room.id, poly, problem: problem(poly, others(room.id)), edge: { i, by } }, `edge:${room.id}:${i}`);
  };
  const removeCorner = (room: Room, i: number) => {
    if (room.polygon.length <= 3) return note.set(t("home.planedit.problem.corners"));
    const poly = room.polygon.filter((_, k) => k !== i);
    reshape({ room: room.id, poly, problem: problem(poly, others(room.id)) });
  };
  const addCorner = (room: Room, i: number) => reshape({ room: room.id, poly: insertCorner(room.polygon, i), problem: null });

  // ---------------------------------------------------------------- pointer
  let drag: Drag | null = null;
  const begin = (e: PointerEvent, d: Drag) => {
    e.stopPropagation();
    (e.currentTarget as Element).setPointerCapture?.(e.pointerId);
    drag = d;
  };
  const onMove = (e: PointerEvent) => {
    const d = drag;
    if (!d) return;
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
    const o = others(d.room);
    if (d.kind === "corner") {
      const p = snapPoint(add(d.orig[d.i], raw), o, opts());
      const poly = d.orig.map((q, k) => (k === d.i ? p : q));
      live.set({ room: d.room, poly, problem: problem(poly, o) });
    } else if (d.kind === "edge") {
      const n = edgeNormal(d.orig, d.i);
      const by = snapEdgeOffset(d.orig, d.i, raw[0] * n[0] + raw[1] * n[1], o, opts());
      const poly = moveEdge(d.orig, d.i, by);
      live.set({ room: d.room, poly, problem: problem(poly, o), edge: { i: d.i, by } });
    } else {
      const delta = snapDelta(d.orig, raw, o, opts());
      const poly = d.orig.map((q) => tidy(add(q, delta)));
      live.set({ room: d.room, poly, problem: problem(poly, o), delta });
    }
  };
  const onUp = () => {
    const d = drag;
    drag = null;
    const l = live();
    live.set(null);
    if (!d) return;
    if (d.kind === "pan") {
      if (!d.moved) sel.set(null);
      return;
    }
    if (d.moved && l) reshape(l);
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
  const addRoom = () => {
    const id = newId("room");
    edit((_, f) => {
      const n = f.rooms.length + 1;
      f.rooms.push({ id, name: t("home.planedit.new_room", { n }), area_id: null, polygon: freeSpot(f.rooms.map((r) => r.polygon), 3, 3), ceiling_m: null, kind: null });
    });
    sel.set(id);
    view.set(fit());
  };
  const split = (room: Room) => {
    const parts = splitInHalf(room.polygon, GRID);
    if (!parts) return note.set(t("home.planedit.split_failed"));
    const id = newId("room");
    edit((_, f) => {
      const r = f.rooms.find((x) => x.id === room.id);
      if (!r) return false;
      r.polygon = parts[0];
      f.rooms.push({ id, name: `${room.name} 2`, area_id: null, polygon: parts[1], ceiling_m: room.ceiling_m, kind: room.kind });
      // emitters go with the half they are in
      for (const e of f.emitters) {
        if (e.room_id !== room.id) continue;
        const at = e.at ?? (e.polygon ? centroid(e.polygon) : null);
        if (at && contains(parts[1], at)) e.room_id = id;
      }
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
    // the room's area follows while it still has the room's old name
    const a = room.area_id ? areas().find((x) => x.id === room.area_id) : undefined;
    if (a && a.name === room.name) void api.updateArea(a.id, { name: v }).catch(() => {});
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
      p.floors.push({ id, name: t("home.planedit.new_floor", { n: p.floors.length + 1 }), level: (top?.level ?? -1) + 1, height_m: top?.height_m ?? 2.8, rooms: [], doors: [], windows: [], stairs: [], emitters: [] });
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
      if (sel()) {
        e.preventDefault();
        sel.set(null);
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
  const handles = computed(() => {
    const r = selRoom();
    if (!r) return { corners: [], edges: [] };
    const poly = polyOf(r);
    return {
      corners: poly.map((p, i) => ({ id: `${r.id}:c${i}`, i, p })),
      edges: poly.map((p, i) => {
        const q = poly[(i + 1) % poly.length];
        return { id: `${r.id}:e${i}`, i, p: [(p[0] + q[0]) / 2, (p[1] + q[1]) / 2] as Pt, vertical: Math.abs(p[0] - q[0]) < Math.abs(p[1] - q[1]) };
      }),
    };
  });
  const liveProblem = computed(() => live()?.problem ?? null);
  const status = computed(() =>
    liveProblem() ? t(`home.planedit.problem.${liveProblem()!}`) : note() || (saving() === "saving" ? t("home.planedit.saving") : saving() === "saved" ? t("home.planedit.saved") : t("home.planedit.hint")),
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
            class="block h-full w-full touch-none select-none"
            viewBox={shown().join(" ")}
            preserveAspectRatio="xMidYMid meet"
            role="application"
            aria-label={t("home.planedit.canvas", { floor: floor()?.name ?? "" })}
            aria-describedby="plan-editor-status"
            onPointerDown={(e: PointerEvent) => begin(e, { kind: "pan", start: [e.clientX, e.clientY], view: view(), mpp: mpp(), moved: false })}
            onPointerMove={onMove}
            onPointerUp={onUp}
            onPointerCancel={onUp}
          >
            <For each={grid()} by={(g) => `${g.minor}`}>
              {(g) => <path d={g().d} class={g().minor ? "stroke-separator/40" : "stroke-separator"} stroke-width={mpp()} fill="none" />}
            </For>
            <For each={below()} by={(r) => r.id}>
              {(r) => <polygon points={r().polygon.map((p) => p.join(",")).join(" ")} class="fill-none stroke-muted/40" stroke-width={mpp()} stroke-dasharray={`${4 * mpp()} ${4 * mpp()}`} />}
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
                    sel.set(r().id);
                    begin(e, { kind: "room", room: r().id, start: toPlan(e), orig: r().polygon, moved: false });
                  }}
                  onKey={(e) => {
                    const d = arrow(e);
                    if (d) {
                      e.preventDefault();
                      sel.set(r().id);
                      moveRoomBy(r(), d);
                    } else if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      sel.set(r().id);
                    } else if (e.key === "Delete" || e.key === "Backspace") {
                      e.preventDefault();
                      void removeRoom(r());
                    }
                  }}
                />
              )}
            </For>
            <For each={handles().edges} by={(h) => h.id}>
              {(h) => (
                <rect
                  x={h().p[0] - (h().vertical ? 2.5 : 6) * mpp()}
                  y={h().p[1] - (h().vertical ? 6 : 2.5) * mpp()}
                  width={(h().vertical ? 5 : 12) * mpp()}
                  height={(h().vertical ? 12 : 5) * mpp()}
                  rx={2.5 * mpp()}
                  class="cursor-move fill-surface stroke-accent outline-none focus-visible:fill-accent"
                  stroke-width={1.5 * mpp()}
                  tabIndex={0}
                  role="button"
                  aria-label={t("home.planedit.wall_handle", { n: h().i + 1, room: selRoom()?.name ?? "" })}
                  onPointerDown={(e: PointerEvent) => {
                    const r = selRoom();
                    if (r) begin(e, { kind: "edge", room: r.id, i: h().i, start: toPlan(e), orig: r.polygon, moved: false });
                  }}
                  onDblClick={() => {
                    const r = selRoom();
                    if (r) addCorner(r, h().i);
                  }}
                  onKeyDown={(e: KeyboardEvent) => {
                    const r = selRoom();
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
              {(h) => (
                <circle
                  cx={h().p[0]}
                  cy={h().p[1]}
                  r={HANDLE_PX * mpp()}
                  class="cursor-grab fill-accent stroke-surface outline-none focus-visible:stroke-foreground"
                  stroke-width={2 * mpp()}
                  tabIndex={0}
                  role="button"
                  aria-label={t("home.planedit.corner_handle", { n: h().i + 1, room: selRoom()?.name ?? "" })}
                  onPointerDown={(e: PointerEvent) => {
                    const r = selRoom();
                    if (r) begin(e, { kind: "corner", room: r.id, i: h().i, start: toPlan(e), orig: r.polygon, moved: false });
                  }}
                  onDblClick={() => {
                    const r = selRoom();
                    if (r) removeCorner(r, h().i);
                  }}
                  onKeyDown={(e: KeyboardEvent) => {
                    const r = selRoom();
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
          </svg>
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
            return untrack(() =>
              id ? (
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
    </div>
  );
}

function RoomShape(props: { room: Room; poly: Pt[]; selected: boolean; invalid: boolean; mpp: number; onDown: (e: PointerEvent) => void; onKey: (e: KeyboardEvent) => void }) {
  const label = computed(() => {
    const c = centroid(props.poly);
    const [x0, , x1] = bbox(props.poly);
    // shrink the name to fit the room (down to 8 px); the area line only where there is room for it
    const widthPx = (x1 - x0) / props.mpp - 8;
    const size = Math.max(8, Math.min(12, widthPx / Math.max(3, props.room.name.length * 0.6)));
    return { x: c[0], y: c[1], size, showArea: widthPx > 56 && size >= 10 };
  });
  return (
    <g>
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
      <text x={label().x} y={label().y} text-anchor="middle" class="pointer-events-none fill-foreground font-medium" font-size={label().size * props.mpp}>
        {props.room.name}
      </text>
      <Show when={label().showArea}>
        <text x={label().x} y={label().y + 15 * props.mpp} text-anchor="middle" class="pointer-events-none fill-muted tabular-nums" font-size={10.5 * props.mpp}>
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
  clientEffect(() => {
    const f = props.floor();
    name.set(f?.name ?? "");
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
