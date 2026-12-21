// i18n: strict
// Waiting for the hub to restart (backup restore): it must go down first, then come back. Pure: unit-tested.

/** State of one wait; `restartDone` updates it with each poll of `/api/health`. */
export interface RestartWatch {
  /** When the restart was requested (ms since epoch). */
  since: number;
  /** A request failed since then: the old process is gone. */
  wentDown: boolean;
  /** `boot_id` of the process before the restart (read before the request, else from the first answer). */
  boot?: string;
}

/**
 * Feed one poll (`health` null: the request failed); true once a new hub process is up: a request failed earlier and this one answered, the
 * hub's `boot_id` changed, or (signed in) it reports an uptime shorter than the time since the request (it restarted between two polls).
 */
export function restartDone(w: RestartWatch, health: { uptime_s?: number; boot_id?: string } | null, now: number): boolean {
  if (!health) {
    w.wentDown = true;
    return false;
  }
  if (w.wentDown) return true;
  if (health.boot_id) {
    if (w.boot && w.boot !== health.boot_id) return true;
    w.boot ??= health.boot_id;
  }
  return health.uptime_s !== undefined && health.uptime_s * 1000 < now - w.since;
}
