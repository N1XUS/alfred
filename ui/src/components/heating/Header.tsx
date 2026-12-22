// i18n: strict
// Floating glass header of the house heating: total power, today's cost vs the naive baseline, tariff, mode, heat
// source state (buffer charge, burner starts today), the one-line "why" and the quick chips. The 3D home shows it at the top; the Heating page and the
// dashboard card reuse it.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { Cylinder, Flame, PiggyBank, Repeat, Sparkles, Zap } from "lucide";
import { fmtPower, heating, heatingError, type SourceStatus } from "../../api/heating.ts";
import { HEAT, ModeChip, Pill, QuickChips, Sparkline, TariffChip } from "./parts.tsx";
import { formatNumber, money } from "../../lib/format.ts";
import { hubText, t } from "../../lib/i18n.ts";

/** "Boiler · stage 2/3 · 64% · 48° flow" */
function sourceLine(s: SourceStatus): string {
  const bits = [s.name];
  if (!s.on) bits.push(t("energy.heating.source.idle"));
  else {
    if (s.stages > 1) bits.push(t("energy.heating.source.stage", { on: s.stages_on, total: s.stages }));
    if (s.modulation !== null) bits.push(`${formatNumber(s.modulation, 0)}%`);
    if (s.flow_temp !== null) bits.push(t("energy.heating.source.flow", { temp: formatNumber(s.flow_temp, 0) }));
  }
  return bits.join(" · ");
}

function NotConfigured(props: { class?: string }) {
  return (
    <div class={["flex items-center gap-3 rounded-2xl border border-dashed border-separator bg-surface/60 p-4 text-sm text-muted backdrop-blur", props.class]}>
      <Icon icon={Sparkles} size={18} class="shrink-0 text-accent" />
      <span>
        {t("energy.heating.setup.not_set_up")} <span class="font-medium text-foreground">{t("energy.heating.setup.ask")}</span> {t("energy.heating.setup.maps")}
      </span>
    </div>
  );
}

export function HeatingHeader(props: { class?: string; compact?: boolean }) {
  const s = computed(() => heating());
  const unit = computed(() => s()?.tariff.unit ?? "€/kWh");
  const plan = computed(() => s()?.plan ?? null);
  return (
    <>
      {!s() ? (
        heatingError() ? (
          <div class={["h-24 rounded-3xl border border-separator bg-surface/60", props.class]}>
            <p class="p-4 text-sm text-danger">{heatingError()}</p>
          </div>
        ) : (
          <Skeleton class={["h-24 rounded-3xl", props.class].filter(Boolean).join(" ")} aria-busy="true" />
        )
      ) : !s()!.configured ? (
        <NotConfigured class={props.class} />
      ) : (
        <section
          aria-label={t("energy.heating.summary")}
          class={[
            "relative flex flex-col gap-3 overflow-hidden rounded-3xl border border-white/10 bg-surface/70 p-4 shadow-lg backdrop-blur-xl sm:p-5",
            s()!.power_w > 0 && "heat-glow-soft",
            props.class,
          ]}
        >
          <div class="flex flex-wrap items-start justify-between gap-x-6 gap-y-3">
            <div class="flex items-baseline gap-5">
              <div>
                <p class="text-[11px] font-medium uppercase tracking-wider text-muted">{t("energy.heating.now")}</p>
                <p class="font-display flex items-baseline gap-1 text-3xl font-light tabular-nums tracking-tight text-foreground sm:text-4xl">
                  <Icon icon={Zap} size={20} class={s()!.power_w > 0 ? "self-center text-orange-400" : "self-center text-muted"} />
                  {fmtPower(s()!.power_w, s()!.power_measured)}
                </p>
              </div>
              <div>
                <p class="text-[11px] font-medium uppercase tracking-wider text-muted">{t("common.time.today")}</p>
                <p class="font-display text-xl font-light tabular-nums text-foreground sm:text-2xl">
                  {money(s()!.today.cost, unit())}
                  <span class="ms-1.5 text-sm text-muted">{`${formatNumber(s()!.today.kwh, 1)} kWh`}</span>
                </p>
              </div>
            </div>
            <div class="flex flex-wrap items-center gap-1.5">
              {s()!.today.saved > 0.005 && (
                <Pill icon={PiggyBank} tone="good" title={t("energy.heating.baseline", { amount: money(s()!.today.baseline_cost, unit()) })}>
                  {t("energy.heating.saved_today", { amount: money(s()!.today.saved, unit()) })}
                </Pill>
              )}
              <TariffChip level={s()!.tariff.level} price={`${money(s()!.tariff.price, unit())}/kWh`} />
              <ModeChip mode={s()!.effective_mode} />
            </div>
          </div>

          {s()!.headline && (
            <p class="flex items-start gap-2 text-sm leading-snug text-foreground/85">
              <Icon icon={Sparkles} size={14} class="mt-0.5 shrink-0 text-accent" />
              <span>{hubText(s()!, "headline")}</span>
            </p>
          )}

          {!props.compact && plan() && plan()!.heat_kw.length > 1 && (
            <div class="flex items-center gap-3">
              <span class="shrink-0 text-[11px] text-muted">{t("energy.heating.next_24h")}</span>
              <Sparkline
                values={plan()!.heat_kw}
                bars={plan()!.heat_kw.map((v) => v / Math.max(0.1, ...plan()!.heat_kw))}
                faint={plan()!.price}
                color={HEAT}
                class="h-7"
                label={t("energy.heating.plan_chart")}
              />
            </div>
          )}

          <div class="flex flex-wrap items-center justify-between gap-2">
            <div class="flex flex-wrap gap-1.5">
              {s()!.sources.map((src) => (
                <Pill icon={Flame} tone={src.on ? "heat" : undefined} title={fmtPower(src.power_w, src.power_measured)}>
                  {sourceLine(src)}
                </Pill>
              ))}
              {s()!.buffer && (
                <Pill
                  icon={Cylinder}
                  tone={s()!.buffer!.sensor_failed ? "warn" : s()!.buffer!.charging ? "heat" : undefined}
                  title={
                    s()!.buffer!.top === null
                      ? t("energy.heating.buffer.top_unavailable")
                      : s()!.buffer!.bottom !== null
                        ? t("energy.heating.buffer.top_bottom", { top: formatNumber(s()!.buffer!.top!, 0), bottom: formatNumber(s()!.buffer!.bottom!, 0) })
                        : t("energy.heating.buffer.top", { top: formatNumber(s()!.buffer!.top!, 0) })
                  }
                >
                  {s()!.buffer!.name} {s()!.buffer!.charge_pct === null ? "–" : `${formatNumber(s()!.buffer!.charge_pct!, 0)}%`}
                  {s()!.buffer!.kwh !== null && ` · ${formatNumber(s()!.buffer!.kwh!, 0)} kWh`}
                  {s()!.buffer!.charging && ` · ${t("energy.heating.buffer.charging")}`}
                </Pill>
              )}
              {(s()!.starts_today ?? 0) > 0 && (
                <Pill icon={Repeat} title={t("energy.heating.starts_hint")}>
                  {t("energy.heating.starts_today", { n: s()!.starts_today })}
                </Pill>
              )}
            </div>
            <QuickChips />
          </div>
        </section>
      )}
    </>
  );
}
