// i18n: strict
// SVG renderer of a house plan: a 2.5D cut-away of stacked floors (selected floor full, floors below as ghost slabs,
// floors above as dashed outlines) or a flat top-down plan. Rooms are tinted by felt temperature, emitters glow when
// they run, open windows/doors are highlighted (with a draught while the room heats), the boiler feeds active circuits,
// devices are dots that can be dragged. Live values come from live.ts; geometry from the hub's derived data.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { ref, Show } from "@rivetjs/runtime/dom";
import { Flame, Navigation2, Snowflake, User, Wind } from "lucide";
import type { DEmitter, DEquipment, DOpening, DRoom, Emitter, Equipment, HouseResponse, Pt } from "../../api/house.ts";
import { fmtPower, fmtTemp, heating } from "../../api/heating.ts";
import { entityName, isAdmin } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { resolvedTheme } from "../../lib/theme.ts";
import {
  bounds,
  depth,
  FLAT,
  floorElevations,
  inwardNormal,
  ISO,
  northScreenDeg,
  planMatrix,
  proj,
  pts,
  slabFaces,
  tempColor,
  unproj,
  wallFaces,
  wallPieces,
  type Proj,
  type ViewMode,
} from "./geom.ts";
import { devImportant, devLive, deviceKind, emitterState, equipmentLive, isOpen, powerKw, sourceRunning, type RoomLive } from "./live.ts";
import "./house.css";
import { t } from "../../lib/i18n.ts";

const CUT = 1.05; // cut-away wall height in the 2.5D view (m)
const WALL_T = 0.14;
const SLAB_T = 0.32;
let uid = 0;

interface SceneProps {
  data: HouseResponse;
  floorId: string;
  mode: ViewMode;
  live: Map<string, RoomLive>;
  /** Tap on a room (not called while placing). */
  onRoom?: (roomId: string) => void;
  /** Entity being placed: the next tap on the plan places it. */
  placing?: string | null;
  onPlace?: (floorId: string, x: number, y: number) => void;
  /** Drag a device dot to a new position (plan metres). */
  onMove?: (entityId: string, floorId: string, x: number, y: number) => void | Promise<void>;
  /** Tap (no drag) on a device dot. */
  onDevice?: (entityId: string) => void;
  /** Where the north arrow sits (default top-right), or "none" to hide it. */
  compass?: CompassPlace;
  class?: string;
  /** Level of detail: only devices that matter now (on / open / alarming / low battery) are drawn. */
  lod?: boolean;
}

export type CompassPlace = "top-right" | "top-left" | "bottom-right" | "none";

interface Geo {
  P: Proj;
  vb: [number, number, number, number];
  elev: Map<string, number>;
  floorId: string;
}

function buildGeo(data: HouseResponse, floorId: string, mode: ViewMode): Geo {
  const plan = data.plan!;
  const P = mode === "plan" ? FLAT : ISO;
  const elev = floorElevations(plan, data.derived);
  const cur = plan.floors.find((f) => f.id === floorId) ?? plan.floors[0];
  const curLevel = cur?.level ?? 0;
  const all: Pt[] = [];
  for (const df of data.derived?.floors ?? []) {
    const pf = plan.floors.find((f) => f.id === df.id);
    if (!pf || (mode === "plan" && df.id !== cur?.id) || pf.level > curLevel) continue;
    const z = elev.get(df.id) ?? 0;
    const [x0, y0, x1, y1] = df.bbox;
    const top = pf.level === curLevel ? z + CUT : z;
    for (const [x, y] of [
      [x0, y0],
      [x1, y0],
      [x1, y1],
      [x0, y1],
    ])
      all.push(proj(P, x, y, top), proj(P, x, y, z - SLAB_T));
  }
  return { P, vb: bounds(all, mode === "plan" ? 0.5 : 0.7), elev, floorId: cur?.id ?? "" };
}

