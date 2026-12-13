// "Find place" in the zone editor (docs/map.md): coordinates or a map link pasted as text → a point, offline.
// - Coordinates: `44.71, 26.08`, `44.71 26.08`, `44,71 26,08` (decimal commas when unambiguous), `44.71N 26.08E`,
//   `N 44.71 E 26.08`, `44°42'36"N 26°04'48"E`, `44°42.6'N, 26°4.8'E`, `44 42 36 N 26 4 48 E`.
// - Links: Google Maps (`!3d…!4d…`, `/@lat,lon,zoomz`, `q=` / `query=` / `ll=` / `center=` / `daddr=` / `destination=`,
//   `/place/<coords>/`), OpenStreetMap (`mlat` + `mlon`, `#map=z/lat/lon`), Apple Maps (`ll=`, `q=`, `sll=`,
//   `coordinate=`), Bing (`cp=lat~lon`), `geo:lat,lon` URIs.
// - Short links (maps.app.goo.gl, goo.gl, osm.org/go, …) cannot be expanded offline: reported as such (never fetched).

export type PlaceParse =
  | { kind: "point"; lat: number; lon: number; zoom: number }
  /** A short link: open it, then copy the full URL or the coordinates. */
  | { kind: "short_link" }
  /** A map link without coordinates in it (e.g. a place name only). */
  | { kind: "link_no_coords" }
  /** Numbers found but not a valid latitude / longitude. */
  | { kind: "out_of_range" }
  | { kind: "none" };

/** Zoom used when the input carries none (street level). */
export const DEFAULT_ZOOM = 16;

const SHORT_HOSTS = ["goo.gl", "maps.app.goo.gl", "app.goo.gl", "g.co", "bit.ly", "tinyurl.com", "t.co", "apple.co", "maps.apple", "osm.org", "her.is", "waze.to"];

type Pair = { lat: number; lon: number } | "range" | null;

function point(p: Pair, zoom?: number): PlaceParse | null {
  if (p === "range") return { kind: "out_of_range" };
  if (!p) return null;
  const z = zoom !== undefined && Number.isFinite(zoom) && zoom >= 1 && zoom <= 22 ? zoom : DEFAULT_ZOOM;
  return { kind: "point", lat: p.lat, lon: p.lon, zoom: z };
}

function inRange(lat: number, lon: number): Pair {
  if (!Number.isFinite(lat) || !Number.isFinite(lon)) return null;
  if (Math.abs(lat) > 90 || Math.abs(lon) > 180) return "range";
  return { lat, lon };
}

const NUM = String.raw`[-+−]?\d+(?:\.\d+)?`;
const NUM_COMMA = String.raw`[-+−]?\d+,\d+`;

const num = (s: string) => Number(s.replace("−", "-").replace(",", "."));

/** Two plain decimal numbers (no letters / degree marks). */
function plainPair(s: string): Pair {
  const t = s.trim().replace(/^[([{]\s*/, "").replace(/\s*[)\]}]$/, "");
  // Dot decimals: separated by a comma, semicolon, slash or spaces.
  let m = new RegExp(String.raw`^(${NUM})\s*(?:[,;/]|\s)\s*(${NUM})$`).exec(t);
  // Decimal commas: separated by spaces, a semicolon, or a comma + space ("44,71, 26,08"). "44,71,26,08" is ambiguous.
  m ??= new RegExp(String.raw`^(${NUM_COMMA})\s*(?:;|,\s|\s)\s*(${NUM_COMMA})$`).exec(t);
  if (!m) return null;
  return inRange(num(m[1]), num(m[2]));
}

interface Coord {
  value: number;
  hemi?: string;
}

