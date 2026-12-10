// Compact floating glass card of one heating room (read-only + Boost / Away chips). The 3D house shows it when a
// room is tapped; the room tiles open it in a modal.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Droplets, Sparkles, Wind, X, Zap } from "lucide";
import { fmtPower, fmtTemp, heating, type ZoneStatus } from "../../api/heating.ts";
import { entity } from "../../api/ws.ts";
import { COOL, EmitterIcons, HEAT, Pill, QuickChips, Sparkline, STATE_LABEL, stateSurface, stateText, zoneView } from "./parts.tsx";
import { Tip } from "../Tip.tsx";
import { money, timeOnly } from "../../lib/format.ts";

/** One-line "why" for a zone: its first status line, else a plan decision about it, else the next change. */
export function zoneWhy(z: ZoneStatus): string {
  if (z.status_lines.length) return z.status_lines[0];
  const d = heating()?.plan?.decisions.find((x) => x.subject === z.id || x.subject === z.name);
  if (d) return d.text;
  return z.next_change ? `Next: ${fmtTemp(z.next_change.temperature)} at ${timeOnly(z.next_change.at)}` : "";
}

export function HeatingRoomCard(props: { zoneId: string; onClose?: () => void; class?: string }) {
  const zone = computed(() => heating()?.zones.find((z) => z.id === props.zoneId) ?? null);
  return (
    <>
      {zone() ? (
        <RoomCardBody zone={zone()!} onClose={props.onClose} class={props.class} />
      ) : (
        <div class={["rounded-3xl border border-separator bg-surface/70 p-4 text-sm text-muted backdrop-blur-xl", props.class]}>{heating() ? "This room is not heated by Alfred." : "Loading…"}</div>
      )}
    </>
  );
}

function RoomCardBody(props: { zone: ZoneStatus; onClose?: () => void; class?: string }) {
  const st = computed(() => entity(props.zone.entity_id)());
  const v = computed(() => zoneView(props.zone, st()));
  const unit = computed(() => heating()?.tariff.unit ?? "€/kWh");
  const forecast = computed(() => heating()?.plan?.zones.find((z) => z.id === props.zone.id) ?? null);
  const why = computed(() => zoneWhy(props.zone));
  return (
    <article
      aria-label={`${props.zone.name} heating`}
      class={["relative flex w-full max-w-sm flex-col gap-3 overflow-hidden rounded-3xl border bg-surface/75 p-4 shadow-xl backdrop-blur-xl", stateSurface(v().state), props.class]}
    >
      <header class="flex items-start justify-between gap-3">
        <div class="min-w-0">
          <h3 class="truncate text-base font-semibold tracking-tight text-foreground">{props.zone.name}</h3>
          <p class={["text-xs font-medium", stateText(v().state)]}>{STATE_LABEL[v().state]}</p>
        </div>
        <div class="flex items-center gap-1">
          <EmitterIcons zone={props.zone} />
          {props.onClose && (
            <Tip label="Close">
              <Button isIconOnly size="sm" variant="ghost" aria-label="Close" onPress={() => props.onClose?.()}>
                <Icon icon={X} size={16} />
              </Button>
            </Tip>
          )}
        </div>
      </header>

      <div class="flex items-end justify-between gap-3">
        <p class="font-display text-5xl font-extralight leading-none tracking-tighter tabular-nums text-foreground">
          {v().felt === null ? "–" : v().felt!.toFixed(1)}
          <span class="align-top text-2xl text-muted">°</span>
        </p>
        <div class="flex flex-col items-end gap-0.5 text-right text-xs text-muted tabular-nums">
          <span>
            target <b class="font-semibold text-foreground">{fmtTemp(v().target)}</b>
          </span>
          <span>
            band {fmtTemp(props.zone.band.min)}–{fmtTemp(props.zone.band.max)}
          </span>
          {v().humidity !== null && (
            <span class="flex items-center gap-1">
              <Icon icon={Droplets} size={11} />
              {Math.round(v().humidity!)}%
            </span>
          )}
        </div>
      </div>

      <div class="flex flex-wrap items-center gap-1.5">
        <Pill icon={Zap} tone={props.zone.power_w > 0 ? (v().state === "cooling" ? "cool" : "heat") : undefined}>
          {fmtPower(props.zone.power_w, props.zone.power_measured)}
        </Pill>
        <Pill>
          today {Number(props.zone.today_kwh.toFixed(1))} kWh · {money(props.zone.today_cost, unit())}
        </Pill>
        {v().windowOpen && (
          <Pill icon={Wind} tone="cool">
            window open
          </Pill>
        )}
      </div>

      {forecast() && forecast()!.operative.length > 1 && (
        <div>
          <p class="mb-0.5 text-[11px] text-muted">next 24 h</p>
          <Sparkline values={forecast()!.operative} color={v().state === "cooling" ? COOL : HEAT} label={`${props.zone.name} temperature forecast`} />
        </div>
      )}

      {why() && (
        <p class="flex items-start gap-2 text-sm leading-snug text-foreground/85">
          <Icon icon={Sparkles} size={14} class="mt-0.5 shrink-0 text-accent" />
          <span>{why()}</span>
        </p>
      )}

      <QuickChips entityId={props.zone.entity_id} />
    </article>
  );
}