export function HouseScene(props: SceneProps) {
  const id = `hv${++uid}`;
  const svg = ref<SVGSVGElement>();
  const geo = computed(() => buildGeo(props.data, props.floorId, props.mode));
  const drag = signal<{ id: string; x: number; y: number; moved: boolean } | null>(null);

  const toPlan = (e: { clientX: number; clientY: number }): Pt | null => {
    const el = svg();
    const m = el?.getScreenCTM();
    if (!el || !m) return null;
    const pt = new DOMPoint(e.clientX, e.clientY).matrixTransform(m.inverse());
    const g = untrack(geo);
    return unproj(g.P, pt.x, pt.y, g.elev.get(g.floorId) ?? 0);
  };

  const onRoomClick = (e: MouseEvent, roomId: string) => {
    if (props.placing) {
      const p = toPlan(e);
      if (p) props.onPlace?.(untrack(geo).floorId, Number(p[0].toFixed(2)), Number(p[1].toFixed(2)));
      return;
    }
    props.onRoom?.(roomId);
  };

  const vbStr = computed(() =>
    geo()
      .vb.map((v) => v.toFixed(3))
      .join(" "),
  );
  const pct = (q: Pt) => {
    const [x, y, w, h] = geo().vb;
    return { left: `${(((q[0] - x) / w) * 100).toFixed(2)}%`, top: `${(((q[1] - y) / h) * 100).toFixed(2)}%` };
  };

  return (
    <div
      class={["hv @container w-full", props.class ?? ""]}
      style={{
        "aspect-ratio": `${geo().vb[2].toFixed(3)} / ${geo().vb[3].toFixed(3)}`,
        // a height cap (--hv-max-h) narrows the box too, so the labels (in % of the box) stay on the letterbox-free svg
        width: `min(100%, calc(var(--hv-max-h, 1e5px) * ${(geo().vb[2] / geo().vb[3]).toFixed(4)}))`,
      }}
      data-placing={props.placing ? "" : undefined}
    >
      <svg ref={svg} viewBox={vbStr()} role="img" aria-label={t("home.house.plan_aria")} preserveAspectRatio="xMidYMid meet">
        <Defs id={id} />
        {() => {
          const g = geo();
          const mode = props.mode;
          const data = props.data;
          return untrack(() => (
            <g class="hv-enter">
              <SceneBody id={id} g={g} mode={mode} data={data} live={() => props.live} onRoomClick={onRoomClick} />
              <HeatSourceLayer id={id} g={g} data={data} live={() => props.live} />
              <Devices
                id={id}
                g={g}
                data={data}
                drag={drag}
                toPlan={toPlan}
                // Moving a device is a house edit (admin-only on the hub): only with a handler, and only for admins.
                canMove={() => !!props.onMove && isAdmin()}
                onMove={async (eid, x, y) => {
                  await props.onMove?.(eid, g.floorId, x, y);
                  drag.set(null);
                }}
                onTap={(eid) => props.onDevice?.(eid)}
                lod={!!props.lod}
              />
            </g>
          ));
        }}
      </svg>
      {/* glass labels */}
      {() => {
        const g = geo();
        const data = props.data;
        const rooms = data.derived?.rooms.filter((r) => r.floor_id === g.floorId) ?? [];
        const z = g.elev.get(g.floorId) ?? 0;
        // `assumed`: room not in the source drawing (guessed) — subtle hint on the label
        const assumed = new Set((data.plan?.floors ?? []).flatMap((f) => f.rooms.filter((r) => (r as { assumed?: boolean }).assumed).map((r) => r.id)));
        return untrack(() =>
          rooms.map((r) => (
            <RoomLabel room={r} assumed={assumed.has(r.id)} at={pct(proj(g.P, r.label_at[0], r.label_at[1], z + 0.05))} live={() => props.live.get(r.id)} />
          )),
        );
      }}
      <Compass deg={northScreenDeg(geo().P, props.data.plan?.north_deg ?? 0)} place={props.compass} />
    </div>
  );
}

// ---------- defs ----------

function Defs(props: { id: string }) {
  const id = props.id;
  return (
    <defs>
      <linearGradient id={`${id}-rad`} x1="0" y1="0" x2="0" y2="1">
        <stop offset="0" class="hv-stop-heat" stop-opacity="0.75" />
        <stop offset="0.45" class="hv-stop-heat-soft" stop-opacity="0.28" />
        <stop offset="1" class="hv-stop-heat-soft" stop-opacity="0" />
      </linearGradient>
      <linearGradient id={`${id}-cool`} x1="0" y1="0" x2="0" y2="1">
        <stop offset="0" class="hv-stop-cool" stop-opacity="0.7" />
        <stop offset="1" class="hv-stop-cool" stop-opacity="0" />
      </linearGradient>
      <radialGradient id={`${id}-ufh`} cx="0.5" cy="0.5" r="0.7">
        <stop offset="0" class="hv-stop-heat-soft" stop-opacity="0.75" />
        <stop offset="1" class="hv-stop-heat" stop-opacity="0.35" />
      </radialGradient>
      <radialGradient id={`${id}-light`} cx="0.5" cy="0.5" r="0.5">
        <stop offset="0" class="hv-stop-light" stop-opacity="0.9" />
        <stop offset="1" class="hv-stop-light" stop-opacity="0" />
      </radialGradient>
      <radialGradient id={`${id}-flame`} cx="0.5" cy="0.5" r="0.5">
        <stop offset="0" class="hv-stop-heat-soft" stop-opacity="1" />
        <stop offset="1" class="hv-stop-heat" stop-opacity="0" />
      </radialGradient>
      <pattern id={`${id}-pipes`} {...{ width: "0.24", height: "0.24", patternUnits: "userSpaceOnUse" }}>
        <path d="M0 0.12 H0.24" class="hv-pipe" stroke-width="0.035" />
      </pattern>
      <pattern id={`${id}-wallheat`} {...{ width: "0.1", height: "0.1", patternUnits: "userSpaceOnUse", patternTransform: "rotate(45)" }}>
        <path d="M0 0.05 H0.1" class="hv-wallheat-hatch" stroke-width="0.03" />
      </pattern>
      <pattern id={`${id}-mat`} {...{ width: "0.16", height: "0.16", patternUnits: "userSpaceOnUse", patternTransform: "rotate(45)" }}>
        <path d="M0 0.08 H0.16" class="hv-pipe" stroke-width="0.025" />
      </pattern>
    </defs>
  );
}

// ---------- floors ----------

