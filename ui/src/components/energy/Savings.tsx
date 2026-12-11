// i18n: strict
// Energy page panel: what Alfred saved (heating against a plain thermostat, car charged in the cheapest
// hours, watering skipped for rain …) per week / 30 days / year, and tips for saving more with an
// estimate per month. Energy wasted (heating with a window open, devices on in an empty house …) is
// listed under the savings; waste that repeats becomes a tip whose one tap adds a rule. A tip is one tap (a service call) or a request handed to Alfred in chat.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { BarChart } from "@rivetjs/ui/chart";
import { Segment } from "@rivetjs/ui/segment";
import { toast } from "@rivetjs/ui/toast";
import { Car, Droplets, Flame, Lightbulb, Moon, PiggyBank, Plug, Sparkles, Sprout, ThermometerSun, Wind, X } from "lucide";
import { api } from "../../api/client.ts";
import { analyzeSavings, dismissTip, getSavings, type SavedAmount, type SavingsPeriod, type SavingsReport, type SavingsTip } from "../../api/savings.ts";
import { attempt, isAdmin } from "../../api/store.ts";
import { ask } from "../../lib/chat.ts";
import { formatCalendarDate, formatNumber, money } from "../../lib/format.ts";
import { hubText, t } from "../../lib/i18n.ts";
import type { IconData } from "../../lib/icons.ts";
import { navigate } from "../../router.ts";
import { Panel, SectionTitle } from "../common.tsx";
import { Tip } from "../Tip.tsx";


const domainIcon = (d: string): IconData => (d === "heating" ? Flame : d === "ev" ? Car : d === "irrigation" ? Droplets : d === "mower" ? Sprout : Sparkles);

const wasteIcon = (k: string): IconData =>
  k === "window" ? Wind : k === "overshoot" ? ThermometerSun : k === "away_heat" ? Flame : k === "away_device" ? Plug : k === "night_light" ? Moon : Lightbulb;

/** "45 min", "3.5 h". */
function span(from: string, to: string): string {
  const min = Math.max(0, Math.round((Date.parse(to) - Date.parse(from)) / 60_000));
  return min < 60 ? t("energy.unit.minutes", { n: formatNumber(min, 0) }) : t("energy.unit.hours", { n: formatNumber(min / 60, min < 600 ? 1 : 0) });
}

const amount = (a: SavedAmount) => (a.money ? money(a.value, a.unit) : `${formatNumber(a.value, 0)} ${a.unit}`);

/** "12 Jan" for a `YYYY-MM-DD` day (a calendar date: no zone shift). */
function shortDate(iso: string): string {
  const [y, m, d] = iso.split("-").map(Number);
  return formatCalendarDate(new Date(y, m - 1, d), { day: "numeric", month: "short" });
}

/** "Jan 26" for a `YYYY-MM` month. */
function shortMonth(ym: string): string {
  const [y, m] = ym.split("-").map(Number);
  return formatCalendarDate(new Date(y, m - 1, 1), { month: "short", year: "2-digit" });
}

