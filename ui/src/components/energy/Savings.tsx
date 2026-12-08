// Energy page panel: what Alfred saved (heating against a plain thermostat, car charged in the cheapest
// hours, watering skipped for rain …) per week / 30 days / year, and tips for saving more with an
// estimate per month. A tip is one tap (a service call) or a request handed to Alfred in chat.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { BarChart } from "@rivetjs/ui/chart";
import { Segment } from "@rivetjs/ui/segment";
import { toast } from "@rivetjs/ui/toast";
import { Car, Droplets, Flame, Lightbulb, PiggyBank, Sparkles, X } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { analyzeSavings, dismissTip, getSavings, type SavedAmount, type SavingsPeriod, type SavingsReport, type SavingsTip } from "../../api/savings.ts";
import { isAdmin } from "../../api/store.ts";
import { ask } from "../../lib/chat.ts";
import { formatNumber } from "../../lib/format.ts";
import type { IconData } from "../../lib/icons.ts";
import { navigate } from "../../router.ts";
import { Panel, SectionTitle } from "../common.tsx";
import { Tip } from "../Tip.tsx";

const SPAN: Record<SavingsPeriod, string> = { week: "this week", month: "in the last 30 days", year: "in the last year" };
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

const domainIcon = (d: string): IconData => (d === "heating" ? Flame : d === "ev" ? Car : d === "irrigation" ? Droplets : Sparkles);

/** "€3.30", "12 kr", "900 L". */
export function money(value: number, unit: string, digits = 2): string {
  const n = formatNumber(value, digits);
  return unit.length === 1 && !/\p{L}/u.test(unit) ? `${unit}${n}` : `${n} ${unit}`;
}

const amount = (a: SavedAmount) => (a.money ? money(a.value, a.unit) : `${formatNumber(a.value, 0)} ${a.unit}`);

/** "today", "yesterday", "3 days ago". */
function ago(iso: string): string {
  const days = Math.floor((Date.now() - Date.parse(iso)) / 86_400_000);
  return days <= 0 ? "today" : days === 1 ? "yesterday" : `${days} days ago`;
}