function SceneBody(props: {
  id: string;
  g: Geo;
  mode: ViewMode;
  data: HouseResponse;
  live: () => Map<string, RoomLive>;
  onRoomClick: (e: MouseEvent, roomId: string) => void;
}) {
  const { g, data, mode, id } = props;
  const plan = data.plan!;
  const d = data.derived!;
  const cur = plan.floors.find((f) => f.id === g.floorId)!;
  const floors = [...plan.floors].sort((a, b) => a.level - b.level).filter((f) => (mode === "plan" ? f.id === cur.id : true));
  return (
    <>
      {floors.map((f) => {
        const df = d.floors.find((x) => x.id === f.id);
        if (!df) return null;
        const z = g.elev.get(f.id) ?? 0;
        const rooms = d.rooms.filter((r) => r.floor_id === f.id);
        const roomPoly = (r: DRoom) => plan.floors.find((pf) => pf.id === f.id)?.rooms.find((pr) => pr.id === r.id)?.polygon ?? [];
        if (f.level > cur.level) return null; // floors above are hidden: the selected floor is the cut-away
        if (f.level < cur.level) {
          const pieces = wallPieces(df.walls, [], [], plan, f.id, 0.35);
          return (
            <g aria-hidden="true">
              {slabFaces(g.P, df, z, SLAB_T).map((s) => (
                <polygon points={s} class="hv-slab" opacity="0.6" />
              ))}
              <g transform={planMatrix(g.P, z)}>
                {rooms.map((r) => (
                  <polygon points={pts(roomPoly(r))} class="hv-ghost-room" />
                ))}
              </g>
              <g class="hv-faces-ghost">
                {wallFaces(g.P, pieces, z, WALL_T).map((fc) => (
                  <polygon points={fc.points} class="hv-face" data-shade={fc.shade} />
                ))}
              </g>
            </g>
          );
        }
        // current floor
        const doors = d.doors.filter((o) => o.floor_id === f.id);
        const windows = d.windows.filter((o) => o.floor_id === f.id);
        // Opening id → bound entity, once per floor (not a find per opening).
        const doorEntity = new Map(f.doors.map((x) => [x.id, x.entity_id ?? null]));
        const windowEntity = new Map(f.windows.map((x) => [x.id, x.entity_id ?? null]));
        const pieces = wallPieces(df.walls, doors, windows, plan, f.id, mode === "plan" ? 0 : CUT);
        const faces = wallFaces(g.P, pieces, z, mode === "plan" ? WALL_T * 1.1 : WALL_T);
        const [bx0, by0, bx1, by1] = df.bbox;
        return (
          <g>
            {/* soft contact shadow under the slab */}
            {mode === "iso" && (
              <polygon
                class="hv-shadow"
                points={pts([
                  proj(g.P, bx0 - 0.2, by0 + 0.4, z - SLAB_T - 0.15),
                  proj(g.P, bx1 + 0.5, by0 + 0.4, z - SLAB_T - 0.15),
                  proj(g.P, bx1 + 0.5, by1 + 0.7, z - SLAB_T - 0.15),
                  proj(g.P, bx0 - 0.2, by1 + 0.7, z - SLAB_T - 0.15),
                ])}
              />
            )}
            {slabFaces(g.P, df, z, SLAB_T).map((s) => (
              <polygon points={s} class="hv-slab" />
            ))}
            <g transform={planMatrix(g.P, z)}>
              {rooms.map((r) => (
                <polygon
                  points={pts(roomPoly(r))}
                  class="hv-room"
                  fill={tempColor(props.live().get(r.id)?.felt ?? null, resolvedTheme())}
                  tabIndex={0}
                  role="button"
                  aria-label={`${r.name}: ${fmt(props.live().get(r.id)?.felt ?? null)}`}
                  onClick={(e) => props.onRoomClick(e, r.id)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      props.onRoomClick(e as unknown as MouseEvent, r.id);
                    }
                  }}
                />
              ))}
              {f.stairs.map((s) => (
                <Stairs polygon={s.polygon} />
              ))}
              <EmitterLayer id={id} floorId={f.id} data={data} live={props.live} />
              <EquipmentLayer id={id} floorId={f.id} data={data} />
              {doors.map((o) => (
                <DoorMark o={o} entityId={doorEntity.get(o.id) ?? null} centroid={roomCentroid(d.rooms, o.room_id)} />
              ))}
              {mode === "plan" && windows.map((o) => <WindowMark o={o} entityId={windowEntity.get(o.id) ?? null} />)}
              {windows.map((o) => (
                <Draught
                  o={o}
                  entityId={windowEntity.get(o.id) ?? null}
                  heating={() => props.live().get(o.room_id ?? "")?.action === "heating"}
                  centroid={roomCentroid(d.rooms, o.room_id)}
                />
              ))}
            </g>
            {faces.map((fc) => (
              <polygon
                points={fc.points}
                class="hv-face"
                data-shade={fc.shade}
                data-ext={fc.exterior ? "" : undefined}
                data-open={fc.openingId && isOpen(f.windows.find((w) => w.id === fc.openingId)?.entity_id ?? null) ? "" : undefined}
              />
            ))}
          </g>
        );
      })}
    </>
  );
}

const fmt = (v: number | null) => (v === null ? t("home.house.no_reading") : fmtTemp(v));
// Room id → centroid, built once per rooms array (a Map lookup per opening / emitter instead of a find).
const centroids = new WeakMap<DRoom[], Map<string, DRoom["centroid"]>>();
const roomCentroid = (rooms: DRoom[], id: string | null): Pt | null => {
  if (!id) return null;
  let m = centroids.get(rooms);
  if (!m) centroids.set(rooms, (m = new Map(rooms.map((r) => [r.id, r.centroid]))));
  return m.get(id) ?? null;
};