export function Savings() {
  const picked = signal<string | null>("week");
  const period = (): SavingsPeriod => (picked() === "month" || picked() === "year" ? (picked() as SavingsPeriod) : "week");
  const report = signal<SavingsReport | null>(null);
  const failed = signal(false);
  const load = async () => {
    try {
      report.set(await getSavings(period()));
      failed.set(false);
    } catch {
      failed.set(true);
    }
  };
  clientEffect(() => {
    period();
    void load();
    const id = setInterval(() => void load(), 10 * 60_000);
    return () => clearInterval(id);
  });

  // Days for week / 30 days, months for a year.
  const bars = computed(() => {
    const r = report();
    if (!r) return [];
    if (r.period !== "year") return r.days.map((d) => ({ label: shortDate(d.date), saved: d.money }));
    const byMonth = new Map<string, number>();
    for (const d of r.days) byMonth.set(d.date.slice(0, 7), (byMonth.get(d.date.slice(0, 7)) ?? 0) + d.money);
    return [...byMonth].map(([k, v]) => ({ label: shortMonth(k), saved: Math.round(v * 100) / 100 }));
  });
  const others = computed(() => (report()?.saved ?? []).filter((a) => !a.money && a.value >= 0.5));
  const partial = computed(() => {
    const r = report();
    return r && r.days_tracked > 0 && r.days_tracked < r.days.length && r.tracked_since ? t("energy.savings.tracking_since", { date: shortDate(r.tracked_since) }) : "";
  });

  const act = async (tip: SavingsTip) => {
    if (tip.action.ask) {
      navigate("/");
      void ask(hubText(tip.action, "ask"));
      return;
    }
    if (!tip.action.service) return;
    const [domain, service] = tip.action.service.split(".");
    await attempt(async () => {
      await api.callService(domain, service, tip.action.data ?? {});
      window.dispatchEvent(new CustomEvent(`alfred:${domain}`));
      toast.success(t("energy.savings.tip_done", { title: hubText(tip, "title") }));
      await load();
    }, t("energy.savings.tip_failed", { title: hubText(tip, "title") }));
  };
  const analyzing = signal(false);
  const runAi = async () => {
    await attempt(
      async () => {
        await analyzeSavings();
        await load();
        toast.success(t("energy.savings.ai_done"), { description: t("energy.savings.ai_done_hint") });
      },
      t("energy.savings.ai_failed"),
      undefined,
      analyzing,
    );
  };
  const hide = async (tip: SavingsTip) => {
    await attempt(async () => {
      await dismissTip(tip.id);
      report.update((r) => (r ? { ...r, tips: r.tips.filter((x) => x.id !== tip.id) } : r));
    }, t("energy.savings.hide_failed"));
  };

  return (
    <Show when={!failed()}>
      <Panel>
        <SectionTitle
          title={t("energy.savings.title")}
          icon={PiggyBank}
          actions={
            <Segment aria-label={t("energy.savings.period")} size="sm" selectedKey={picked}>
              <Segment.Item id="week">{t("energy.range.week")}</Segment.Item>
              <Segment.Item id="month">{t("energy.savings.days_30")}</Segment.Item>
              <Segment.Item id="year">{t("energy.range.year")}</Segment.Item>
            </Segment>
          }
        />
        <Show when={report()} fallback={<p class="py-6 text-center text-sm text-muted">{t("energy.savings.loading")}</p>}>
          <div class="flex flex-wrap items-baseline gap-x-3 gap-y-1">
            <span class="text-3xl font-semibold tabular-nums tracking-tight">{money(report()!.money, report()!.unit)}</span>
            <span class="text-sm text-muted">
              {others().length
                ? t("energy.savings.saved_plus", { period: period(), others: others().map(amount).join(", ") })
                : t("energy.savings.saved", { period: period() })}
            </span>
          </div>
          <Show when={report()!.days_tracked === 0}>
            <p class="mt-1 text-sm text-muted">{hubText(report()!, "text")}</p>
          </Show>
          <Show when={partial()}>
            <p class="mt-1 text-xs text-muted">{partial()}</p>
          </Show>

          <Show when={report()!.by_domain.length > 0}>
            <ul class="mt-4 flex flex-col gap-2.5">
              <For each={report()!.by_domain} by={(d) => d.domain}>
                {(d) => (
                  <li class="flex items-start gap-2.5 text-sm">
                    <Icon icon={domainIcon(d().domain)} size={16} class="mt-0.5 shrink-0 text-muted" />
                    <div class="min-w-0 flex-1">
                      <p class="font-medium">{hubText(d(), "label")}</p>
                      <p class="text-xs leading-snug text-muted">{hubText(d(), "text")}</p>
                    </div>
                    <span class="shrink-0 tabular-nums">{d().money >= 0.005 ? money(d().money, report()!.unit) : "–"}</span>
                  </li>
                )}
              </For>
            </ul>
          </Show>

          <Show when={bars().some((b) => b.saved > 0)}>
            <div class="mt-4">
              <BarChart
                data={bars()}
                index="label"
                series={[{ key: "saved", label: t("energy.savings.saved_series"), color: "var(--success)" }]}
                height={160}
                valueFormatter={(v: number) => money(v, report()!.unit)}
                aria-label={t("energy.savings.chart_aria", { per: period() === "year" ? "month" : "day" })}
              />
            </div>
          </Show>

          <Show when={report()!.waste?.count > 0}>
            <div class="mt-5 border-t border-separator/60 pt-4">
              <div class="flex flex-wrap items-baseline justify-between gap-2">
                <h3 class="text-sm font-medium">{t("energy.savings.wasted", { period: period() })}</h3>
                <span class="text-sm tabular-nums text-danger">
                  {money(report()!.waste.money, report()!.waste.unit)}
                  <span class="ms-1.5 text-muted">{`· ${formatNumber(report()!.waste.kwh, 1)} kWh`}</span>
                </span>
              </div>
              <p class="text-xs text-muted">{t("energy.savings.waste_hint")}</p>
              <ul class="mt-3 flex flex-col gap-2">
                <For each={report()!.waste.by_kind} by={(k) => k.kind}>
                  {(k) => (
                    <li class="flex items-center gap-2.5 text-sm">
                      <Icon icon={wasteIcon(k().kind)} size={16} class="shrink-0 text-muted" />
                      <span class="min-w-0 flex-1">
                        {hubText(k(), "label")}
                        <span class="ms-1.5 text-xs text-muted">{t("energy.savings.times", { n: k().count })}</span>
                      </span>
                      <span class="shrink-0 tabular-nums">{k().money >= 0.005 ? money(k().money, report()!.waste.unit) : k().kwh >= 0.01 ? `${formatNumber(k().kwh, 2)} kWh` : "–"}</span>
                    </li>
                  )}
                </For>
              </ul>
              <ul class="mt-3 flex flex-col gap-1 border-s-2 border-separator/60 ps-3">
                <For each={report()!.waste.recent} by={(e) => `${e.kind}|${e.name}|${e.start}`}>
                  {(e) => (
                    <li class="text-xs leading-snug text-muted">
                      <span class="text-foreground">{e().name}</span> · {hubText(e(), "label").toLocaleLowerCase()} · {span(e().start, e().end)}
                      {` · ${e().ongoing ? t("energy.savings.now") : t("energy.savings.ago", { at: e().end })}`}
                      {e().estimated ? ` ${t("energy.savings.estimated")}` : ""}
                    </li>
                  )}
                </For>
              </ul>
            </div>
          </Show>

          <Show when={report()!.tips.length > 0 || isAdmin()}>
            <div class="mt-5 border-t border-separator/60 pt-4">
              <div class="mb-1 flex flex-wrap items-center justify-between gap-2">
                <h3 class="flex items-center gap-2 text-sm font-medium">
                  <Icon icon={Lightbulb} size={16} class="text-warning" />
                  {t("energy.savings.tips_title")}
                  <Show when={report()!.tips_monthly >= 0.5}>
                    <span class="font-normal text-muted">{`· ${t("energy.savings.tips_monthly", { amount: money(report()!.tips_monthly, report()!.unit, 0) })}`}</span>
                  </Show>
                </h3>
                <Show when={isAdmin()}>
                  <Tip label={t("energy.savings.ai_privacy")}>
                    <Button size="sm" variant="secondary" isPending={analyzing()} onPress={() => void runAi()}>
                      <Icon icon={Sparkles} size={16} />
                      {report()!.ai?.at ? t("energy.savings.ai_again") : t("energy.savings.ai_find")}
                    </Button>
                  </Tip>
                </Show>
              </div>
              <Show when={report()!.ai?.at}>
                <p class="text-xs text-muted">{t("energy.savings.ai_at", { at: report()!.ai!.at! })}</p>
              </Show>
              <Show when={report()!.tips.length === 0}>
                <p class="py-2 text-sm text-muted">{t("energy.savings.no_tips")}</p>
              </Show>
              <ul class="flex flex-col divide-y divide-separator/60">
                <For each={report()!.tips} by={(tip) => tip.id}>
                  {(tip) => (
                    <li class="flex flex-col gap-2 py-3 sm:flex-row sm:items-start sm:gap-3">
                      <div class="min-w-0 flex-1">
                        <p class="text-sm font-medium">
                          <Show when={tip().kind === "ai"}>
                            <Icon icon={Sparkles} size={14} class="me-1.5 inline align-[-2px] text-accent" title={t("energy.savings.found_by_ai")} />
                          </Show>
                          {hubText(tip(), "title")}
                          <Show when={tip().monthly != null}>
                            <span class="ms-2 font-normal tabular-nums text-success">{t("energy.savings.tip_monthly", { amount: money(tip().monthly!, tip().unit, tip().monthly! >= 10 ? 0 : 2) })}</span>
                          </Show>
                        </p>
                        <p class="text-xs leading-snug text-muted">{hubText(tip(), "why")}</p>
                      </div>
                      <div class="flex shrink-0 items-center gap-1">
                        <Show when={isAdmin() || !!tip().action.ask}>
                          <Button size="sm" variant={tip().action.ask ? "secondary" : "primary"} onPress={() => void act(tip())}>
                            {hubText(tip().action, "label")}
                          </Button>
                        </Show>
                        <Tip label={t("energy.savings.hide")}>
                          <Button size="sm" variant="ghost" isIconOnly aria-label={t("energy.savings.hide_aria", { title: hubText(tip(), "title") })} onPress={() => void hide(tip())}>
                            <Icon icon={X} size={16} />
                          </Button>
                        </Tip>
                      </div>
                    </li>
                  )}
                </For>
              </ul>
            </div>
          </Show>
        </Show>
      </Panel>
    </Show>
  );
}
