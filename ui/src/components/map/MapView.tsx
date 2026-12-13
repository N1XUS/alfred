// i18n: strict
// Self-contained map (docs/map.md): home, zone circles and GPS markers over a metric grid, or over street-map tiles
// when an admin turned them on (the browser then fetches only the tiles on screen, straight from the tile server).
// Pan: drag / arrow keys; zoom: wheel, pinch, + / − keys or buttons. In edit mode zone centers drag to move and the
// edge handle drags (or arrow keys) to resize; a click places a new zone while `placing`.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, ref } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { House, MapPin, Maximize2, Minus, Plus } from "lucide";
import type { MapTiles } from "../../api/types.ts";
import { formatNumber } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";
import {
  fit,
  gridLines,
  handleAt,
  MAX_TILE_ZOOM,
  MAX_ZOOM,
  metresPerPx,
  moveBy,
  niceStep,
  pan,
  project,
  radiusAt,
  radiusPx,
  radiusStep,
  scaleBar,
  unproject,
  visibleTiles,
  zoomAt,
  type LatLon,
  type Pt,
  type Viewport,
} from "../../lib/mapGeo.ts";

export interface MapCircle {
  id: string;
  lat: number;
  lon: number;
  radius: number;
  label: string;
  tone: "home" | "zone" | "passive";
  /** Edit mode: the center drags. */
  movable?: boolean;
  /** Edit mode: the edge handle drags. */
  resizable?: boolean;
}

export interface MapMarker {
  id: string;
  lat: number;
  lon: number;
  label: string;
  /** Second line of the accessible name (zone, last seen). */
  detail?: string;
  /** GPS accuracy (m): drawn as a soft circle. */
  accuracy?: number;
  initials: string;
  tone: "person" | "tracker";
}

export interface CircleChange {
  lat: number;
  lon: number;
  radius: number;
}

interface Drag {
  id: string;
  mode: "move" | "radius";
  start: Pt;
  orig: MapCircle;
  moved: boolean;
  lat: number;
  lon: number;
  radius: number;
}

const ZOOM_STEP = 1;
const PAN_STEP = 80;

/** Scale-bar text in the active language. */
export function distanceLabel(value: number, unit: "m" | "km" | "ft" | "mi"): string {
  const n = formatNumber(value, unit === "km" || unit === "mi" ? 1 : 0);
  switch (unit) {
    case "km":
      return t("map.unit.km", { n });
    case "ft":
      return t("map.unit.ft", { n });
    case "mi":
      return t("map.unit.mi", { n });
    default:
      return t("map.unit.m", { n });
  }
}

