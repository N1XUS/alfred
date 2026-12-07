// Shared heating glance pieces: the live zone view (climate.heating_<zone> merged over GET /api/heating), state
// tones, emitter icons, the 24 h sparkline, tariff / mode chips and the only two quick actions (Boost, Away/Home).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { Button } from "@rivetjs/ui/button";
import { AirVent, BrickWall, CalendarRange, Fan, Grid3x3, Heater, House, LogOut, Power, Rocket, Sun, Waves } from "lucide";
import { heating, heatingCall, MODE_LABEL, type EmitterKind, type SystemMode, type TariffLevel, type ZoneState, type ZoneStatus } from "../../api/heating.ts";
import type { State } from "../../api/types.ts";
import type { IconData } from "../../lib/icons.ts";
import { TONE } from "../../widgets/arc.tsx";

// Heat / cool hues follow the climate widgets (widgets/arc.tsx TONE) so every thermostat view matches.
export const HEAT = TONE.heat;
export const COOL = TONE.cool;

// ---------- live zone view ----------

export interface ZoneView {
  felt: number | null;
  target: number;
  action: string;
  state: ZoneState;
  reason: string;
  windowOpen: boolean;
  next: { at: string; temperature: number } | null;
  humidity: number | null;
  off: boolean;
}

const numOr = (v: unknown, d: number | null): number | null => (typeof v === "number" && Number.isFinite(v) ? v : d);

/** Merge the live climate entity over the status snapshot of one zone. */
export function zoneView(z: ZoneStatus, st: State | undefined): ZoneView {
  const a = st?.attributes ?? {};
  const next = a.next_target as { at: string; temperature: number } | null | undefined;
  const action = String(a.hvac_action ?? z.hvac_action);
  const windowOpen = typeof a.window_open === "boolean" ? a.window_open : z.window_open;
  const off = st ? st.state === "off" : z.state === "off";
  // The snapshot state wins for away; live values decide heating / cooling / window.
  const state: ZoneState = off
    ? "off"
    : windowOpen
      ? "window"
      : action === "heating"
        ? "heating"
        : action === "cooling"
          ? "cooling"
          : z.state === "away"
            ? "away"
            : z.state === "heating" || z.state === "cooling"
              ? "idle"
              : z.state;
  return {
    felt: numOr(a.current_temperature, z.operative),
    target: numOr(a.temperature, z.target) ?? z.target,
    action,
    state,
    reason: String(a.heating_reason ?? z.reason),
    windowOpen,
    next: next === undefined ? z.next_change : next,
    humidity: numOr(a.current_humidity, z.humidity),
    off,
  };
}

// ---------- tones ----------

export const STATE_LABEL: Record<ZoneState, string> = {
  heating: "Heating",
  cooling: "Cooling",
  idle: "Comfortable",
  window: "Window open",
  away: "Away",
  off: "Off",
};

/** Glass tile surface per state (glow layers live in styles.css: `.heat-glow`, `.cool-glow`). */
export function stateSurface(s: ZoneState): string {
  switch (s) {
    case "heating":
      return "heat-glow border-orange-400/30";
    case "cooling":
      return "cool-glow border-sky-400/30";
    case "window":
      return "border-sky-400/25 bg-sky-500/[0.06]";
    case "away":
    case "off":
      return "border-separator opacity-80";
    default:
      return "border-separator";
  }
}

export function stateText(s: ZoneState): string {
  return s === "heating" ? "text-orange-500 dark:text-orange-300" : s === "cooling" || s === "window" ? "text-sky-600 dark:text-sky-300" : "text-muted";
}

// ---------- emitters ----------

export const EMITTER_ICON: Record<EmitterKind, IconData> = {
  trv: Heater,
  radiator: Heater,
  underfloor: Waves,
  electric_screed: Grid3x3,
  electric_mat: Grid3x3,
  ir_panel: Sun,
  convector: Fan,
  air_conditioner: AirVent,
  wall_heating: BrickWall,
};