function Stairs(props: { polygon: Pt[] }) {
  const xs = props.polygon.map((p) => p[0]);
  const ys = props.polygon.map((p) => p[1]);
  const [x0, x1, y0, y1] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
  const alongX = x1 - x0 > y1 - y0;
  const n = Math.max(3, Math.round((alongX ? x1 - x0 : y1 - y0) / 0.26));
  const lines: string[] = [];
  for (let i = 1; i < n; i++) {
    const t = i / n;
    lines.push(alongX ? `M${x0 + (x1 - x0) * t} ${y0}V${y1}` : `M${x0} ${y0 + (y1 - y0) * t}H${x1}`);
  }
  return (
    <g aria-hidden="true">
      <polygon points={pts(props.polygon)} class="hv-stairs" />
      <path d={lines.join("")} class="hv-stairs" />
    </g>
  );
}

/** Local frame of an opening / wall emitter: origin at `at`, x along the wall, +y into the room. */
function frame(at: Pt, angleDeg: number, toward: Pt | null): string {
  const r = (angleDeg * Math.PI) / 180;
  const n0: Pt = [-Math.sin(r), Math.cos(r)];
  const n = inwardNormal(angleDeg, at, toward);
  const flip = n[0] * n0[0] + n[1] * n0[1] < 0;
  return `translate(${at[0]} ${at[1]}) rotate(${angleDeg})${flip ? " scale(1 -1)" : ""}`;
}

function DoorMark(props: { o: DOpening; entityId: string | null; centroid: Pt | null }) {
  const w = props.o.width_m;
  const open = computed(() => (props.entityId ? isOpen(props.entityId) : true));
  // hinge at -w/2; leaf swings into the room (+y) by 70° when open (interior doors without a sensor are drawn ajar)
  const leaf = computed(() => {
    const a = open() ? (70 * Math.PI) / 180 : 0.04;
    return `M${-w / 2} 0L${-w / 2 + Math.cos(a) * w} ${Math.sin(a) * w}`;
  });
  return (
    <g transform={frame(props.o.at, props.o.angle_deg, props.centroid)}>
      <path d={`M${w / 2} 0A${w} ${w} 0 0 1 ${-w / 2 + Math.cos(1.22) * w} ${Math.sin(1.22) * w}`} class="hv-door-arc" />
      <path d={leaf()} class="hv-door-leaf" data-open={props.entityId && open() ? "" : undefined} />
      {props.entityId && open() && <ellipse cx="0" cy="0.15" rx={w * 0.7} ry="0.35" class="hv-open-halo" />}
      {props.entityId && <title>{`${entityName(props.entityId)}: ${open() ? "open" : "closed"}`}</title>}
    </g>
  );
}

function WindowMark(props: { o: DOpening; entityId: string | null }) {
  const w = props.o.width_m;
  return (
    <g transform={`translate(${props.o.at[0]} ${props.o.at[1]}) rotate(${props.o.angle_deg})`}>
      <line x1={-w / 2} y1="0" x2={w / 2} y2="0" class="hv-win-plan" data-open={isOpen(props.entityId) ? "" : undefined} />
      {props.entityId && <title>{`${entityName(props.entityId)}: ${isOpen(props.entityId) ? "open" : "closed"}`}</title>}
    </g>
  );
}

/** Cold air flowing in through an open window while the room heats. */
function Draught(props: { o: DOpening; entityId: string | null; heating: () => boolean; centroid: Pt | null }) {
  const show = computed(() => !!props.entityId && isOpen(props.entityId));
  const w = props.o.width_m;
  const xs = [-0.38, -0.18, 0.02, 0.22, 0.4, -0.28, 0.12, 0.32].map((f) => f * w);
  return (
    <Show when={show()}>
      <g transform={frame(props.o.at, props.o.angle_deg, props.centroid)} aria-hidden="true">
        <ellipse cx="0" cy="0.1" rx={w * 0.65} ry="0.3" class="hv-open-halo" />
        <Show when={props.heating()}>
          {xs.map((x, i) => (
            <line x1={x} y1="0" x2={x + 0.06} y2="0.5" class="hv-draught" style={{ "animation-delay": `${(i * 0.27).toFixed(2)}s` }} />
          ))}
        </Show>
      </g>
    </Show>
  );
}

// ---------- emitters ----------

function EmitterLayer(props: { id: string; floorId: string; data: HouseResponse; live: () => Map<string, RoomLive> }) {
  const plan = props.data.plan!;
  const d = props.data.derived!;
  const pf = plan.floors.find((f) => f.id === props.floorId)!;
  const list = d.emitters.filter((e) => e.floor_id === props.floorId);
  return (
    <g>
      {list.map((de) => {
        const e = pf.emitters.find((x) => x.id === de.id);
        if (!e) return null;
        const state = () => emitterState(e, props.live().get(de.room_id ?? ""));
        if ((e.kind === "underfloor" || e.kind === "mat") && e.polygon?.length) return <FloorEmitter id={props.id} e={e} state={state} />;
        if (!de.at) return null;
        if (e.kind === "wall_heating") return <WallHeatBand id={props.id} e={e} de={de} centroid={roomCentroid(d.rooms, de.room_id)} state={state} />;
        return <WallEmitter id={props.id} e={e} de={de} centroid={roomCentroid(d.rooms, de.room_id)} state={state} />;
      })}
    </g>
  );
}

