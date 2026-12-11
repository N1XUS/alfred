// Map math for the Map panel and the zone editor (docs/map.md). Pure functions, no DOM.
//
// Two projections share one zoom scale (Web Mercator's: 256 px tiles, metres per pixel = 2πR·cos(lat) / (256·2^z)):
// - "local": equirectangular around an origin (home). Default; no tiles, nothing leaves the browser.
// - "mercator": Web Mercator, used for everything while street-map tiles are on (tiles line up).
// Screen point of p = projected(p) − projected(center) + size / 2.

export interface LatLon {
  lat: number;
  lon: number;
}
export interface Pt {
  x: number;
  y: number;
}
export type Projection = "local" | "mercator";

export interface Viewport {
  center: LatLon;
  zoom: number;
  width: number;
  height: number;
  projection: Projection;
  /** Local projection origin (home). */
  origin: LatLon;
}

/** WGS84 equatorial radius (Web Mercator). */
const R_MERC = 6378137;
/** Mean Earth radius: distances (same as the hub's `zone::distance_m`). */
const R_MEAN = 6371000;
export const TILE = 256;
export const MIN_ZOOM = 2;
export const MAX_ZOOM = 21;
/** Highest tile zoom requested (OpenStreetMap serves up to 19); beyond it tiles are scaled. */
export const MAX_TILE_ZOOM = 19;
const MERC_LAT = 85.05112878;
const rad = (d: number) => (d * Math.PI) / 180;
const deg = (r: number) => (r * 180) / Math.PI;
const clampLat = (lat: number) => Math.max(-MERC_LAT, Math.min(MERC_LAT, lat));

export function clampZoom(z: number, max = MAX_ZOOM): number {
  return Math.max(MIN_ZOOM, Math.min(max, z));
}

/** Great-circle distance in metres. */
export function distanceM(a: LatLon, b: LatLon): number {
  const dp = rad(b.lat - a.lat);
  const dl = rad(b.lon - a.lon);
  const h = Math.sin(dp / 2) ** 2 + Math.cos(rad(a.lat)) * Math.cos(rad(b.lat)) * Math.sin(dl / 2) ** 2;
  return 2 * R_MEAN * Math.asin(Math.min(1, Math.sqrt(h)));
}

/** Ground metres per screen pixel at `lat` and zoom `z`. */
export function metresPerPx(lat: number, z: number): number {
  return (2 * Math.PI * R_MERC * Math.cos(rad(clampLat(lat)))) / (TILE * 2 ** z);
}

/** Web Mercator world pixel at zoom `z` (0,0 = top-left of tile 0/0/0). */
export function mercatorPx(p: LatLon, z: number): Pt {
  const size = TILE * 2 ** z;
  const s = Math.sin(rad(clampLat(p.lat)));
  return { x: ((p.lon + 180) / 360) * size, y: (0.5 - Math.log((1 + s) / (1 - s)) / (4 * Math.PI)) * size };
}

export function mercatorLatLon(pt: Pt, z: number): LatLon {
  const size = TILE * 2 ** z;
  const lon = (pt.x / size) * 360 - 180;
  const n = Math.PI - (2 * Math.PI * pt.y) / size;
  return { lat: deg(Math.atan(Math.sinh(n))), lon };
}

/** Local equirectangular pixel (east = +x, north = −y) around `origin`, same scale as Mercator at the origin. */
export function localPx(p: LatLon, origin: LatLon, z: number): Pt {
  const mpp = metresPerPx(origin.lat, z);
  const k = (Math.PI * R_MERC) / 180;
  return { x: ((p.lon - origin.lon) * k * Math.cos(rad(origin.lat))) / mpp, y: (-(p.lat - origin.lat) * k) / mpp };
}

export function localLatLon(pt: Pt, origin: LatLon, z: number): LatLon {
  const mpp = metresPerPx(origin.lat, z);
  const k = (Math.PI * R_MERC) / 180;
  const c = Math.cos(rad(origin.lat));
  return { lat: origin.lat - (pt.y * mpp) / k, lon: origin.lon + (pt.x * mpp) / (k * c) };
}

function world(v: Viewport, p: LatLon): Pt {
  return v.projection === "mercator" ? mercatorPx(p, v.zoom) : localPx(p, v.origin, v.zoom);
}

function unworld(v: Viewport, pt: Pt): LatLon {
  return v.projection === "mercator" ? mercatorLatLon(pt, v.zoom) : localLatLon(pt, v.origin, v.zoom);
}

