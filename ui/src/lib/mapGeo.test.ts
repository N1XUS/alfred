// lib/mapGeo.ts: projections (metres ↔ pixels), tile math, zone drag / radius (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  clampRadius,
  distanceM,
  fit,
  gridLines,
  handleAt,
  localLatLon,
  localPx,
  mercatorLatLon,
  mercatorPx,
  metresPerPx,
  moveBy,
  niceStep,
  pan,
  project,
  radiusAt,
  radiusPx,
  radiusStep,
  scaleBar,
  tileUrl,
  unproject,
  visibleTiles,
  zoomAt,
  type Viewport,
} from "./mapGeo.ts";

const home = { lat: 52.37, lon: 4.89 };
const near = (a: number, b: number, eps: number, msg?: string) => assert.ok(Math.abs(a - b) <= eps, msg ?? `${a} ≉ ${b} (±${eps})`);
const view = (over: Partial<Viewport> = {}): Viewport => ({ center: home, zoom: 16, width: 800, height: 600, projection: "local", origin: home, ...over });

describe("scale", () => {
  it("metres per pixel follows Web Mercator", () => {
    near(metresPerPx(0, 0), 156543.03, 0.01);
    near(metresPerPx(60, 1), 156543.03 / 2 / 2, 0.01);
  });
  it("distance matches the hub's haversine", () => {
    near(distanceM({ lat: 52.3791, lon: 4.9003 }, { lat: 52.3731, lon: 4.8926 }), 850, 150);
  });
});

describe("local projection", () => {
  it("is metric around the origin", () => {
    const z = 16;
    const mpp = metresPerPx(home.lat, z);
    // 100 m north ≈ 100 / 111 195 degrees (mean radius): within 0.5 %.
    const p = localPx({ lat: home.lat + 100 / 111_195, lon: home.lon }, home, z);
    near(Math.abs(p.y) * mpp, 100, 0.5);
    assert.ok(p.y < 0, "north is up");
    const e = localPx({ lat: home.lat, lon: home.lon + 0.001 }, home, z);
    assert.ok(e.x > 0, "east is right");
  });
  it("round-trips", () => {
    const q = { lat: 52.38, lon: 4.91 };
    const back = localLatLon(localPx(q, home, 15.3), home, 15.3);
    near(back.lat, q.lat, 1e-9);
    near(back.lon, q.lon, 1e-9);
  });
  it("radius in pixels = metres / mpp", () => {
    const v = view();
    near(radiusPx(v, home.lat, 100), 100 / metresPerPx(home.lat, 16), 1e-9);
  });
});

describe("mercator", () => {
  it("tile 0/0/0 covers the world", () => {
    const tl = mercatorPx({ lat: 85.0511, lon: -180 }, 0);
    near(tl.x, 0, 1e-9);
    near(tl.y, 0, 0.01);
    const c = mercatorPx({ lat: 0, lon: 0 }, 0);
    near(c.x, 128, 1e-9);
    near(c.y, 128, 1e-9);
  });
  it("round-trips", () => {
    const back = mercatorLatLon(mercatorPx(home, 17), 17);
    near(back.lat, home.lat, 1e-9);
    near(back.lon, home.lon, 1e-9);
  });
  it("known tile for Amsterdam at z=12", () => {
    const p = mercatorPx(home, 12);
    assert.equal(Math.floor(p.x / 256), 2103);
    assert.equal(Math.floor(p.y / 256), 1346);
  });
});

describe("viewport", () => {
  for (const projection of ["local", "mercator"] as const) {
    it(`${projection}: center is the middle; project / unproject round-trip`, () => {
      const v = view({ projection, center: { lat: 52.371, lon: 4.892 } });
      const c = project(v, v.center);
      near(c.x, 400, 1e-6);
      near(c.y, 300, 1e-6);
      const q = unproject(v, { x: 123, y: 456 });
      const r = project(v, q);
      near(r.x, 123, 1e-6);
      near(r.y, 456, 1e-6);
    });
    it(`${projection}: pan moves content with the pointer`, () => {
      const v = view({ projection });
      const before = project(v, home);
      const after = project(pan(v, 40, -25), home);
      near(after.x - before.x, 40, 1e-6);
      near(after.y - before.y, -25, 1e-6);
    });
    it(`${projection}: zoom keeps the point under the cursor`, () => {
      const v = view({ projection });
      const at = { x: 650, y: 120 };
      const under = unproject(v, at);
      const z = zoomAt(v, 17.5, at);
      assert.equal(z.zoom, 17.5);
      const p = project(z, under);
      near(p.x, at.x, 1e-6);
      near(p.y, at.y, 1e-6);
    });
  }
  it("zoom is clamped", () => {
    assert.equal(zoomAt(view(), 99).zoom, 21);
    assert.equal(zoomAt(view(), -3).zoom, 2);
    assert.equal(zoomAt(view(), 20, undefined, 19).zoom, 19);
  });
  it("fit shows every circle", () => {
    const items = [
      { lat: home.lat, lon: home.lon, radius: 100 },
      { lat: 52.39, lon: 4.93, radius: 300 },
    ];
    const base = { width: 800, height: 600, projection: "local" as const, origin: home };
    const f = fit(items, base, 32);
    const v = { ...base, ...f };
    for (const it of items) {
      const p = project(v, it);
      const r = radiusPx(v, it.lat, it.radius);
      assert.ok(p.x - r >= 31 && p.x + r <= 769 && p.y - r >= 31 && p.y + r <= 569, JSON.stringify({ p, r }));
    }
    assert.deepEqual(fit([], base), { center: home, zoom: 16 });
  });
});

