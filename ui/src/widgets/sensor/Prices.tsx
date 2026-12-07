// sensor.prices: today's (and tomorrow's, once published) electricity prices as bars, the current period
// highlighted, cheapest/priciest marked. Reads `raw_today` / `raw_tomorrow` ([{start, end, value}]) like
// Nord Pool / Tibber / Octopus style sensors.
import { computed } from "@rivetjs/reactivity";
import { entity } from "../../api/ws.ts";
import type { State } from "../../api/types.ts";
import { formatNumber, now } from "../../lib/format.ts";
import { WidgetFrame, WidgetHeader } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";

interface Slot {
  start: string;
  end?: string;
  value: number;
}

function slots(v: unknown): Slot[] {
  if (!Array.isArray(v)) return [];
  return v.filter((x): x is Slot => !!x && typeof x === "object" && typeof (x as Slot).start === "string" && typeof (x as Slot).value === "number");
}

/** A price sensor with a day profile. */
export const hasPriceProfile = (st: State | undefined) => slots(st?.attributes.raw_today).length > 0;

/** Average per hour so 15-minute markets still give 24 readable bars. */
function hourly(list: Slot[]): Slot[] {
  const by = new Map<string, { sum: number; n: number }>();
  for (const s of list) {
    const k = s.start.slice(0, 13);
    const e = by.get(k) ?? { sum: 0, n: 0 };
    e.sum += s.value;
    e.n += 1;
    by.set(k, e);
  }
  return [...by.entries()].map(([k, e]) => ({ start: list.find((s) => s.start.startsWith(k))!.start, value: e.sum / e.n }));
}

export function PriceBars(props: { entityId: string; tomorrow?: boolean }) {
  const st = entity(props.entityId);
  const unit = () => String(st()?.attributes.unit_of_measurement ?? "");
  const today = computed(() => hourly(slots(st()?.attributes.raw_today)));
  const next = computed(() => (props.tomorrow ? hourly(slots(st()?.attributes.raw_tomorrow)) : []));
  const all = computed(() => [...today(), ...next()]);
  const lo = () => Math.min(...all().map((s) => s.value));
  const hi = () => Math.max(...all().map((s) => s.value));
  const nowKey = () => new Date(now()).toISOString().slice(0, 13);
  const isNow = (s: Slot) => new Date(s.start).toISOString().slice(0, 13) === nowKey();
  const height = (v: number) => {
    const span = hi() - Math.min(0, lo());
    return span > 0 ? Math.max(4, ((v - Math.min(0, lo())) / span) * 100) : 50;
  };
  const tone = (v: number) => {
    const span = hi() - lo();
    const f = span > 0 ? (v - lo()) / span : 0.5;
    return f <= 0.25 ? "bg-success" : f >= 0.75 ? "bg-danger" : "bg-accent/60";
  };
  const hour = (s: Slot) => new Date(s.start).getHours();
  return (
    <div class="flex min-h-0 flex-1 flex-col gap-1">
      <div class="flex items-baseline justify-between text-xs text-muted">
        <span>
          Low <span class="tabular-nums text-foreground">{all().length ? formatNumber(lo(), 3) : "–"}</span> · High{" "}
          <span class="tabular-nums text-foreground">{all().length ? formatNumber(hi(), 3) : "–"}</span> {unit()}
        </span>
        {props.tomorrow && <span>{next().length ? "Today + tomorrow" : "Tomorrow after ~13:00"}</span>}
      </div>
      <div class="flex min-h-16 flex-1 items-end gap-px" role="img" aria-label={`Prices per hour, ${unit()}`}>
        {all().map((s) => (
          <div
            class={["flex-1 rounded-t-sm", tone(s.value), isNow(s) && "outline outline-2 outline-foreground"]}
            style={{ height: `${height(s.value)}%` }}
            title={`${String(hour(s)).padStart(2, "0")}:00 · ${formatNumber(s.value, 3)} ${unit()}`}
          />
        ))}
      </div>
      <div class="flex justify-between text-[10px] tabular-nums text-muted">
        <span>00</span>
        <span>06</span>
        <span>12</span>
        <span>18</span>
        <span>{next().length ? "00" : "24"}</span>
      </div>
    </div>
  );
}

export function PricesWidget(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="sensor.prices">
      <WidgetHeader entityId={props.entityId} />
      <PriceBars entityId={props.entityId} tomorrow={props.size === "large"} />
    </WidgetFrame>
  );
}