export const EMITTER_LABEL: Record<EmitterKind, string> = {
  trv: "Radiator valve",
  radiator: "Radiator",
  underfloor: "Underfloor",
  electric_screed: "Electric floor",
  electric_mat: "Floor mat",
  ir_panel: "IR panel",
  convector: "Convector",
  air_conditioner: "Air conditioner",
  wall_heating: "Wall heating",
};

/** One icon per emitter kind of the zone; lit while any emitter of that kind runs. */
export function EmitterIcons(props: { zone: ZoneStatus; size?: number }) {
  const kinds = computed(() => {
    const m = new Map<EmitterKind, { on: boolean; cool: boolean; names: string[] }>();
    for (const e of props.zone.emitters) {
      const k = m.get(e.kind) ?? { on: false, cool: false, names: [] };
      k.on ||= e.on;
      k.cool ||= e.on && e.kind === "air_conditioner" && props.zone.state === "cooling";
      k.names.push(e.name);
      m.set(e.kind, k);
    }
    return [...m.entries()].map(([kind, v]) => ({ kind, ...v }));
  });
  return (
    <span class="flex items-center gap-1">
      {kinds().map((k) => (
        <span
          title={`${k.names.join(", ")}: ${k.on ? "on" : "off"}`}
          class={[
            "flex size-6 items-center justify-center rounded-full transition-colors",
            k.on
              ? k.cool
                ? "bg-sky-400/15 text-sky-500 shadow-[0_0_12px_rgb(56_189_248/0.45)] dark:text-sky-300"
                : "bg-orange-400/15 text-orange-500 shadow-[0_0_12px_rgb(251_146_60/0.5)] dark:text-orange-300"
              : "text-muted/60",
          ]}
        >
          <Icon icon={EMITTER_ICON[k.kind]} size={props.size ?? 14} title={EMITTER_LABEL[k.kind]} />
        </span>
      ))}
    </span>
  );
}

// ---------- sparkline ----------

const SW = 120;
const SH = 32;

/**
 * Tiny chart: a line of `values` over heating-on bars (`bars`, 0..1). With `step`, the line is drawn as steps
 * (prices). `faint` = a second, faint step line (e.g. price behind planned power).
 */
export function Sparkline(props: {
  values: (number | null)[];
  bars?: number[];
  faint?: number[];
  color?: string;
  barColor?: string;
  class?: string;
  label: string;
}) {
  const geo = computed(() => {
    const vals = props.values.filter((v): v is number => v !== null && Number.isFinite(v));
    const lo = vals.length ? Math.min(...vals) : 0;
    const hi = vals.length ? Math.max(...vals) : 1;
    const span = Math.max(0.5, hi - lo);
    const n = Math.max(props.values.length, props.bars?.length ?? 0, 2);
    const x = (i: number) => (i / (n - 1)) * SW;
    const y = (v: number) => 3 + (1 - (v - lo) / span) * (SH - 8);
    let d = "";
    let pen = false;
    props.values.forEach((v, i) => {
      if (v === null || !Number.isFinite(v)) {
        pen = false;
        return;
      }
      d += `${pen ? "L" : "M"}${x(i).toFixed(1)},${y(v).toFixed(1)}`;
      pen = true;
    });
    const f = props.faint ?? [];
    const flo = f.length ? Math.min(...f) : 0;
    const fhi = f.length ? Math.max(...f) : 1;
    const fy = (v: number) => 4 + (1 - (v - flo) / Math.max(0.0001, fhi - flo)) * (SH - 10);
    let fd = "";
    f.forEach((v, i) => {
      fd += i ? ` H${x(i).toFixed(1)} V${fy(v).toFixed(1)}` : `M0,${fy(v).toFixed(1)}`;
    });
    if (f.length) fd += ` H${SW}`;
    const bw = SW / n;
    const bars = (props.bars ?? []).map((b, i) => ({ i, x: i * bw, w: Math.max(0.5, bw - 0.6), h: Math.max(0, Math.min(1, b)) * (SH - 2) }));
    return { d, fd, bars };
  });
  return (
    <svg viewBox={`0 0 ${SW} ${SH}`} preserveAspectRatio="none" class={["h-8 w-full overflow-visible", props.class]} role="img" aria-label={props.label}>
      {geo().bars.map((b) => (b.h > 0 ? <rect x={b.x} y={SH - b.h} width={b.w} height={b.h} rx="0.8" fill={props.barColor ?? HEAT} opacity="0.28" /> : null))}
      {geo().fd && (
        <path d={geo().fd} fill="none" stroke="currentColor" class="text-muted/50" stroke-width="1" stroke-dasharray="2 2" vector-effect="non-scaling-stroke" />
      )}
      <path
        d={geo().d}
        fill="none"
        stroke={props.color ?? "currentColor"}
        stroke-width="1.6"
        stroke-linejoin="round"
        stroke-linecap="round"
        vector-effect="non-scaling-stroke"
      />
    </svg>
  );
}

