// CSS-only arc rendering (conic-gradient ring + radial mask): gauges and dials without SVG.
// Angles: 0° = top, clockwise. Arcs sweep `SWEEP` degrees starting at `START` (bottom-left to bottom-right).

export const START = 225;
export const SWEEP = 270;

export const TONE = {
  heat: "#f97316",
  cool: "#3b82f6",
  dry: "#eab308",
  fan: "#14b8a6",
  idle: "var(--color-muted)",
  track: "color-mix(in oklab, var(--color-foreground) 9%, transparent)",
  good: "var(--color-success)",
  warn: "var(--color-warning)",
  bad: "var(--color-danger)",
  accent: "var(--color-accent)",
};

export interface ArcSegment {
  /** Fractions of the sweep, 0..1. */
  from: number;
  to: number;
  color: string;
}

/** conic-gradient for segments over a track; the part outside the sweep is transparent. */
export function arcGradient(segments: ArcSegment[], track = TONE.track): string {
  const segs = segments
    .map((s) => ({
      from: Math.max(0, Math.min(1, Math.min(s.from, s.to))),
      to: Math.max(0, Math.min(1, Math.max(s.from, s.to))),
      color: s.color,
    }))
    .filter((s) => s.to > s.from)
    .sort((a, b) => a.from - b.from);
  const stops: string[] = [];
  let at = 0;
  const deg = (f: number) => `${(f * SWEEP).toFixed(2)}deg`;
  for (const s of segs) {
    if (s.from > at) stops.push(`${track} ${deg(at)} ${deg(s.from)}`);
    stops.push(`${s.color} ${deg(Math.max(at, s.from))} ${deg(s.to)}`);
    at = Math.max(at, s.to);
  }
  if (at < 1) stops.push(`${track} ${deg(at)} ${deg(1)}`);
  stops.push(`transparent ${deg(1)} 360deg`);
  return `conic-gradient(from ${START}deg, ${stops.join(", ")})`;
}

/** Ring mask: keeps `thickness` (px or %) at the outer edge. */
export function ringMask(thickness: string): string {
  return `radial-gradient(farthest-side, transparent calc(100% - ${thickness} - 0.5px), #000 calc(100% - ${thickness}))`;
}

/** Point on the arc for fraction f (0..1), `inset` in from the outer edge (CSS length): left/top for an absolutely positioned child. */
export function arcPoint(f: number, inset = "0px"): { left: string; top: string } {
  const a = ((START + Math.max(0, Math.min(1, f)) * SWEEP) * Math.PI) / 180;
  const sin = Math.sin(a).toFixed(4);
  const cos = Math.cos(a).toFixed(4);
  return {
    left: `calc(50% + ${sin} * (50% - ${inset}))`,
    top: `calc(50% - ${cos} * (50% - ${inset}))`,
  };
}

/** Fraction of the sweep for a pointer at (x, y) relative to the center; null in the bottom gap. */
export function fractionAt(dx: number, dy: number): number | null {
  let a = (Math.atan2(dx, -dy) * 180) / Math.PI; // 0 = top, clockwise
  if (a < 0) a += 360;
  let rel = a - START;
  if (rel < 0) rel += 360;
  if (rel <= SWEEP) return rel / SWEEP;
  // In the gap: snap to the nearest end.
  return rel - SWEEP < (360 - SWEEP) / 2 ? 1 : 0;
}

export const toFraction = (v: number, min: number, max: number) => (max > min ? Math.max(0, Math.min(1, (v - min) / (max - min))) : 0);

/** The ring: a full-size absolutely positioned layer. Round end caps are drawn by the caller where needed. */
export function ArcRing(props: { segments: ArcSegment[]; thickness: string; track?: string; class?: string }) {
  return (
    <div
      aria-hidden="true"
      class={["pointer-events-none absolute inset-0 rounded-full transition-[background] duration-300", props.class]}
      style={{
        background: arcGradient(props.segments, props.track),
        "-webkit-mask": ringMask(props.thickness),
        mask: ringMask(props.thickness),
      }}
    />
  );
}

/** Dot on the arc (end cap, marker). */
export function ArcDot(props: { fraction: number; inset: string; size: string; color: string; class?: string }) {
  return (
    <span
      aria-hidden="true"
      class={["pointer-events-none absolute -translate-x-1/2 -translate-y-1/2 rounded-full", props.class]}
      style={{
        ...arcPoint(props.fraction, props.inset),
        width: props.size,
        height: props.size,
        background: props.color,
      }}
    />
  );
}
