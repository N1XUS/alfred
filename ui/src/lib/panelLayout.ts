// The screens of a touch panel as grids of blocks (4 × 6 cells), and moving blocks about in them.
// The hub keeps and checks the same thing: crates/alfred/src/integrations/esphome/layout.rs.

export const COLUMNS = 4;
export const ROWS = 6;
export const MAX_PAGES = 3;

export type BlockKind = "tile" | "slider" | "clock" | "weather" | "days" | "curve" | "temperature" | "mic";
export type Block = { kind: BlockKind; x: number; y: number; w: number; h: number; entity?: string };
export type PanelLayout = { pages: Block[][]; rest: Block[] };
export type Place = Pick<Block, "x" | "y" | "w" | "h">;

export const needsDevice = (k: BlockKind): boolean => k === "tile" || k === "slider";

/** Whether a block can be drawn, and hit with a finger, at this size. */
export function fits(kind: BlockKind, w: number, h: number): boolean {
  if (w < 1 || h < 1 || w > COLUMNS || h > ROWS) return false;
  if (kind === "mic") return true;
  if (kind === "slider") return w >= 2 || h >= 2;
  if (kind === "curve") return w >= 3 && h >= 2;
  return w >= 2;
}

const inside = (p: Place): boolean => p.x >= 0 && p.y >= 0 && p.x + p.w <= COLUMNS && p.y + p.h <= ROWS;
const overlap = (a: Place, b: Place): boolean => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
const free = (p: Place, taken: Place[]): boolean => inside(p) && !taken.some((t) => overlap(p, t));

/** Free places for a block of this size, the nearest to `near` first (top left first without it). */
function places(size: { w: number; h: number }, taken: Place[], near?: Place): Place[] {
  const out: Place[] = [];
  for (let y = 0; y + size.h <= ROWS; y++) for (let x = 0; x + size.w <= COLUMNS; x++) out.push({ x, y, w: size.w, h: size.h });
  const far = (p: Place) => (near ? Math.abs(p.x - near.x) + Math.abs(p.y - near.y) : 0);
  return out.filter((p) => free(p, taken)).sort((a, b) => far(a) - far(b));
}

/**
 * Block `i` moved or resized to `to`; the blocks in its way trade places with it or move to the
 * nearest room. Null: they do not all fit. The order of the blocks stays.
 */
export function arrange(blocks: Block[], i: number, to: Place): Block[] | null {
  const mine = blocks[i];
  if (!mine || !inside(to) || !fits(mine.kind, to.w, to.h)) return null;
  const out = blocks.map((b) => ({ ...b }));
  Object.assign(out[i]!, to);
  const pushed = blocks.map((b, j) => (j !== i && overlap(b, to) ? j : -1)).filter((j) => j >= 0);
  if (!pushed.length) return out;

  const settle = (moving: number[], first: (b: Block) => Place | null): Block[] | null => {
    const next = out.map((b) => ({ ...b }));
    const taken: Place[] = next.filter((_, j) => !moving.includes(j));
    for (const j of moving) {
      const b = blocks[j]!;
      const want = first(b);
      const at = want && free(want, taken) ? want : places(b, taken, b)[0];
      if (!at) return null;
      Object.assign(next[j]!, { x: at.x, y: at.y });
      taken.push(next[j]!);
    }
    return next;
  };
  // Into the place just left, keeping their order among themselves.
  const trade = (b: Block): Place => ({ x: mine.x + b.x - to.x, y: mine.y + b.y - to.y, w: b.w, h: b.h });
  const bySize = (a: number, b: number) => blocks[b]!.w * blocks[b]!.h - blocks[a]!.w * blocks[a]!.h;
  const near = settle(pushed, trade) ?? settle([...pushed].sort(bySize), () => null);
  if (near) return near;
  return repack(out, i);
}

/** Every block but `i` laid out again around it, in reading order as far as that fits. */
function repack(blocks: Block[], i: number): Block[] | null {
  const out = blocks.map((b) => ({ ...b }));
  const left = blocks.map((_, j) => j).filter((j) => j !== i);
  left.sort((a, b) => blocks[a]!.y - blocks[b]!.y || blocks[a]!.x - blocks[b]!.x);
  const mask = (p: Place) => {
    let m = 0;
    for (let y = p.y; y < p.y + p.h; y++) for (let x = p.x; x < p.x + p.w; x++) m |= 1 << (y * COLUMNS + x);
    return m;
  };
  let spare = COLUMNS * ROWS - blocks.reduce((n, b) => n + b.w * b.h, 0);
  if (spare < 0) return null;
  // Fills the first empty cell with each block in turn, or leaves it empty while there are cells to spare.
  const dead = new Set<string>();
  const fill = (used: number): boolean => {
    if (!left.length) return true;
    const key = `${used} ${left.map((j) => `${blocks[j]!.w}${blocks[j]!.h}`).sort().join()}`;
    if (dead.has(key)) return false;
    let cell = 0;
    while (cell < COLUMNS * ROWS && used & (1 << cell)) cell++;
    if (cell === COLUMNS * ROWS) return false;
    const [x, y] = [cell % COLUMNS, Math.floor(cell / COLUMNS)];
    const tried = new Set<string>();
    for (let n = 0; n < left.length; n++) {
      const j = left[n]!;
      const { w, h } = blocks[j]!;
      const at = { x, y, w, h };
      if (tried.has(`${w}${h}`) || !inside(at) || used & mask(at)) continue;
      tried.add(`${w}${h}`);
      left.splice(n, 1);
      Object.assign(out[j]!, at);
      if (fill(used | mask(at))) return true;
      left.splice(n, 0, j);
    }
    if (spare > 0) {
      spare--;
      if (fill(used | (1 << cell))) return true;
      spare++;
    }
    dead.add(key);
    return false;
  };
  return fill(mask(blocks[i]!)) ? out : null;
}

/** As `arrange`; where that is not possible, one cell beside it (but not back where it was). */
export function drop(blocks: Block[], i: number, to: Place): Block[] | null {
  const mine = blocks[i];
  if (!mine) return null;
  const at = { ...to, x: Math.max(0, Math.min(COLUMNS - to.w, to.x)), y: Math.max(0, Math.min(ROWS - to.h, to.y)) };
  const exact = arrange(blocks, i, at);
  if (exact) return exact;
  for (const [dx, dy] of [[0, -1], [0, 1], [-1, 0], [1, 0], [-1, -1], [1, -1], [-1, 1], [1, 1]] as const) {
    const near = { ...at, x: at.x + dx, y: at.y + dy };
    if (near.x === mine.x && near.y === mine.y) continue;
    const r = arrange(blocks, i, near);
    if (r) return r;
  }
  return null;
}

/** Room for a new block in one of these sizes (the first that fits). */
export function room(blocks: Block[], kind: BlockKind, sizes: [number, number][]): Place | null {
  for (const [w, h] of sizes) {
    const at = fits(kind, w, h) ? places({ w, h }, blocks)[0] : undefined;
    if (at) return at;
  }
  return null;
}

/** A layout from the hub; null for anything else. */
export function readLayout(v: unknown): PanelLayout | null {
  const l = v as Partial<PanelLayout> | null | undefined;
  if (!l || typeof l !== "object" || !Array.isArray(l.pages)) return null;
  return { pages: l.pages.length ? l.pages : [[]], rest: Array.isArray(l.rest) ? l.rest : [] };
}