/** Screen pixel of a coordinate. */
export function project(v: Viewport, p: LatLon): Pt {
  const a = world(v, p);
  const c = world(v, v.center);
  return { x: a.x - c.x + v.width / 2, y: a.y - c.y + v.height / 2 };
}

/** Coordinate under a screen pixel. */
export function unproject(v: Viewport, pt: Pt): LatLon {
  const c = world(v, v.center);
  return unworld(v, { x: pt.x - v.width / 2 + c.x, y: pt.y - v.height / 2 + c.y });
}

/** Radius in screen pixels of `metres` around `lat`. */
export function radiusPx(v: Viewport, lat: number, metres: number): number {
  return metres / metresPerPx(v.projection === "mercator" ? lat : v.origin.lat, v.zoom);
}

/** Drag the map by a screen offset (content follows the pointer). */
export function pan(v: Viewport, dx: number, dy: number): Viewport {
  return { ...v, center: unproject(v, { x: v.width / 2 - dx, y: v.height / 2 - dy }) };
}

/** Zoom to `zoom` keeping the coordinate under screen point `at` (default: the middle) in place. */
export function zoomAt(v: Viewport, zoom: number, at?: Pt, max = MAX_ZOOM): Viewport {
  const z = clampZoom(zoom, max);
  const pt = at ?? { x: v.width / 2, y: v.height / 2 };
  const anchor = unproject(v, pt);
  const next = { ...v, zoom: z };
  const moved = project(next, anchor);
  return pan(next, pt.x - moved.x, pt.y - moved.y);
}

/** Center + zoom showing every circle (center ± radius) with `pad` pixels to spare. */
export function fit(
  items: { lat: number; lon: number; radius?: number }[],
  base: Omit<Viewport, "center" | "zoom">,
  pad = 32,
  max = 18,
): { center: LatLon; zoom: number } {
  if (!items.length) return { center: base.origin, zoom: 16 };
  let s = Infinity;
  let n = -Infinity;
  let w = Infinity;
  let e = -Infinity;
  for (const it of items) {
    const r = it.radius ?? 0;
    const dLat = r / 111_320;
    const dLon = r / (111_320 * Math.max(0.01, Math.cos(rad(it.lat))));
    s = Math.min(s, it.lat - dLat);
    n = Math.max(n, it.lat + dLat);
    w = Math.min(w, it.lon - dLon);
    e = Math.max(e, it.lon + dLon);
  }
  const center = { lat: (s + n) / 2, lon: (w + e) / 2 };
  const z0 = 0;
  const v0: Viewport = { ...base, center, zoom: z0 };
  const a = project(v0, { lat: n, lon: w });
  const b = project(v0, { lat: s, lon: e });
  const spanX = Math.abs(b.x - a.x);
  const spanY = Math.abs(b.y - a.y);
  const availX = Math.max(1, base.width - 2 * pad);
  const availY = Math.max(1, base.height - 2 * pad);
  const zx = spanX > 0 ? Math.log2(availX / spanX) : max;
  const zy = spanY > 0 ? Math.log2(availY / spanY) : max;
  return { center, zoom: clampZoom(Math.min(zx, zy, max)) };
}

// ------------------------------------------------------------------ tiles

export interface TileRef {
  key: string;
  url: string;
  /** Screen position and size (px). */
  left: number;
  top: number;
  size: number;
}

/** `{z}/{x}/{y}` (and `{s}` → a) filled in. */
export function tileUrl(template: string, z: number, x: number, y: number): string {
  return template.replace("{z}", String(z)).replace("{x}", String(x)).replace("{y}", String(y)).replace("{s}", "a");
}

/**
 * Tiles covering the viewport at the nearest whole zoom (scaled to the fractional zoom). Only what is on screen:
 * no prefetching (OpenStreetMap tile usage policy). x wraps around the antimeridian; rows outside the world are skipped.
 */
export function visibleTiles(v: Viewport, template: string): TileRef[] {
  if (v.projection !== "mercator" || v.width <= 0 || v.height <= 0) return [];
  const tz = Math.max(0, Math.min(MAX_TILE_ZOOM, Math.round(v.zoom)));
  const scale = 2 ** (v.zoom - tz);
  const size = TILE * scale;
  const c = mercatorPx(v.center, tz);
  // World px (at tz) of the screen's top-left corner.
  const ox = c.x - v.width / 2 / scale;
  const oy = c.y - v.height / 2 / scale;
  const x0 = Math.floor(ox / TILE);
  const y0 = Math.floor(oy / TILE);
  const x1 = Math.floor((ox + v.width / scale) / TILE);
  const y1 = Math.floor((oy + v.height / scale) / TILE);
  const n = 2 ** tz;
  const out: TileRef[] = [];
  for (let ty = Math.max(0, y0); ty <= Math.min(n - 1, y1); ty++) {
    for (let tx = x0; tx <= x1; tx++) {
      const wx = ((tx % n) + n) % n;
      out.push({
        key: `${tz}/${tx}/${ty}`,
        url: tileUrl(template, tz, wx, ty),
        left: (tx * TILE - ox) * scale,
        top: (ty * TILE - oy) * scale,
        size,
      });
    }
  }
  return out;
}