function FloorEmitter(props: { id: string; e: Emitter; state: () => "heat" | "cool" | null }) {
  const p = pts(props.e.polygon!);
  return (
    <g aria-hidden="true">
      <polygon points={p} fill={`url(#${props.id}-${props.e.kind === "mat" ? "mat" : "pipes"})`} class="hv-ufh-base" />
      <Show when={props.state() === "heat"}>
        <polygon points={p} fill={`url(#${props.id}-ufh)`} class="hv-ufh" />
        <polygon points={p} class="hv-ufh-edge" />
      </Show>
      <title>{withState(props.e.name ?? (props.e.kind === "mat" ? t("home.scene.heating_mat") : t("home.scene.underfloor")), props.state() === "heat" ? "heat" : undefined)}</title>
    </g>
  );
}

/** Water wall heating: a hatched band along the wall on the room side; glows while it heats. */
function WallHeatBand(props: { id: string; e: Emitter; de: DEmitter; centroid: Pt | null; state: () => "heat" | "cool" | null }) {
  const L = props.de.length_m ?? props.e.length_m ?? 2;
  const on = computed(() => props.state() === "heat");
  return (
    <g transform={frame(props.de.at!, props.de.angle_deg, props.centroid)}>
      <Show when={on()}>
        <rect x={-L / 2 - 0.2} y="0.05" width={L + 0.4} height="0.9" rx="0.4" fill={`url(#${props.id}-rad)`} class="hv-glow" aria-hidden="true" />
      </Show>
      <rect x={-L / 2} y="0.03" width={L} height="0.13" fill={`url(#${props.id}-wallheat)`} class="hv-wallheat" data-on={on() ? "" : undefined} />
      <title>{withState(props.e.name ?? (props.e.entity_id ? entityName(props.e.entity_id) : t("home.scene.wall_heating")), on() ? "heat" : undefined)}</title>
    </g>
  );
}

// ---------- equipment ----------

function EquipmentLayer(props: { id: string; floorId: string; data: HouseResponse }) {
  const pf = props.data.plan!.floors.find((f) => f.id === props.floorId);
  const list = (props.data.derived?.equipment ?? []).filter((q) => q.floor_id === props.floorId);
  return (
    <g>
      {list.map((dq) => {
        const q = pf?.equipment?.find((x) => x.id === dq.id);
        return q ? <EquipmentMark id={props.id} q={q} dq={dq} /> : null;
      })}
    </g>
  );
}

/** "Radiator: heating" / "…: cooling" (title of an emitter). */
function withState(name: string, tone: string | null | undefined): string {
  return tone === "heat" ? t("home.scene.named_heating", { name }) : tone === "cool" ? t("home.scene.named_cooling", { name }) : name;
}

/** Equipment kind → message key of its default name. */
const EQ_NAME: Record<string, string> = {
  hot_water_tank: "home.scene.eq.hot_water_tank",
  water_pump: "home.scene.eq.water_pump",
  solar_panels: "home.scene.eq.solar_panels",
  battery: "home.scene.eq.battery",
};

/** Panel centres (1.0 × 1.7 m, portrait) of a solar array in plan, rows along its angle, inside its footprint. */
function solarCells(dq: DEquipment): Pt[] {
  const poly = dq.polygon ?? [];
  if (poly.length < 3) return [];
  const a = (dq.angle_deg * Math.PI) / 180;
  const u: Pt = [Math.cos(a), Math.sin(a)];
  const v: Pt = [-Math.sin(a), Math.cos(a)];
  const lu = poly.map((p) => (p[0] - dq.at[0]) * u[0] + (p[1] - dq.at[1]) * u[1]);
  const lv = poly.map((p) => (p[0] - dq.at[0]) * v[0] + (p[1] - dq.at[1]) * v[1]);
  const [u0, u1, v0, v1] = [Math.min(...lu), Math.max(...lu), Math.min(...lv), Math.max(...lv)];
  const inside = (p: Pt) => {
    let c = false;
    for (let i = 0, j = poly.length - 1; i < poly.length; j = i++)
      if (poly[i][1] > p[1] !== poly[j][1] > p[1] && p[0] < ((poly[j][0] - poly[i][0]) * (p[1] - poly[i][1])) / (poly[j][1] - poly[i][1]) + poly[i][0]) c = !c;
    return c;
  };
  const out: Pt[] = [];
  const cols = Math.max(1, Math.floor((u1 - u0 + 0.04) / 1.04));
  const rows = Math.max(1, Math.floor((v1 - v0 + 0.04) / 1.74));
  const su = (u0 + u1) / 2 - ((cols - 1) * 1.04) / 2;
  const sv = (v0 + v1) / 2 - ((rows - 1) * 1.74) / 2;
  for (let r = 0; r < rows; r++)
    for (let k = 0; k < cols; k++) {
      const uu = su + k * 1.04;
      const vv = sv + r * 1.74;
      const p: Pt = [dq.at[0] + u[0] * uu + v[0] * vv, dq.at[1] + u[1] * uu + v[1] * vv];
      if (inside(p)) out.push(p);
    }
  return out;
}