describe("tiles", () => {
  it("fills the template", () => {
    assert.equal(tileUrl("https://tile.openstreetmap.org/{z}/{x}/{y}.png", 3, 4, 5), "https://tile.openstreetmap.org/3/4/5.png");
  });
  it("none without the street map", () => {
    assert.deepEqual(visibleTiles(view(), "https://t/{z}/{x}/{y}"), []);
  });
  it("covers the viewport and nothing more", () => {
    const v = view({ projection: "mercator", zoom: 12 });
    const tiles = visibleTiles(v, "https://t/{z}/{x}/{y}");
    assert.ok(tiles.length >= 12 && tiles.length <= 20, String(tiles.length));
    for (const t of tiles) {
      assert.equal(t.size, 256);
      assert.ok(t.left < 800 && t.left + t.size > 0 && t.top < 600 && t.top + t.size > 0, t.key);
    }
    assert.ok(tiles.some((t) => t.url === "https://t/12/2103/1346"));
    // Fractional zoom: nearest whole tile zoom, scaled.
    const half = visibleTiles({ ...v, zoom: 12.4 }, "https://t/{z}/{x}/{y}");
    near(half[0].size, 256 * 2 ** 0.4, 1e-9);
    assert.ok(half.every((t) => t.key.startsWith("12/")));
  });
  it("caps the tile zoom and wraps x", () => {
    const deep = visibleTiles(view({ projection: "mercator", zoom: 21 }), "https://t/{z}/{x}/{y}");
    assert.ok(deep.every((t) => t.key.startsWith("19/")) && deep[0].size === 1024);
    const edge = visibleTiles(view({ projection: "mercator", zoom: 2, center: { lat: 0, lon: 179.9 } }), "https://t/{z}/{x}/{y}");
    assert.ok(edge.some((t) => t.url.startsWith("https://t/2/0/")), "wraps east of the antimeridian");
    assert.ok(edge.every((t) => !/\/-?\d+\/-/.test(t.url)), "no negative tile rows");
  });
});

describe("scale bar and grid", () => {
  it("1-2-5 steps", () => {
    assert.equal(niceStep(87), 50);
    assert.equal(niceStep(230), 200);
    assert.equal(niceStep(1.7), 1);
  });
  it("metric and imperial", () => {
    const v = view();
    const s = scaleBar(v, 120);
    assert.ok(s.px <= 120 && s.px > 40, String(s.px));
    near(s.px * metresPerPx(home.lat, 16), s.unit === "km" ? s.value * 1000 : s.value, 1e-6);
    assert.equal(scaleBar(view({ zoom: 8 }), 120).unit, "km");
    assert.equal(scaleBar(v, 120, true).unit, "ft");
    assert.equal(scaleBar(view({ zoom: 8 }), 120, true).unit, "mi");
  });
  it("grid passes through home", () => {
    const g = gridLines(view(), 100);
    assert.ok(g.xs.some((x) => Math.abs(x - 400) < 1e-6) && g.ys.some((y) => Math.abs(y - 300) < 1e-6));
    assert.deepEqual(gridLines(view({ projection: "mercator" }), 100), { xs: [], ys: [] });
  });
});

describe("zone editing", () => {
  it("drag moves the center by the screen offset", () => {
    const v = view();
    const z = { lat: 52.371, lon: 4.893 };
    const moved = moveBy(v, z, 50, 0);
    const d = distanceM(z, moved);
    near(d, 50 * metresPerPx(home.lat, 16), 0.5);
    assert.ok(moved.lon > z.lon && Math.abs(moved.lat - z.lat) < 1e-5);
  });
  it("radius handle round-trips and is clamped / rounded", () => {
    const v = view();
    const h = handleAt(v, home, 120);
    assert.equal(radiusAt(v, home, h), 120);
    assert.equal(radiusAt(v, home, { x: h.x + 0.01, y: h.y }), 120);
    assert.equal(radiusAt(v, home, project(v, home)), 1);
    assert.equal(clampRadius(1e9), 100_000);
    assert.equal(clampRadius(Number.NaN), 1);
  });
  it("keyboard radius steps", () => {
    assert.equal(radiusStep(100, true), 105);
    assert.equal(radiusStep(100, false), 95);
    assert.equal(radiusStep(1, false), 1);
    assert.equal(radiusStep(10, true), 11);
  });
});
