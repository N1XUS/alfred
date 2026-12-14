// i18n: strict
// Waiting for the hub to restart (backup restore): it must go down first, then come back. Pure: unit-tested.

/** State of one wait; `restartDone` updates it with each poll of `/api/health`. */
export interface RestartWatch {
  /** When the restart was requested (ms since epoch). */
  since: number;
  /** A request failed since then: the old process is gone. */
  wentDown: boolean;
}

/**
 * Feed one poll (`health` null: the request failed); true once a new hub process is up: a request failed earlier and this one answered, or the
 * hub reports an uptime shorter than the time since the request (it restarted between two polls).
 */
export function restartDone(w: RestartWatch, health: { uptime_s?: number } | null, now: number): boolean {
  if (!health) {
    w.wentDown = true;
    return false;
  }
  if (w.wentDown) return true;
  return health.uptime_s !== undefined && health.uptime_s * 1000 < now - w.since;
}
