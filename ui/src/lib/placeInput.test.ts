// lib/placeInput.ts: pasted coordinates and map links → a point, offline (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { DEFAULT_ZOOM, parsePlace, type PlaceParse } from "./placeInput.ts";

function at(input: string): { lat: number; lon: number; zoom: number } {
  const r = parsePlace(input);
  assert.equal(r.kind, "point", `${input} → ${JSON.stringify(r)}`);
  const p = r as Extract<PlaceParse, { kind: "point" }>;
  return { lat: Math.round(p.lat * 1e6) / 1e6, lon: Math.round(p.lon * 1e6) / 1e6, zoom: p.zoom };
}

const kind = (input: string) => parsePlace(input).kind;

describe("coordinates", () => {
  it("decimal pairs with common separators", () => {
    for (const s of ["44.71, 26.08", "44.71,26.08", "44.71 26.08", "  44.71   26.08 ", "44.71;26.08", "(44.71, 26.08)", "[44.71, 26.08]", "44.71/26.08"]) {
      const p = at(s);
      assert.deepEqual([p.lat, p.lon], [44.71, 26.08], s);
      assert.equal(p.zoom, DEFAULT_ZOOM);
    }
  });
  it("signs and integers", () => {
    assert.deepEqual(at("-33.8688, 151.2093"), { lat: -33.8688, lon: 151.2093, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("40.7128 -74.006"), { lat: 40.7128, lon: -74.006, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("+45, −73"), { lat: 45, lon: -73, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("0, 0"), { lat: 0, lon: 0, zoom: DEFAULT_ZOOM });
  });
  it("decimal commas where unambiguous", () => {
    for (const s of ["44,71 26,08", "44,71; 26,08", "44,71, 26,08", "44,71 ; 26,08"]) {
      const p = at(s);
      assert.deepEqual([p.lat, p.lon], [44.71, 26.08], s);
    }
    assert.equal(kind("44,71,26,08"), "none", "ambiguous");
  });
  it("hemisphere letters", () => {
    assert.deepEqual(at("44.71N 26.08E"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("44.71 N, 26.08 W"), { lat: 44.71, lon: -26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("N 44.71 E 26.08"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("S33.8688 E151.2093"), { lat: -33.8688, lon: 151.2093, zoom: DEFAULT_ZOOM });
    // Longitude first, named: swapped into place.
    assert.deepEqual(at("26.08E 44.71N"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("44.71n 26.08e"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.equal(kind("44.71N 26.08N"), "none", "two latitudes");
  });
  it("degrees, minutes, seconds", () => {
    assert.deepEqual(at(`44°42'36"N 26°04'48"E`), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at(`44°42'36.0"N+26°04'48.0"E`.replace("+", " ")), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at(`44° 42′ 36″ N, 26° 4′ 48″ E`), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at(`40°26'46"S 79°58'56"W`), at("-40.446111, -79.982222"));
    assert.deepEqual(at(`44°42.6'N 26°4.8'E`), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at(`N 44°42'36" E 26°4'48"`), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("44 42 36 N 26 4 48 E"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at(`44°N 26°E`), { lat: 44, lon: 26, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at(`44,5°N 26,25°E`), { lat: 44.5, lon: 26.25, zoom: DEFAULT_ZOOM });
    assert.equal(kind(`44°72'00"N 26°04'48"E`), "none", "minutes ≥ 60");
    assert.equal(kind(`44°42'61"N 26°04'48"E`), "none", "seconds ≥ 60");
  });
  it("invalid ranges are reported, not clamped", () => {
    assert.equal(kind("91, 26"), "out_of_range");
    assert.equal(kind("-90.5 0"), "out_of_range");
    assert.equal(kind("44.71, 181"), "out_of_range");
    assert.equal(kind(`95°N 26°E`), "out_of_range");
    assert.equal(kind("44.71N 190E"), "out_of_range");
    assert.deepEqual(at("90, 180"), { lat: 90, lon: 180, zoom: DEFAULT_ZOOM });
  });
  it("not coordinates", () => {
    for (const s of ["", "   ", "Bucharest", "44.71", "1 2 3", "44.71, 26.08, 12", "abc 44.71 26.08", "Str. Victoriei 12"]) assert.equal(kind(s), "none", s);
  });
});

describe("map links", () => {
  it("Google Maps", () => {
    assert.deepEqual(at("https://www.google.com/maps/@44.4267674,26.1025384,15z"), { lat: 44.426767, lon: 26.102538, zoom: 15 });
    assert.deepEqual(at("https://www.google.com/maps/@44.4267674,26.1025384,15.5z?entry=ttu"), { lat: 44.426767, lon: 26.102538, zoom: 15.5 });
    // The place pin (!3d!4d) wins over the view center (@).
    const pin = at("https://www.google.com/maps/place/Pia%C8%9Ba+Unirii/@44.4270,26.1000,17z/data=!3m1!4b1!4m6!3m5!1s0x0:0x0!8m2!3d44.4268!4d26.1025!16s%2Fm%2F0abc");
    assert.deepEqual(pin, { lat: 44.4268, lon: 26.1025, zoom: 17 });
    assert.deepEqual(at("https://maps.google.com/?q=44.71,26.08"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("https://www.google.com/maps/search/?api=1&query=44.71%2C26.08"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("https://maps.google.com/maps?ll=44.71,26.08&z=12"), { lat: 44.71, lon: 26.08, zoom: 12 });
    assert.deepEqual(at("https://www.google.com/maps/dir/?api=1&destination=44.71,26.08"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at(`https://www.google.com/maps/place/44%C2%B042'36.0%22N+26%C2%B004'48.0%22E/`), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("https://www.google.com/maps/search/44.71,+26.08"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("google.com/maps/@44.71,26.08,10z"), { lat: 44.71, lon: 26.08, zoom: 10 });
    assert.equal(kind("https://www.google.com/maps/place/Eiffel+Tower"), "link_no_coords");
  });
  it("OpenStreetMap", () => {
    assert.deepEqual(at("https://www.openstreetmap.org/#map=17/44.42677/26.10254"), { lat: 44.42677, lon: 26.10254, zoom: 17 });
    assert.deepEqual(at("https://www.openstreetmap.org/?mlat=44.71&mlon=26.08#map=15/44.70/26.07"), { lat: 44.71, lon: 26.08, zoom: 15 });
    assert.deepEqual(at("https://www.openstreetmap.org/?mlat=44.71&mlon=26.08"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("https://www.openstreetmap.org/node/123#map=19/-33.85/151.21&layers=N"), { lat: -33.85, lon: 151.21, zoom: 19 });
    assert.equal(kind("https://www.openstreetmap.org/?mlat=95&mlon=26"), "out_of_range");
  });
  it("Apple Maps and Bing", () => {
    assert.deepEqual(at("https://maps.apple.com/?ll=44.71,26.08&q=Dropped%20Pin&z=14"), { lat: 44.71, lon: 26.08, zoom: 14 });
    assert.deepEqual(at("https://maps.apple.com/?q=44.71,26.08"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("https://maps.apple.com/?address=X&coordinate=44.71,26.08"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("https://www.bing.com/maps?cp=44.71~26.08&lvl=11"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.equal(kind("https://maps.apple.com/?q=Coffee"), "link_no_coords");
  });
  it("geo: URIs", () => {
    assert.deepEqual(at("geo:44.71,26.08"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("geo:44.71,26.08,120;u=35"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("geo:44.71,26.08?z=13"), { lat: 44.71, lon: 26.08, zoom: 13 });
    assert.deepEqual(at("geo:0,0?q=44.71,26.08(Office)"), { lat: 44.71, lon: 26.08, zoom: DEFAULT_ZOOM });
    assert.deepEqual(at("GEO:-33.85,151.21"), { lat: -33.85, lon: 151.21, zoom: DEFAULT_ZOOM });
    assert.equal(kind("geo:91,26"), "out_of_range");
    assert.equal(kind("geo:abc"), "none");
  });
  it("short links are recognised, never resolved", () => {
    for (const s of ["https://maps.app.goo.gl/AbCdEf123", "https://goo.gl/maps/xyz", "maps.app.goo.gl/AbC", "https://osm.org/go/0J0kf83sQ--", "https://www.openstreetmap.org/go/0J0kf83sQ--", "https://maps.apple/p/abc", "https://example.page.link/x"])
      assert.equal(kind(s), "short_link", s);
  });
  it("other links and silly input", () => {
    assert.equal(kind("https://example.com/hello"), "none");
    assert.equal(kind("https://example.com/44.71,26.08"), "point", "coordinates in any path still count");
    assert.equal(kind("https://"), "none");
    assert.equal(kind("https://www.google.com/maps/@44.71,26.08,99z"), "point");
    assert.equal(at("https://www.google.com/maps/@44.71,26.08,99z").zoom, DEFAULT_ZOOM, "silly zoom ignored");
  });
});