function EquipmentMark(props: { id: string; q: Equipment; dq: DEquipment }) {
  const { q, dq } = props;
  const live = computed(() => equipmentLive(q));
  const title = computed(() => {
    const l = live();
    const p = l.power !== undefined ? ` · ${fmtPower(l.power)}` : "";
    const lv = l.level != null ? ` · ${Math.round(l.level * 100)}%` : "";
    const tp = l.temp != null ? ` · ${Math.round(l.temp)}°` : "";
    const name = q.name ?? (q.entity_id ? entityName(q.entity_id) : EQ_NAME[q.kind] ? t(EQ_NAME[q.kind]!) : q.kind);
    return `${name}${l.on ? ` · ${t("common.state.on")}` : ""}${tp}${lv}${p}`;
  });
  if (q.kind === "solar_panels") {
    const poly = dq.polygon ?? [];
    return (
      <g class="hv-solar" data-on={live().on ? "" : undefined}>
        <polygon points={pts(poly)} class="hv-solar-base" />
        {solarCells(dq).map((c) => (
          <rect
            x="-0.5"
            y="-0.85"
            width="1"
            height="1.7"
            transform={`translate(${c[0].toFixed(3)} ${c[1].toFixed(3)}) rotate(${dq.angle_deg})`}
            class="hv-solar-cell"
          />
        ))}
        <title>{title()}</title>
      </g>
    );
  }
  const w = dq.width_m;
  const dp = dq.depth_m;
  return (
    <g transform={`translate(${dq.at[0]} ${dq.at[1]}) rotate(${dq.angle_deg})`} class="hv-equip" data-kind={q.kind} data-on={live().on ? "" : undefined}>
      {q.kind === "hot_water_tank" && (
        <>
          <circle r={w / 2} class="hv-equip-body" />
          <circle r={w / 2 - 0.07} class="hv-equip-ring" />
        </>
      )}
      {q.kind === "water_pump" && (
        <>
          <circle r="0.11" class="hv-equip-body" />
          <path d="M-0.05 -0.06L0.07 0L-0.05 0.06Z" class="hv-equip-mark" />
        </>
      )}
      {q.kind === "battery" && (
        <>
          <rect x={-w / 2} y={-dp / 2} width={w} height={dp} rx="0.03" class="hv-equip-body" />
          <rect
            x={-w / 2 + 0.04}
            y={-0.04}
            width={(w - 0.08) * (live().level ?? 0)}
            height="0.08"
            rx="0.02"
            class="hv-equip-level"
            data-low={(live().level ?? 1) <= 0.15 ? "" : undefined}
          />
        </>
      )}
      <title>{title()}</title>
    </g>
  );
}

function WallEmitter(props: { id: string; e: Emitter; de: DEmitter; centroid: Pt | null; state: () => "heat" | "cool" | null }) {
  const isAc = props.e.kind === "ac";
  const L = props.e.length_m ?? (isAc ? 0.9 : 1.0);
  const tone = computed(() => props.state());
  return (
    <g transform={frame(props.de.at!, props.de.angle_deg, props.centroid)}>
      <Show when={tone() !== null}>
        <rect
          x={-L / 2 - 0.45}
          y="0.12"
          width={L + 0.9}
          height="1.9"
          rx="0.6"
          fill={`url(#${props.id}-${tone() === "cool" ? "cool" : "rad"})`}
          class="hv-glow"
          aria-hidden="true"
        />
        {[0, 1, 2].map((i) => (
          <path
            d={`M${-L / 2 + 0.1} 0.32Q0 ${0.42} ${L / 2 - 0.1} 0.32`}
            class="hv-ripple"
            data-tone={tone() ?? "heat"}
            style={{ "animation-delay": `${(i * 0.85).toFixed(2)}s` }}
            aria-hidden="true"
          />
        ))}
      </Show>
      <rect x={-L / 2} y={isAc ? 0.06 : 0.09} width={L} height={isAc ? 0.22 : 0.12} rx="0.05" class="hv-rad-body" data-on={tone() ?? undefined} />
      <title>{withState(props.e.name ?? (props.e.entity_id ? entityName(props.e.entity_id) : isAc ? t("home.scene.ac") : t("home.scene.radiator")), tone())}</title>
    </g>
  );
}

// ---------- heat source + flow ----------