export function MapView(props: {
  origin: LatLon;
  circles: MapCircle[];
  markers: MapMarker[];
  tiles?: MapTiles | null;
  imperial?: boolean;
  /** Accessible name of the map region. */
  label: string;
  /** Height etc. of the map box. */
  class?: string;
  edit?: boolean;
  placing?: boolean;
  selected?: string | null;
  onPlace?: (p: LatLon) => void;
  onSelectCircle?: (id: string) => void;
  onChangeCircle?: (id: string, next: CircleChange) => void;
  onSelectMarker?: (id: string) => void;
  /** Move the view here (a found place); a new `seq` moves again. */
  focus?: { lat: number; lon: number; zoom: number; seq: number } | null;
}) {
  const box = ref<HTMLDivElement>();
  const size = signal({ w: 0, h: 0 });
  const view = signal<{ center: LatLon; zoom: number } | null>(null);
  const drag = signal<Drag | null>(null);
  const mercator = computed(() => !!props.tiles?.enabled);
  const maxZoom = () => (mercator() ? MAX_TILE_ZOOM + 2 : MAX_ZOOM);

  const base = (): Omit<Viewport, "center" | "zoom"> => ({
    width: size().w,
    height: size().h,
    projection: mercator() ? "mercator" : "local",
    origin: props.origin,
  });
  const vp = computed<Viewport | null>(() => {
    const v = view();
    if (!v || !size().w) return null;
    return { ...base(), ...v };
  });

  const items = () => [
    { lat: props.origin.lat, lon: props.origin.lon, radius: 50 },
    ...props.circles.map((c) => ({ lat: c.lat, lon: c.lon, radius: c.radius })),
    ...props.markers.map((m) => ({ lat: m.lat, lon: m.lon, radius: Math.min(m.accuracy ?? 0, 2000) })),
  ];
  /** Keep fitting everything (as zones / people load and move) until the user pans or zooms. */
  const auto = signal(true);
  const fitAll = () => {
    auto.set(true);
    if (!untrack(size).w) return;
    view.set(fit(untrack(items), untrack(base), 40));
  };
  clientEffect(() => {
    if (!auto() || !size().w) return;
    const next = fit(items(), base(), 40);
    view.set(next);
  });

  clientEffect(() => {
    const f = props.focus;
    if (!f) return;
    untrack(() => {
      auto.set(false);
      view.set({ center: { lat: f.lat, lon: f.lon }, zoom: Math.max(1, Math.min(f.zoom, maxZoom())) });
    });
  });

  // Measure the box; fit once the first time it has a size.
  clientEffect(() => {
    const el = box();
    if (!el) return;
    const ro = new ResizeObserver(() => {
      size.set({ w: el.clientWidth, h: el.clientHeight });
    });
    ro.observe(el);
    // Wheel zoom (non-passive so the page does not scroll under the map).
    const onWheel = (e: WheelEvent) => {
      const v = untrack(vp);
      if (!v) return;
      e.preventDefault();
      const r = el.getBoundingClientRect();
      const dy = e.deltaMode === 1 ? e.deltaY * 16 : e.deltaY;
      setView(zoomAt(v, v.zoom - dy * 0.0025, { x: e.clientX - r.left, y: e.clientY - r.top }, maxZoom()));
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => {
      ro.disconnect();
      el.removeEventListener("wheel", onWheel);
    };
  });

  const local = (e: { clientX: number; clientY: number }): Pt => {
    const r = box()!.getBoundingClientRect();
    return { x: e.clientX - r.left, y: e.clientY - r.top };
  };
  const setView = (v: Viewport) => {
    auto.set(false);
    view.set({ center: v.center, zoom: v.zoom });
  };
  const zoomBy = (d: number) => {
    const v = untrack(vp);
    if (v) setView(zoomAt(v, v.zoom + d, undefined, maxZoom()));
  };

  // ---- background: pan, pinch, click to place
  const pointers = new Map<number, Pt>();
  let gesture: { view: Viewport; start: Pt; moved: boolean; dist?: number } | null = null;
  const mid = () => {
    const [a, b] = [...pointers.values()];
    return { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2, d: Math.hypot(a.x - b.x, a.y - b.y) };
  };
  const onDown = (e: PointerEvent) => {
    const v = untrack(vp);
    if (!v || e.button > 0) return;
    auto.set(false);
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    pointers.set(e.pointerId, local(e));
    if (pointers.size === 2) {
      const m = mid();
      gesture = { view: v, start: { x: m.x, y: m.y }, moved: true, dist: m.d };
    } else if (pointers.size === 1) gesture = { view: v, start: local(e), moved: false };
  };
  const onMove = (e: PointerEvent) => {
    if (!pointers.has(e.pointerId) || !gesture) return;
    pointers.set(e.pointerId, local(e));
    if (pointers.size >= 2 && gesture.dist) {
      const m = mid();
      const z = zoomAt(gesture.view, gesture.view.zoom + Math.log2(Math.max(1, m.d) / Math.max(1, gesture.dist)), gesture.start, maxZoom());
      setView(pan(z, m.x - gesture.start.x, m.y - gesture.start.y));
      return;
    }
    const p = local(e);
    const dx = p.x - gesture.start.x;
    const dy = p.y - gesture.start.y;
    if (!gesture.moved && Math.hypot(dx, dy) < 4) return;
    gesture.moved = true;
    setView(pan(gesture.view, dx, dy));
  };
  const onUp = (e: PointerEvent) => {
    const g = gesture;
    const p = pointers.get(e.pointerId);
    pointers.delete(e.pointerId);
    if (pointers.size === 0) gesture = null;
    else if (pointers.size === 1 && g) {
      // Pinch ended with one finger down: keep panning from here.
      const [rest] = [...pointers.values()];
      gesture = { view: untrack(vp)!, start: rest, moved: true };
    }
    if (g && !g.moved && p && props.placing) {
      const v = untrack(vp);
      if (v) props.onPlace?.(unproject(v, p));
    }
  };
  const onCancel = (e: PointerEvent) => {
    pointers.delete(e.pointerId);
    if (!pointers.size) gesture = null;
  };
  const onKey = (e: KeyboardEvent) => {
    const v = untrack(vp);
    if (!v) return;
    const step: Record<string, [number, number]> = { ArrowLeft: [PAN_STEP, 0], ArrowRight: [-PAN_STEP, 0], ArrowUp: [0, PAN_STEP], ArrowDown: [0, -PAN_STEP] };
    if (step[e.key]) {
      e.preventDefault();
      setView(pan(v, ...step[e.key]));
    } else if (e.key === "+" || e.key === "=") {
      e.preventDefault();
      zoomBy(ZOOM_STEP);
    } else if (e.key === "-" || e.key === "_") {
      e.preventDefault();
      zoomBy(-ZOOM_STEP);
    } else if (e.key === "0") {
      e.preventDefault();
      fitAll();
    }
  };

  // ---- zone handles
  const shown = (c: MapCircle): MapCircle => {
    const d = drag();
    return d && d.id === c.id ? { ...c, lat: d.lat, lon: d.lon, radius: d.radius } : c;
  };
  const startHandle = (e: PointerEvent, c: MapCircle, mode: Drag["mode"]) => {
    e.stopPropagation();
    if (e.button > 0) return;
    auto.set(false);
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    drag.set({ id: c.id, mode, start: local(e), orig: c, moved: false, lat: c.lat, lon: c.lon, radius: c.radius });
  };
  const moveHandle = (e: PointerEvent) => {
    const d = untrack(drag);
    const v = untrack(vp);
    if (!d || !v) return;
    e.stopPropagation();
    const p = local(e);
    if (!d.moved && Math.hypot(p.x - d.start.x, p.y - d.start.y) < 3) return;
    if (d.mode === "move") {
      const c = moveBy(v, d.orig, p.x - d.start.x, p.y - d.start.y);
      drag.set({ ...d, moved: true, lat: c.lat, lon: c.lon });
    } else drag.set({ ...d, moved: true, radius: radiusAt(v, d.orig, p) });
  };
  const endHandle = (e: PointerEvent) => {
    const d = untrack(drag);
    if (!d) return;
    e.stopPropagation();
    drag.set(null);
    if (d.moved) props.onChangeCircle?.(d.id, { lat: d.lat, lon: d.lon, radius: d.radius });
    else props.onSelectCircle?.(d.id);
  };
  const keyMove = (e: KeyboardEvent, c: MapCircle) => {
    const v = untrack(vp);
    const dir: Record<string, [number, number]> = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] };
    if (!v || !dir[e.key] || !c.movable) return;
    e.preventDefault();
    e.stopPropagation();
    auto.set(false);
    const k = e.shiftKey ? 50 : 10;
    const p = moveBy(v, c, dir[e.key][0] * k, dir[e.key][1] * k);
    props.onChangeCircle?.(c.id, { lat: p.lat, lon: p.lon, radius: c.radius });
  };
  const keyResize = (e: KeyboardEvent, c: MapCircle) => {
    const grow = e.key === "ArrowRight" || e.key === "ArrowUp" || e.key === "+" || e.key === "=";
    const shrink = e.key === "ArrowLeft" || e.key === "ArrowDown" || e.key === "-";
    if (!grow && !shrink) return;
    e.preventDefault();
    e.stopPropagation();
    auto.set(false);
    props.onChangeCircle?.(c.id, { lat: c.lat, lon: c.lon, radius: radiusStep(c.radius, grow) });
  };

  const tiles = computed(() => {
    const v = vp();
    const tl = props.tiles;
    return v && tl?.enabled ? visibleTiles(v, tl.url) : [];
  });
  const grid = computed(() => {
    const v = vp();
    if (!v || mercator()) return { xs: [], ys: [] };
    return gridLines(v, niceStep(100 * metresPerPx(v.origin.lat, v.zoom)));
  });
  const scale = computed(() => (vp() ? scaleBar(vp()!, 110, !!props.imperial) : null));
  const at = (lat: number, lon: number): Pt => (vp() ? project(vp()!, { lat, lon }) : { x: -9999, y: -9999 });
  const pos = (p: Pt) => ({ transform: `translate(${p.x.toFixed(1)}px, ${p.y.toFixed(1)}px)` });
  const homeKey = computed(() => props.circles.find((c) => c.tone === "home")?.id ?? null);

  return (
    <div
      ref={box}
      dir="ltr"
      role="application"
      aria-roledescription={t("map.roledescription")}
      aria-label={props.label}
      aria-description={t("map.keyboard_hint")}
      tabIndex={0}
      class={[
        "relative touch-none select-none overflow-hidden rounded-2xl border border-separator bg-surface-secondary outline-none focus-visible:ring-2 focus-visible:ring-focus",
        props.placing ? "cursor-crosshair" : "cursor-grab active:cursor-grabbing",
        props.class ?? "h-[420px]",
      ]}
      onPointerDown={onDown}
      onPointerMove={onMove}
      onPointerUp={onUp}
      onPointerCancel={onCancel}
      onKeyDown={onKey}
    >
      <div class="pointer-events-none absolute inset-0" aria-hidden="true">
        <For each={tiles()} by={(tl) => tl.key}>
          {(tl) => (
            <img
              src={tl().url}
              alt=""
              draggable={false}
              decoding="async"
              onError={(e) => {
                // A missing tile leaves a gap, not a broken-image icon.
                (e.currentTarget as HTMLImageElement).style.visibility = "hidden";
              }}
              class="absolute max-w-none"
              style={{ left: `${tl().left}px`, top: `${tl().top}px`, width: `${tl().size}px`, height: `${tl().size}px` }}
            />
          )}
        </For>
      </div>
      <svg class="pointer-events-none absolute inset-0 size-full" aria-hidden="true">
        <For each={grid().xs} by={(x) => x}>
          {(x) => <line x1={x()} x2={x()} y1={0} y2={size().h} class="stroke-separator" stroke-width={1} />}
        </For>
        <For each={grid().ys} by={(y) => y}>
          {(y) => <line y1={y()} y2={y()} x1={0} x2={size().w} class="stroke-separator" stroke-width={1} />}
        </For>
        <For each={props.circles} by={(c) => c.id}>
          {(c) => {
            const s = () => shown(c());
            return (
              <circle
                cx={at(s().lat, s().lon).x}
                cy={at(s().lat, s().lon).y}
                r={vp() ? radiusPx(vp()!, s().lat, s().radius) : 0}
                class={[
                  c().tone === "home" ? "fill-accent/15 stroke-accent" : c().tone === "passive" ? "fill-muted/10 stroke-muted" : "fill-warning/15 stroke-warning",
                ]}
                stroke-width={props.selected === c().id ? 3 : 1.5}
                stroke-dasharray={c().tone === "passive" ? "6 5" : undefined}
              />
            );
          }}
        </For>
        <For each={props.markers} by={(m) => m.id}>
          {(m) => (
            <circle
              cx={at(m().lat, m().lon).x}
              cy={at(m().lat, m().lon).y}
              r={vp() && m().accuracy ? radiusPx(vp()!, m().lat, m().accuracy!) : 0}
              class="fill-accent/10 stroke-accent/40"
              stroke-width={1}
            />
          )}
        </For>
      </svg>

      {/* Zone labels / move handles and radius handles. */}
      <For each={props.circles} by={(c) => c.id}>
        {(c) => {
          const s = () => shown(c());
          const canMove = () => !!props.edit && !!c().movable;
          return (
            <>
              <span
                aria-hidden="true"
                class={["pointer-events-none absolute start-0 top-0 size-2 -translate-x-1/2 -translate-y-1/2 rounded-full ring-2 ring-surface", c().tone === "home" ? "bg-accent" : c().tone === "passive" ? "bg-muted" : "bg-warning"]}
                style={pos(at(s().lat, s().lon))}
              />
              <button
                type="button"
                class={[
                  "absolute start-0 top-0 z-10 flex -translate-x-1/2 -translate-y-[calc(100%+5px)] items-center gap-1 whitespace-nowrap rounded-full px-2 py-0.5 text-xs font-medium shadow-sm ring-1 outline-none focus-visible:ring-2 focus-visible:ring-focus",
                  c().tone === "home" ? "bg-accent text-accent-foreground ring-accent" : "bg-surface text-foreground ring-separator",
                  canMove() ? "cursor-move" : "cursor-pointer",
                  props.selected === c().id && "ring-2 ring-focus",
                ]}
                style={pos(at(s().lat, s().lon))}
                aria-label={canMove() ? t("map.move_zone", { name: c().label }) : c().label}
                aria-pressed={props.edit ? props.selected === c().id : undefined}
                onPointerDown={(e) => {
                  if (canMove()) startHandle(e, c(), "move");
                  else e.stopPropagation();
                }}
                onPointerMove={(e) => moveHandle(e)}
                onPointerUp={(e) => {
                  if (canMove()) endHandle(e);
                  else e.stopPropagation();
                }}
                onClick={(e) => {
                  // Pointer clicks are handled on pointer up (drag vs. tap); keyboard Enter / Space lands here.
                  if (e.detail === 0) props.onSelectCircle?.(c().id);
                  else if (!canMove()) props.onSelectCircle?.(c().id);
                }}
                onKeyDown={(e) => keyMove(e, c())}
              >
                <Icon icon={c().tone === "home" ? House : MapPin} size={12} />
                {c().label}
              </button>
              {props.edit && c().resizable && (
                <button
                  type="button"
                  class="absolute start-0 top-0 z-10 size-4 -translate-x-1/2 -translate-y-1/2 cursor-ew-resize rounded-full border-2 border-surface bg-accent shadow outline-none focus-visible:ring-2 focus-visible:ring-focus"
                  style={pos(vp() ? handleAt(vp()!, s(), s().radius) : { x: -9999, y: -9999 })}
                  aria-label={t("map.resize_zone", { name: c().label, radius: distanceLabel(s().radius, "m") })}
                  onPointerDown={(e) => startHandle(e, c(), "radius")}
                  onPointerMove={(e) => moveHandle(e)}
                  onPointerUp={(e) => endHandle(e)}
                  onKeyDown={(e) => keyResize(e, c())}
                />
              )}
            </>
          );
        }}
      </For>

      {/* Home pin when there is no home circle (map cards without zones). */}
      {!homeKey() && (
        <span
          class="pointer-events-none absolute start-0 top-0 grid size-7 -translate-x-1/2 -translate-y-1/2 place-items-center rounded-full bg-accent text-accent-foreground shadow"
          style={pos(at(props.origin.lat, props.origin.lon))}
          aria-hidden="true"
        >
          <Icon icon={House} size={14} />
        </span>
      )}

      <For each={props.markers} by={(m) => m.id}>
        {(m) => (
          <button
            type="button"
            class={[
              "absolute start-0 top-0 grid size-9 -translate-x-1/2 -translate-y-1/2 place-items-center rounded-full border-2 border-surface text-xs font-semibold shadow-md outline-none focus-visible:ring-2 focus-visible:ring-focus",
              m().tone === "person" ? "bg-accent text-accent-foreground" : "bg-surface text-foreground",
              props.edit && "pointer-events-none opacity-60",
            ]}
            tabIndex={props.edit ? -1 : undefined}
            style={pos(at(m().lat, m().lon))}
            aria-label={m().detail ? t("map.marker", { name: m().label, detail: m().detail! }) : m().label}
            title={m().detail ? `${m().label} · ${m().detail}` : m().label}
            onPointerDown={(e) => e.stopPropagation()}
            onPointerUp={(e) => e.stopPropagation()}
            onClick={() => props.onSelectMarker?.(m().id)}
          >
            {m().initials}
          </button>
        )}
      </For>

      <div class="absolute end-2 top-2 flex flex-col gap-1" onPointerDown={(e) => e.stopPropagation()}>
        <Button size="sm" variant="secondary" isIconOnly aria-label={t("map.zoom_in")} onPress={() => zoomBy(ZOOM_STEP)}>
          <Icon icon={Plus} size={16} />
        </Button>
        <Button size="sm" variant="secondary" isIconOnly aria-label={t("map.zoom_out")} onPress={() => zoomBy(-ZOOM_STEP)}>
          <Icon icon={Minus} size={16} />
        </Button>
        <Button size="sm" variant="secondary" isIconOnly aria-label={t("map.fit")} onPress={fitAll}>
          <Icon icon={Maximize2} size={16} />
        </Button>
      </div>

      {scale() && (
        <div class="pointer-events-none absolute bottom-2 start-2 rounded bg-surface/85 px-1.5 py-0.5 text-[11px] tabular-nums text-foreground shadow-sm">
          <div class="h-1.5 border-x-2 border-b-2 border-foreground/70" style={{ width: `${scale()!.px.toFixed(0)}px` }} />
          <span>{distanceLabel(scale()!.value, scale()!.unit)}</span>
        </div>
      )}
      {props.tiles?.enabled && (
        <div class="absolute bottom-0 end-0 max-w-[70%] truncate rounded-ss bg-surface/85 px-1.5 py-0.5 text-[10px] text-muted" onPointerDown={(e) => e.stopPropagation()}>
          {props.tiles.url.includes("tile.openstreetmap.org") ? (
            <a href="https://www.openstreetmap.org/copyright" target="_blank" rel="noopener noreferrer" class="hover:underline">
              {props.tiles.attribution}
            </a>
          ) : (
            props.tiles.attribution
          )}
        </div>
      )}
    </div>
  );
}
