// i18n: strict
// Opening links that come from data (hub answers, devices, integrations, notifications): http(s) only. Pure parts unit-tested in links.test.ts.

/** The link when it is an absolute http(s) URL with a host, else null (`javascript:`, `data:`, `file:`, relative, …). */
export function webUrl(u: unknown): string | null {
  if (typeof u !== "string" || !u.trim()) return null;
  try {
    const p = new URL(u.trim());
    return (p.protocol === "http:" || p.protocol === "https:") && p.hostname ? p.href : null;
  } catch {
    return null;
  }
}

/** Open a data-derived link in a new tab (no opener, no referrer); anything but http(s) is ignored. Returns whether it opened. */
export function openExternal(u: unknown): boolean {
  const url = webUrl(u);
  if (!url) return false;
  window.open(url, "_blank", "noopener,noreferrer");
  return true;
}