function HeatSourceLayer(props: { id: string; g: Geo; data: HouseResponse; live: () => Map<string, RoomLive> }) {
  const plan = props.data.plan!;
  const hs = plan.heat_source;
  const d = props.data.derived!;
  if (!hs) return null;
  const g = props.g;
  const hf = plan.floors.find((f) => f.id === hs.floor_id);
  const cur = plan.floors.find((f) => f.id === g.floorId);
  if (!hf || !cur) return null;
  const visible = hf.id === cur.id || (g.P.h > 0 && hf.level < cur.level);
  if (!visible) return null;
  const z0 = g.elev.get(hf.id) ?? 0;
  const zc = g.elev.get(cur.id) ?? 0;
  const running = computed(() => sourceRunning(hs.entity_id));
  // hydronic circuits of the selected floor fed by the source
  const circuits = cur.emitters.filter((e) => e.kind === "radiator" || e.kind === "underfloor" || e.kind === "wall_heating");
  const routeTo = (e: Emitter): string | null => {
    const de = d.emitters.find((x) => x.id === e.id);
    const at = de?.at ?? null;
    if (!at) return null;
    const lift = g.P.h > 0 ? 0.04 : 0;
    const start = hf.id === cur.id ? z0 + 0.5 : zc - SLAB_T; // from the boiler, or out of the slab when it is below
    const p = [
      proj(g.P, hs.at[0], hs.at[1], start),
      proj(g.P, hs.at[0], hs.at[1], zc + lift),
      proj(g.P, at[0], hs.at[1], zc + lift),
      proj(g.P, at[0], at[1], zc + lift),
    ];
    return `M${p.map((q) => `${q[0].toFixed(3)} ${q[1].toFixed(3)}`).join("L")}`;
  };
  // Hung flat on its wall: 0.56 m along the wall (angle_deg), 0.3 m deep.
  const rad = ((hs.angle_deg ?? 0) * Math.PI) / 180;
  const ux = Math.cos(rad) * 0.28;
  const uy = Math.sin(rad) * 0.28;
  const box = wallFaces(
    g.P,
    [{ a: [hs.at[0] - ux, hs.at[1] - uy], b: [hs.at[0] + ux, hs.at[1] + uy], z0: 0, z1: g.P.h > 0 ? 0.85 : 0.01, kind: "wall", exterior: false }],
    z0,
    0.3,
  );
  const top = proj(g.P, hs.at[0], hs.at[1], z0 + (g.P.h > 0 ? 0.85 : 0));
  return (
    <g>
      <Show when={running()}>
        {circuits.map((e) => {
          const path = routeTo(e);
          const on = () => emitterState(e, props.live().get(e.room_id ?? d.emitters.find((x) => x.id === e.id)?.room_id ?? "")) === "heat";
          return (
            path && (
              <Show when={on()}>
                <path d={path} class="hv-flow-under" />
                <path d={path} class="hv-flow" />
              </Show>
            )
          );
        })}
      </Show>
      <Show when={hf.id === cur.id}>
        <g class="hv-boiler">
          {box.map((fc) => (
            <polygon points={fc.points} class="hv-face" data-shade={fc.shade} />
          ))}
          <Show when={running()}>
            <circle cx={top[0]} cy={top[1] - 0.1} r="0.13" fill={`url(#${props.id}-flame)`} class="hv-flame" />
          </Show>
          <title>{`${hs.name}${running() ? ": running" : ": idle"}`}</title>
        </g>
      </Show>
    </g>
  );
}

/** Current output of the heat source in kW (power entity, else the sum of the running emitters), or null. */
export function heatSourceKw(data: HouseResponse, live: Map<string, RoomLive>): number | null {
  const hs = data.plan?.heat_source;
  if (!hs) return null;
  if (!sourceRunning(hs.entity_id)) return 0;
  const p = powerKw(hs.power_entity);
  if (p !== null) return p;
  const src = (heating()?.sources ?? []).filter((s) => s.on).reduce((a, s) => a + (s.power_w ?? 0), 0);
  if (src > 0) return src / 1000;
  let w = 0;
  for (const f of data.plan!.floors)
    for (const e of f.emitters) {
      if (e.kind === "ac" || e.kind === "mat") continue;
      const de = data.derived?.emitters.find((x) => x.id === e.id);
      if (emitterState(e, live.get(de?.room_id ?? "")) === "heat") w += de?.power_w ?? e.power_w ?? 0;
    }
  return w / 1000;
}

// ---------- devices ----------

function Devices(props: {
  id: string;
  g: Geo;
  data: HouseResponse;
  drag: ReturnType<typeof signal<{ id: string; x: number; y: number; moved: boolean } | null>>;
  toPlan: (e: PointerEvent) => Pt | null;
  canMove: () => boolean;
  onMove: (entityId: string, x: number, y: number) => void;
  onTap: (entityId: string) => void;
  lod: boolean;
}) {
  const g = props.g;
  const z = g.elev.get(g.floorId) ?? 0;
  const list = (props.data.derived?.placements ?? []).filter((p) => p.floor_id === g.floorId).sort((a, b) => depth(g.P, a.x, a.y) - depth(g.P, b.x, b.y));
  return (
    <g>
      {list.map((p) => (
        <Device id={props.id} g={g} z={z} p={p} drag={props.drag} toPlan={props.toPlan} canMove={props.canMove} onMove={props.onMove} onTap={props.onTap} lod={props.lod} />
      ))}
    </g>
  );
}