// ------------------------------------------------------------------ scale bar, grid

/** Largest 1-2-5 step ≤ `x`. */
export function niceStep(x: number): number {
  if (!(x > 0)) return 1;
  const p = 10 ** Math.floor(Math.log10(x));
  const f = x / p;
  return (f >= 5 ? 5 : f >= 2 ? 2 : 1) * p;
}

const FOOT = 0.3048;
const MILE = 1609.344;

/** Scale bar of at most `maxPx`: its length in px and a round distance (`unit` m / km, or ft / mi). */
export function scaleBar(v: Viewport, maxPx: number, imperial = false): { px: number; value: number; unit: "m" | "km" | "ft" | "mi" } {
  const mpp = metresPerPx(v.projection === "mercator" ? v.center.lat : v.origin.lat, v.zoom);
  const maxM = maxPx * mpp;
  if (imperial) {
    const ft = maxM / FOOT;
    if (ft < 5280) {
      const step = niceStep(ft);
      return { px: (step * FOOT) / mpp, value: step, unit: "ft" };
    }
    const step = niceStep(maxM / MILE);
    return { px: (step * MILE) / mpp, value: step, unit: "mi" };
  }
  const step = niceStep(maxM);
  return step >= 1000 ? { px: step / mpp, value: step / 1000, unit: "km" } : { px: step / mpp, value: step, unit: "m" };
}

/** Grid lines (screen px) every `stepM` metres from the origin (local projection only); capped to `limit` per axis. */
export function gridLines(v: Viewport, stepM: number, limit = 60): { xs: number[]; ys: number[] } {
  if (v.projection !== "local" || !(stepM > 0)) return { xs: [], ys: [] };
  const stepPx = stepM / metresPerPx(v.origin.lat, v.zoom);
  if (stepPx < 4) return { xs: [], ys: [] };
  const o = project(v, v.origin);
  const xs: number[] = [];
  const ys: number[] = [];
  for (let k = Math.ceil(-o.x / stepPx); k * stepPx + o.x <= v.width && xs.length < limit; k++) xs.push(o.x + k * stepPx);
  for (let k = Math.ceil(-o.y / stepPx); k * stepPx + o.y <= v.height && ys.length < limit; k++) ys.push(o.y + k * stepPx);
  return { xs, ys };
}

// ------------------------------------------------------------------ zone editing

export const MIN_RADIUS = 1;
export const MAX_RADIUS = 100_000;

/** Zone center after dragging it by a screen offset. */
export function moveBy(v: Viewport, center: LatLon, dx: number, dy: number): LatLon {
  const p = project(v, center);
  return roundCoord(unproject(v, { x: p.x + dx, y: p.y + dy }));
}

/** Radius (whole metres, within bounds) when the edge handle sits at screen point `pt`. */
export function radiusAt(v: Viewport, center: LatLon, pt: Pt): number {
  return clampRadius(distanceM(center, unproject(v, pt)));
}

export function clampRadius(m: number): number {
  if (!Number.isFinite(m)) return MIN_RADIUS;
  return Math.max(MIN_RADIUS, Math.min(MAX_RADIUS, Math.round(m)));
}

/** Screen point of the radius handle: due east of the center. */
export function handleAt(v: Viewport, center: LatLon, radius: number): Pt {
  const c = project(v, center);
  return { x: c.x + radiusPx(v, center.lat, radius), y: c.y };
}

/** 6 decimals ≈ 0.1 m: enough, and keeps stored values short. */
export function roundCoord(p: LatLon): LatLon {
  return { lat: Math.round(p.lat * 1e6) / 1e6, lon: Math.round(p.lon * 1e6) / 1e6 };
}

/** Keyboard step for a radius: 5 % (at least 1 m). */
export function radiusStep(radius: number, grow: boolean): number {
  const d = Math.max(1, Math.round(radius * 0.05));
  return clampRadius(radius + (grow ? d : -d));
}
