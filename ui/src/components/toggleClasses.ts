// Shared classes for `@rivetjs/ui` ToggleButtonGroup / ToggleButton chip rows (mode, preset, effect, weekday pickers).

/** Group: a wrapping row of detached chips, start-aligned (the kit group is a centered, non-wrapping inline row). */
export const CHIP_ROW = "flex flex-wrap justify-start gap-1.5";

/**
 * ToggleButton: the selected chip is filled with the accent (the look of the `primary` Button these rows used before),
 * instead of the kit's soft accent. Overrides the component's selected-state tokens, so hover / pressed keep working.
 */
export const CHIP_SOLID =
  "[--toggle-button-bg-selected:var(--accent)] [--toggle-button-bg-selected-hover:var(--accent-hover)] [--toggle-button-bg-selected-pressed:var(--accent-hover)] [--toggle-button-fg-selected:var(--accent-foreground)]";

/** First key of a ToggleButtonGroup selection (single selection), or `undefined` when empty. */
export const firstKey = (keys: Set<string | number>): string | undefined => {
  const k = keys.values().next().value;
  return k === undefined ? undefined : String(k);
};

/**
 * `computed` options for the item list of a chip row built from entity state: every state update builds a fresh array,
 * so keep the old one while the items are the same; otherwise the row re-renders and drops focus from the chip just picked.
 */
export const SAME_LIST = { equals: (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((x, i) => x === b[i]) };