function Device(props: {
  id: string;
  g: Geo;
  z: number;
  p: { entity_id: string; x: number; y: number; height_m: number };
  drag: ReturnType<typeof signal<{ id: string; x: number; y: number; moved: boolean } | null>>;
  toPlan: (e: PointerEvent) => Pt | null;
  canMove: () => boolean;
  onMove: (entityId: string, x: number, y: number) => void;
  onTap: (entityId: string) => void;
  lod: boolean;
}) {
  const { g, z, p } = props;
  const eid = p.entity_id;
  const pos = computed((): Pt => {
    const dr = props.drag();
    return dr && dr.id === eid ? [dr.x, dr.y] : [p.x, p.y];
  });
  const lift = g.P.h > 0 ? Math.min(p.height_m, 1.9) : 0;
  const floorPt = computed(() => proj(g.P, pos()[0], pos()[1], z));
  const dot = computed(() => proj(g.P, pos()[0], pos()[1], z + lift));
  const kind = computed(() => deviceKind(eid));
  const hidden = computed(() => {
    if (!props.lod) return false;
    const st = entity(eid)();
    return !devImportant(eid, st, devLive(eid, st));
  });
  const r = g.P.h > 0 ? 0.12 : 0.14;
  const name = computed(() => entityName(eid));
  const label = computed(() => {
    const st = entity(eid)();
    const u = st?.attributes.unit_of_measurement;
    return `${name()}${st ? `: ${st.state}${u ? ` ${u}` : ""}` : ""}`;
  });
  let start: { x: number; y: number } | null = null;
  return (
    <g
      class="hv-dev"
      data-entity={eid}
      tabIndex={0}
      role="img"
      aria-label={label()}
      data-dragging={props.drag()?.id === eid ? "" : undefined}
      style={{ display: hidden() ? "none" : undefined }}
      onPointerDown={(e) => {
        e.stopPropagation();
        (e.currentTarget as Element).setPointerCapture(e.pointerId);
        start = { x: e.clientX, y: e.clientY };
        props.drag.set({ id: eid, x: p.x, y: p.y, moved: false });
      }}
      onPointerMove={(e) => {
        const dr = props.drag();
        if (!dr || dr.id !== eid || !start || !props.canMove()) return;
        if (!dr.moved && Math.hypot(e.clientX - start.x, e.clientY - start.y) < 6) return;
        const q = props.toPlan(e);
        if (q) props.drag.set({ id: eid, x: q[0], y: q[1], moved: true });
      }}
      onPointerUp={() => {
        const dr = props.drag();
        start = null;
        if (dr && dr.id === eid && dr.moved) props.onMove(eid, Number(dr.x.toFixed(2)), Number(dr.y.toFixed(2)));
        else {
          props.drag.set(null);
          if (dr && dr.id === eid) props.onTap(eid);
        }
      }}
      onPointerCancel={() => {
        start = null;
        props.drag.set(null);
      }}
    >
      <title>{label()}</title>
      {lift > 0 && <ellipse cx={floorPt()[0]} cy={floorPt()[1]} rx="0.11" ry="0.06" class="hv-dev-floor" />}
      {lift > 0 && <line x1={floorPt()[0]} y1={floorPt()[1]} x2={dot()[0]} y2={dot()[1]} class="hv-dev-stem" />}
      <Show when={kind() === "light-on"}>
        <circle cx={dot()[0]} cy={dot()[1]} r="0.75" fill={`url(#${props.id}-light)`} class="hv-light-glow" />
      </Show>
      <Show when={kind() === "motion-on"}>
        <circle cx={dot()[0]} cy={dot()[1]} r={r} class="hv-ping" />
      </Show>
      <circle cx={dot()[0]} cy={dot()[1]} r="0.4" class="hv-dev-hit" />
      <circle cx={dot()[0]} cy={dot()[1]} r={r} class="hv-dev-dot" data-kind={kind()} />
    </g>
  );
}

// ---------- overlay ----------

function RoomLabel(props: { room: DRoom; assumed?: boolean; at: { left: string; top: string }; live: () => RoomLive | undefined }) {
  const v = computed(() => props.live());
  return (
    <div class="hv-label" style={{ left: props.at.left, top: props.at.top }}>
      <div
        class="hv3d-pill"
        data-state={v()?.windowOpen ? "window" : v()?.action === "heating" ? "heat" : v()?.action === "cooling" ? "cool" : undefined}
        data-empty={v()?.felt == null ? "" : undefined}
      >
        <span class="hv3d-pill__name">
          <span class="truncate">{props.room.name}</span>
          {v()?.occupied && <Icon icon={User} size={10} class="hv-occ shrink-0" title={t("home.house.someone_wifi")} />}
          {props.assumed && (
            <span class="hv3d-pill__assumed" title={t("home.house.assumed")}>
              ?
            </span>
          )}
        </span>
        {v()?.felt != null && (
          <span class="hv3d-pill__temp">
            {fmtTemp(v()!.felt)}
            {v()?.action === "heating" && !v()?.windowOpen && <Icon icon={Flame} size={11} class="hv3d-pill__glyph" data-tone="heat" />}
            {v()?.action === "cooling" && <Icon icon={Snowflake} size={11} class="hv3d-pill__glyph" data-tone="cool" />}
            {v()?.windowOpen && <Icon icon={Wind} size={11} class="hv3d-pill__glyph" data-tone="cool" />}
          </span>
        )}
      </div>
    </div>
  );
}

const COMPASS_AT: Record<Exclude<CompassPlace, "none">, string> = {
  "top-right": "end-2 top-2",
  "top-left": "start-2 top-2",
  "bottom-right": "bottom-2 end-2",
};

export function Compass(props: { deg: number; place?: CompassPlace }) {
  if (props.place === "none") return null;
  return (
    <div
      class={[
        "pointer-events-none absolute z-10 flex",
        COMPASS_AT[props.place ?? "top-right"],
        "size-10 items-center justify-center rounded-full border border-white/50 bg-surface/60 shadow-sm backdrop-blur-md dark:border-white/10",
      ]}
      aria-label={t("home.house.north")}
      title={t("home.house.north")}
    >
      <span class="flex flex-col items-center transition-transform duration-500" style={{ transform: `rotate(${props.deg.toFixed(1)}deg)` }}>
        <span class="text-[9px] font-bold leading-none text-danger">{t("home.compass.N")}</span>
        <Icon icon={Navigation2} size={14} class="-mt-0.5 text-foreground/70" />
      </span>
    </div>
  );
}
