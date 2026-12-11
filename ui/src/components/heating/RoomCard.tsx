// i18n: strict
// Compact floating glass card of one heating room (read-only + Boost / Away chips). The 3D house shows it when a
// room is tapped; the room tiles open it in a modal.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Droplets, Sparkles, Wind, X, Zap } from "lucide";
import { fmtPower, fmtTemp, heating, type ZoneStatus } from "../../api/heating.ts";
import { entity } from "../../api/ws.ts";
import { COOL, EmitterIcons, HEAT, Pill, QuickChips, Sparkline, stateLabel, stateSurface, stateText, zoneView } from "./parts.tsx";
import { Tip } from "../Tip.tsx";
import { formatNumber, money, timeOnly } from "../../lib/format.ts";
import { hubText, t, type HubI18n } from "../../lib/i18n.ts";

/** One-line "why" for a zone: its first status line, else a plan decision about it, else the next change. */
function zoneWhy(z: ZoneStatus): string {
  if (z.status_lines.length) {
    const line: { text: string; i18n?: HubI18n | null } = { text: z.status_lines[0], i18n: z.status_i18n?.[0] };
    return hubText(line, "text");
  }
  const d = heating()?.plan?.decisions.find((x) => x.subject === z.id || x.subject === z.name);
  if (d) return hubText(d, "text");
  return z.next_change ? t("energy.heating.room.next", { temp: fmtTemp(z.next_change.temperature), time: timeOnly(z.next_change.at) }) : "";
}

export function HeatingRoomCard(props: { zoneId: string; onClose?: () => void; class?: string }) {
  const zone = computed(() => heating()?.zones.find((z) => z.id === props.zoneId) ?? null);
  return (
    <>
      {zone() ? (
        <RoomCardBody zone={zone()!} onClose={props.onClose} class={props.class} />
      ) : (
        <div class={["rounded-3xl border border-separator bg-surface/70 p-4 text-sm text-muted backdrop-blur-xl", props.class]}>{heating() ? t("energy.heating.room.not_heated") : t("common.status.loading")}</div>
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
      aria-label={t("energy.heating.room.aria", { name: props.zone.name })}
      class={["relative flex w-full max-w-sm flex-col gap-3 overflow-hidden rounded-3xl border bg-surface/75 p-4 shadow-xl backdrop-blur-xl", stateSurface(v().state), props.class]}
    >
      <header class="flex items-start justify-between gap-3">
        <div class="min-w-0">
          <h3 class="truncate text-base font-semibold tracking-tight text-foreground">{props.zone.name}</h3>
          <p class={["text-xs font-medium", stateText(v().state)]}>{stateLabel(v().state)}</p>
        </div>
        <div class="flex items-center gap-1">
          <EmitterIcons zone={props.zone} />
          {props.onClose && (
            <Tip label={t("common.action.close")}>
              <Button isIconOnly size="sm" variant="ghost" aria-label={t("common.action.close")} onPress={() => props.onClose?.()}>
                <Icon icon={X} size={16} />
              </Button>
            </Tip>
          )}
        </div>
      </header>

      <div class="flex items-end justify-between gap-3">
        <p class="font-display text-5xl font-extralight leading-none tracking-tighter tabular-nums text-foreground">
          {v().felt === null ? "–" : formatNumber(v().felt!, 1)}
          <span class="align-top text-2xl text-muted">°</span>
        </p>
        <div class="flex flex-col items-end gap-0.5 text-end text-xs text-muted tabular-nums">
          <span>
            {t("energy.heating.room.target")} <b class="font-semibold text-foreground">{fmtTemp(v().target)}</b>
          </span>
          <span>
            {t("energy.heating.room.band", { min: fmtTemp(props.zone.band.min), max: fmtTemp(props.zone.band.max) })}
          </span>
          {v().humidity !== null && (
            <span class="flex items-center gap-1">
              <Icon icon={Droplets} size={11} />
              {formatNumber(v().humidity!, 0)}%
            </span>
          )}
        </div>
      </div>

      <div class="flex flex-wrap items-center gap-1.5">
        <Pill icon={Zap} tone={props.zone.power_w > 0 ? (v().state === "cooling" ? "cool" : "heat") : undefined}>
          {fmtPower(props.zone.power_w, props.zone.power_measured)}
        </Pill>
        <Pill>
          {t("energy.heating.room.today", { kwh: formatNumber(props.zone.today_kwh, 1), cost: money(props.zone.today_cost, unit()) })}
        </Pill>
        {v().windowOpen && (
          <Pill icon={Wind} tone="cool">
            {t("energy.heating.room.window_open")}
          </Pill>
        )}
      </div>

      {forecast() && forecast()!.operative.length > 1 && (
        <div>
          <p class="mb-0.5 text-[11px] text-muted">{t("energy.heating.next_24h")}</p>
          <Sparkline values={forecast()!.operative} color={v().state === "cooling" ? COOL : HEAT} label={t("energy.heating.room.forecast", { name: props.zone.name })} />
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