function shortDate(iso: string): string {
  const [, m, d] = iso.split("-");
  return `${Number(d)} ${MONTHS[Number(m) - 1]}`;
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
    return [...byMonth].map(([k, v]) => ({ label: `${MONTHS[Number(k.slice(5)) - 1]} ${k.slice(2, 4)}`, saved: Math.round(v * 100) / 100 }));
  });
  const others = computed(() => (report()?.saved ?? []).filter((a) => !a.money && a.value >= 0.5));
  const partial = computed(() => {
    const r = report();
    return r && r.days_tracked > 0 && r.days_tracked < r.days.length && r.tracked_since ? `Tracking since ${shortDate(r.tracked_since)}.` : "";
  });

  const act = async (t: SavingsTip) => {
    if (t.action.ask) {
      navigate("/");
      void ask(t.action.ask);
      return;
    }
    if (!t.action.service) return;
    const [domain, service] = t.action.service.split(".");
    try {
      await api.callService(domain, service, t.action.data ?? {});
      window.dispatchEvent(new CustomEvent(`alfred:${domain}`));
      toast.success(`${t.title}: done`);
      await load();
    } catch (err) {
      toast.danger(`Could not apply “${t.title}”`, { description: errorMessage(err) });
    }
  };
  const analyzing = signal(false);
  const runAi = async () => {
    analyzing.set(true);
    try {
      await analyzeSavings();
      await load();
      toast.success("AI looked at your data", { description: "Its tips are marked with a sparkle." });
    } catch (err) {
      toast.danger("Could not get AI tips", { description: errorMessage(err) });
    } finally {
      analyzing.set(false);
    }
  };
  const hide = async (t: SavingsTip) => {
    try {
      await dismissTip(t.id);
      report.update((r) => (r ? { ...r, tips: r.tips.filter((x) => x.id !== t.id) } : r));
    } catch (err) {
      toast.danger("Could not hide the tip", { description: errorMessage(err) });
    }
  };

  return (
    <Show when={!failed()}>
      <Panel>
        <SectionTitle
          title="Savings"
          icon={PiggyBank}
          actions={
            <Segment aria-label="Savings period" size="sm" selectedKey={picked}>
              <Segment.Item id="week">Week</Segment.Item>
              <Segment.Item id="month">30 days</Segment.Item>
              <Segment.Item id="year">Year</Segment.Item>
            </Segment>
          }
        />
        <Show when={report()} fallback={<p class="py-6 text-center text-sm text-muted">Loading savings…</p>}>
          <div class="flex flex-wrap items-baseline gap-x-3 gap-y-1">
            <span class="text-3xl font-semibold tabular-nums tracking-tight">{money(report()!.money, report()!.unit)}</span>
            <span class="text-sm text-muted">
              saved {SPAN[period()]}
              {others().length ? `, plus ${others().map(amount).join(", ")}` : ""}
            </span>
          </div>
          <Show when={report()!.days_tracked === 0}>
            <p class="mt-1 text-sm text-muted">{report()!.text}</p>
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
                      <p class="font-medium">{d().label}</p>
                      <p class="text-xs leading-snug text-muted">{d().text}</p>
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
                series={[{ key: "saved", label: "Saved", color: "var(--success)" }]}
                height={160}
                valueFormatter={(v: number) => money(v, report()!.unit)}
                aria-label={`Money saved per ${period() === "year" ? "month" : "day"}`}
              />
            </div>
          </Show>

          <Show when={report()!.tips.length > 0 || isAdmin()}>
            <div class="mt-5 border-t border-separator/60 pt-4">
              <div class="mb-1 flex flex-wrap items-center justify-between gap-2">
                <h3 class="flex items-center gap-2 text-sm font-medium">
                  <Icon icon={Lightbulb} size={16} class="text-warning" />
                  Ways to save more
                  <Show when={report()!.tips_monthly >= 0.5}>
                    <span class="font-normal text-muted">· about {money(report()!.tips_monthly, report()!.unit, 0)} a month</span>
                  </Show>
                </h3>
                <Show when={isAdmin()}>
                  <Tip label="Sends a summary of your energy data and the weather forecast to your AI provider">
                    <Button size="sm" variant="secondary" isPending={analyzing()} onPress={() => void runAi()}>
                      <Icon icon={Sparkles} size={16} />
                      {report()!.ai?.at ? "Look again with AI" : "Find more with AI"}
                    </Button>
                  </Tip>
                </Show>
              </div>
              <Show when={report()!.ai?.at}>
                <p class="text-xs text-muted">AI looked at your data {ago(report()!.ai!.at!)}; it looks again every week.</p>
              </Show>
              <Show when={report()!.tips.length === 0}>
                <p class="py-2 text-sm text-muted">No tips right now. The AI can look for more in your heating, meters, devices and the coming week's weather.</p>
              </Show>
              <ul class="flex flex-col divide-y divide-separator/60">
                <For each={report()!.tips} by={(t) => t.id}>
                  {(t) => (
                    <li class="flex flex-col gap-2 py-3 sm:flex-row sm:items-start sm:gap-3">
                      <div class="min-w-0 flex-1">
                        <p class="text-sm font-medium">
                          <Show when={t().kind === "ai"}>
                            <Icon icon={Sparkles} size={14} class="mr-1.5 inline align-[-2px] text-accent" title="Found by AI" />
                          </Show>
                          {t().title}
                          <Show when={t().monthly != null}>
                            <span class="ml-2 font-normal tabular-nums text-success">≈ {money(t().monthly!, t().unit, t().monthly! >= 10 ? 0 : 2)} a month</span>
                          </Show>
                        </p>
                        <p class="text-xs leading-snug text-muted">{t().why}</p>
                      </div>
                      <div class="flex shrink-0 items-center gap-1">
                        <Show when={isAdmin() || !!t().action.ask}>
                          <Button size="sm" variant={t().action.ask ? "secondary" : "primary"} onPress={() => void act(t())}>
                            {t().action.label}
                          </Button>
                        </Show>
                        <Tip label="Hide for 30 days">
                          <Button size="sm" variant="ghost" isIconOnly aria-label={`Hide “${t().title}”`} onPress={() => void hide(t())}>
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