// ---------- chips ----------

export function Pill(props: { icon?: IconData; tone?: "heat" | "cool" | "good" | "warn" | "accent"; children?: Content; title?: string; class?: string }) {
  return (
    <span
      title={props.title}
      class={[
        "inline-flex items-center gap-1.5 whitespace-nowrap rounded-full border px-2.5 py-1 text-xs font-medium backdrop-blur",
        props.tone === "heat"
          ? "border-orange-400/30 bg-orange-400/10 text-orange-600 dark:text-orange-300"
          : props.tone === "cool"
            ? "border-sky-400/30 bg-sky-400/10 text-sky-700 dark:text-sky-300"
            : props.tone === "good"
              ? "border-success/30 bg-success-soft text-success-soft-foreground"
              : props.tone === "warn"
                ? "border-warning/40 bg-warning-soft text-warning-soft-foreground"
                : props.tone === "accent"
                  ? "border-accent/30 bg-accent/10 text-accent"
                  : "border-separator bg-surface/60 text-muted",
        props.class,
      ]}
    >
      {props.icon && <Icon icon={props.icon} size={12} />}
      {props.children}
    </span>
  );
}

const MODE_ICON: Record<SystemMode, IconData> = { home: House, away: LogOut, vacation: CalendarRange, off: Power };

export function ModeChip(props: { mode: SystemMode }) {
  return (
    <Pill icon={MODE_ICON[props.mode]} tone={props.mode === "home" ? "accent" : undefined}>
      {MODE_LABEL[props.mode]}
    </Pill>
  );
}

export function TariffChip(props: { level: TariffLevel; price: string }) {
  return (
    <Pill tone={props.level === "cheap" ? "good" : props.level === "expensive" ? "warn" : undefined} title="Current electricity tariff">
      <span class="capitalize">{props.level}</span>
      <span class="tabular-nums opacity-80">{props.price}</span>
    </Pill>
  );
}

/** The only controls of the heating UI: Boost 60 min and Away / Home. */
export function QuickChips(props: { entityId?: string; class?: string }) {
  const busy = signal<"" | "boost" | "mode">("");
  const mode = computed(() => heating()?.mode ?? "home");
  const run = async (k: "boost" | "mode") => {
    busy.set(k);
    if (k === "boost") await heatingCall("boost", props.entityId ? { entity_id: props.entityId, minutes: 60 } : { minutes: 60 });
    else await heatingCall("set_mode", { mode: mode() === "home" ? "away" : "home" });
    busy.set("");
  };
  return (
    <div class={["flex flex-wrap items-center gap-2", props.class]}>
      <Button size="sm" variant="secondary" class="rounded-full" isPending={busy() === "boost"} onPress={() => void run("boost")}>
        <Icon icon={Rocket} size={14} class="text-orange-500" />
        Boost 60 min
      </Button>
      <Button size="sm" variant="secondary" class="rounded-full" isPending={busy() === "mode"} onPress={() => void run("mode")}>
        <Icon icon={mode() === "home" ? LogOut : House} size={14} />
        {mode() === "home" ? "Away" : "Home"}
      </Button>
    </div>
  );
}