/** Degrees [minutes [seconds]] with optional N/S/E/W, two of them. `marks`: the input uses ° ' ". */
function dmsPair(s: string): Pair {
  const t = s
    .toUpperCase()
    .replace(/[′’‘`´]/g, "'")
    .replace(/[″”“]|''/g, '"')
    .replace(/[º˚]/g, "°")
    .replace(/−/g, "-")
    .trim();
  if (!/[NSEW°'"]/.test(t)) return null;
  const marks = t.includes("°");
  const n = String.raw`(\d+(?:[.,]\d+)?)`;
  // With degree marks minutes / seconds need their marks; without (letters only) they may be space-separated.
  const body = marks ? String.raw`(-?)${n}\s*°\s*(?:${n}\s*'\s*(?:${n}\s*"\s*)?)?` : String.raw`(-?)${n}(?:\s+${n}(?:\s+${n})?)?\s*`;
  const prefix = /^[NSEW]/.test(t);
  const one = prefix ? String.raw`([NSEW])\s*${body}` : String.raw`${body}\s*([NSEW])?`;
  const re = new RegExp(String.raw`^\s*${one}\s*[,;/]?\s*${one}\s*$`);
  const m = re.exec(t);
  if (!m) return null;
  const parse = (g: string[]): Coord | null => {
    const [hemiA, sign, d, mi, se, hemiB] = prefix ? [g[0], g[1], g[2], g[3], g[4], undefined] : [undefined, g[0], g[1], g[2], g[3], g[4]];
    const deg = num(d);
    const min = mi ? num(mi) : 0;
    const sec = se ? num(se) : 0;
    if (min >= 60 || sec >= 60) return null;
    // Minutes / seconds only after whole degrees (44.5°30' is not a thing).
    if ((mi && !Number.isInteger(deg)) || (se && !Number.isInteger(min))) return null;
    const v = deg + min / 60 + sec / 3600;
    return { value: sign === "-" ? -v : v, hemi: hemiA ?? hemiB };
  };
  const size = 5;
  const a = parse(m.slice(1, 1 + size));
  const b = parse(m.slice(1 + size, 1 + 2 * size));
  if (!a || !b) return null;
  const isLat = (c: Coord) => c.hemi === "N" || c.hemi === "S";
  const isLon = (c: Coord) => c.hemi === "E" || c.hemi === "W";
  const signed = (c: Coord) => (c.hemi === "S" || c.hemi === "W" ? -Math.abs(c.value) : c.value);
  let lat: Coord;
  let lon: Coord;
  if (isLon(a) && !isLon(b)) [lat, lon] = [b, a];
  else [lat, lon] = [a, b];
  if (isLon(lat) || isLat(lon)) return null;
  return inRange(signed(lat), signed(lon));
}

/** Free text (no link) as a coordinate pair. */
function textPair(s: string): Pair {
  return plainPair(s) ?? dmsPair(s);
}

function decode(s: string): string {
  try {
    return decodeURIComponent(s.replace(/\+/g, " "));
  } catch {
    return s.replace(/\+/g, " ");
  }
}

/** A parameter value like `44.71,26.08`, `44.71~26.08` (Bing) or `44.71,26.08(Label)`. */
function paramPair(v: string): Pair {
  const t = v.replace(/\(.*\)\s*$/, "").replace("~", ",").trim();
  if (!t) return null;
  return textPair(t);
}

function hostOf(u: URL): string {
  return u.hostname.toLowerCase().replace(/^www\./, "");
}

function isShort(u: URL): boolean {
  const h = hostOf(u);
  if (h.endsWith(".page.link")) return true;
  if ((h === "openstreetmap.org" || h === "osm.org") && u.pathname.startsWith("/go/")) return true;
  if (h === "osm.org") return u.pathname.startsWith("/go/");
  if (h === "maps.apple") return true;
  return SHORT_HOSTS.includes(h);
}

function isMapHost(u: URL): boolean {
  const h = hostOf(u);
  return /(^|\.)google\.[a-z.]+$/.test(h) || h === "maps.apple.com" || h === "openstreetmap.org" || h === "osm.org" || h === "bing.com" || h.endsWith("openstreetmap.org");
}

function geoUri(s: string): PlaceParse | null {
  const m = /^geo:([^?;]*)([^?]*)(?:\?(.*))?$/i.exec(s.trim());
  if (!m) return null;
  const coords = m[1].split(",").slice(0, 2).join(",");
  const params = new URLSearchParams(m[3] ?? "");
  const z = params.get("z");
  const zoom = z ? Number(z) : undefined;
  const main = paramPair(decode(coords));
  // geo:0,0?q=lat,lon(Label): the query holds the point.
  const q = params.get("q");
  if ((main === null || (main !== "range" && main.lat === 0 && main.lon === 0)) && q) {
    const p = paramPair(q);
    if (p) return point(p, zoom);
  }
  return point(main, zoom) ?? { kind: "none" };
}

function linkPoint(u: URL): PlaceParse | null {
  const full = decode(u.href);
  const params = u.searchParams;
  const zParam = params.get("z") ?? params.get("zoom");
  const zoomQ = zParam ? Number(zParam) : undefined;
  // OpenStreetMap marker.
  const mlat = params.get("mlat");
  const mlon = params.get("mlon");
  if (mlat && mlon) {
    const p = inRange(Number(mlat), Number(mlon));
    const hashZoom = /map=(\d+(?:\.\d+)?)\//.exec(u.hash);
    return point(p, hashZoom ? Number(hashZoom[1]) : zoomQ);
  }
  // Google place pin in the data parameter (more exact than the view center).
  const pin = /!3d(-?\d+(?:\.\d+)?)!4d(-?\d+(?:\.\d+)?)/.exec(full);
  const at = /@(-?\d+(?:\.\d+)?),(-?\d+(?:\.\d+)?)(?:,(\d+(?:\.\d+)?)z)?/.exec(decode(u.pathname));
  const atZoom = at?.[3] ? Number(at[3]) : undefined;
  if (pin) return point(inRange(Number(pin[1]), Number(pin[2])), atZoom ?? zoomQ);
  for (const k of ["q", "query", "ll", "sll", "center", "coordinate", "daddr", "destination", "cp"]) {
    const v = params.get(k);
    if (!v) continue;
    const p = paramPair(v);
    if (p) return point(p, zoomQ ?? atZoom);
  }
  if (at) return point(inRange(Number(at[1]), Number(at[2])), atZoom);
  // OpenStreetMap view: #map=zoom/lat/lon.
  const hash = /map=(\d+(?:\.\d+)?)\/(-?\d+(?:\.\d+)?)\/(-?\d+(?:\.\d+)?)/.exec(u.hash);
  if (hash) return point(inRange(Number(hash[2]), Number(hash[3])), Number(hash[1]));
  // Google /place/<coords>/ or /search/<coords>, /dir//<coords>.
  for (const seg of u.pathname.split("/")) {
    const s = decode(seg).trim();
    if (!s || !/\d/.test(s)) continue;
    const p = textPair(s);
    if (p) return point(p, zoomQ);
  }
  return null;
}

/** Parse pasted text (coordinates or a map link). */
export function parsePlace(input: string): PlaceParse {
  const s = input.trim();
  if (!s) return { kind: "none" };
  if (/^geo:/i.test(s)) return geoUri(s) ?? { kind: "none" };
  const looksLink = /^https?:\/\//i.test(s) || /^([a-z0-9-]+\.)+[a-z]{2,}\/\S*$/i.test(s);
  if (looksLink) {
    let u: URL;
    try {
      u = new URL(/^https?:\/\//i.test(s) ? s : `https://${s}`);
    } catch {
      return { kind: "none" };
    }
    const p = linkPoint(u);
    if (p) return p;
    if (isShort(u)) return { kind: "short_link" };
    return isMapHost(u) ? { kind: "link_no_coords" } : { kind: "none" };
  }
  return point(textPair(s)) ?? { kind: "none" };
}

/** Rounded for display / storage (6 decimals ≈ 0.1 m). */
export function formatLatLon(lat: number, lon: number): string {
  return `${lat.toFixed(6)}, ${lon.toFixed(6)}`;
}
