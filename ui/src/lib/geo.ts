/**
 * Coordinates pasted as text or as a map link:
 * "56.9496, 24.1052", "56.9496 24.1052", Google Maps (`@lat,lon`, `q=lat,lon`, `ll=lat,lon`),
 * OpenStreetMap (`#map=zoom/lat/lon`, `mlat=..&mlon=..`), Apple Maps (`ll=` / `coordinate=`).
 * Returns null unless both values are present and in range.
 */
export function parseCoords(text: string): { lat: number; lon: number } | null {
  const s = text.trim();
  if (!s) return null;
  const num = "(-?\\d{1,3}(?:\\.\\d+)?)";
  const patterns = [
    new RegExp(`mlat=${num}.*?mlon=${num}`),
    new RegExp(`#map=\\d+(?:\\.\\d+)?/${num}/${num}`),
    new RegExp(`@${num},${num}`),
    new RegExp(`[?&](?:q|ll|query|coordinate|sll|daddr)=${num}(?:,|%2C)\\s*${num}`, "i"),
    new RegExp(`^${num}\\s*[,;\\s]\\s*${num}$`),
  ];
  for (const re of patterns) {
    const m = s.match(re);
    if (!m) continue;
    const lat = Number(m[1]);
    const lon = Number(m[2]);
    if (Number.isFinite(lat) && Number.isFinite(lon) && Math.abs(lat) <= 90 && Math.abs(lon) <= 180) return { lat, lon };
  }
  return null;
}

/** Browsers only expose geolocation on HTTPS (or localhost). */
export function canLocate(): boolean {
  return typeof window !== "undefined" && window.isSecureContext && "geolocation" in navigator;
}
