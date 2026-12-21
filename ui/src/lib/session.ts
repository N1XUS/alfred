// i18n: strict
// Ending the hub session on sign-out. Pure: unit-tested in session.test.ts.

/**
 * Revoke the session on the hub, retrying once. True when it ended (or the hub already rejects the token: 401);
 * false when the hub could not be told, so the session may still be valid there.
 */
export async function endHubSession(revoke: () => Promise<unknown>, tries = 2): Promise<boolean> {
  for (let i = 0; i < tries; i++) {
    try {
      await revoke();
      return true;
    } catch (err) {
      if ((err as { status?: number } | null)?.status === 401) return true;
    }
  }
  return false;
}
