// i18n: strict
// Dashboard cards that fetch their own data: today's energy summary, long-term statistics charts, recent activity
// (logbook + what Alfred did) and single-number KPIs. Loaded on demand by the Overview so the main dashboard chunk stays
// small.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Chip } from "@rivetjs/ui/chip";
import { Kpi } from "@rivetjs/ui/kpi";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { TrendChip } from "@rivetjs/ui/trend-chip";
import { ArrowRight, History, Map as MapIcon, PlugZap, Sparkles, Sun, Upload, Wallet, Zap } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { entityAreaId, entityName } from "../api/store.ts";
import type { DashboardCard, EnergyConfig, EnergySummary, LogbookEntry, StatPeriod, StatRow } from "../api/types.ts";
import { entity } from "../api/ws.ts";
import { brief, refreshBrief } from "../lib/brief.ts";
import { housePeriod } from "../lib/calendar.ts";
import { formatNumber, formatState, houseTimeZone, isNumeric, money, now, relativeTime } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { hubDeep } from "../lib/hubDeep.ts";
import { entityIcon, namedIcon, type IconData } from "../lib/icons.ts";
import { href } from "../router.ts";
import { kpiFigures, kpiGranularity, kpiWindows, trendOf, type KpiFigures } from "./dashboard/kpi.ts";
import { openEntity } from "./entityDialog.ts";
import { LiveMap } from "./map/LiveMap.tsx";
import { StatisticsChart, defaultRange } from "./StatisticsChart.tsx";

function Figure(props: { icon: IconData; label: string; value: string; tone: string }) {
  return (
    <div class="flex min-w-0 flex-col gap-0.5">
      <span class="flex items-center gap-1 text-xs text-muted">
        <Icon icon={props.icon} size={12} class={props.tone} />
        {props.label}
      </span>
      <span class="truncate text-lg font-semibold tabular-nums">{props.value}</span>
    </div>
  );
}

export function EnergyCard(props: { card: DashboardCard }) {
  const data = signal<{ summary: EnergySummary; config: EnergyConfig } | null>(null);
  const error = signal("");
  clientEffect(() => {
    // Today on the house clock: midnight to the next house midnight (23 / 25 h on DST days).
    const { start, end } = housePeriod("day", Date.now(), houseTimeZone());
    Promise.all([api.energySummary(new Date(start).toISOString(), new Date(end).toISOString(), "hour"), api.energyConfig()])
      .then(([summary, config]) => data.set({ summary, config }))
      .catch((err) => error.set(errorMessage(err)));
  });
  return (
    <div class="col-span-full rounded-2xl border border-separator bg-surface p-4 shadow-xs">
      <div class="mb-3 flex items-center justify-between gap-2">
        <h3 class="flex items-center gap-2 font-semibold">
          <Icon icon={Zap} size={16} class="text-warning" />
          {props.card.title || t("dashboards.card.energy_title")}
        </h3>
        <a href={href("/energy")} class="inline-flex items-center gap-1 text-xs text-accent hover:underline">
          {t("dashboards.card.details")}
          <Icon icon={ArrowRight} size={12} class="rtl:-scale-x-100" />
        </a>
      </div>
      {() =>
        error() ? (
          <p class="text-sm text-muted">{t("dashboards.card.energy_unavailable", { error: error() })}</p>
        ) : !data() ? (
          <Skeleton class="h-12 rounded-xl" />
        ) : (
          <div class="grid grid-cols-2 gap-4 sm:grid-cols-4">
            <Figure icon={PlugZap} label={t("dashboards.card.from_grid")} value={t("dashboards.card.kwh", { value: formatNumber(data()!.summary.totals.grid_import, 1) })} tone="text-accent" />
            {data()!.config.solar.length > 0 && (
              <Figure icon={Sun} label={t("dashboards.card.solar")} value={t("dashboards.card.kwh", { value: formatNumber(data()!.summary.totals.solar, 1) })} tone="text-warning" />
            )}
            {data()!.config.grid_export.length > 0 && (
              <Figure icon={Upload} label={t("dashboards.card.returned")} value={t("dashboards.card.kwh", { value: formatNumber(data()!.summary.totals.grid_export, 1) })} tone="text-muted" />
            )}
            {data()!.summary.totals.cost != null && (
              <Figure
                icon={Wallet}
                label={t("dashboards.card.net_cost")}
                value={
                  data()!.config.currency
                    ? money(data()!.summary.totals.cost!, data()!.config.currency!)
                    : formatNumber(data()!.summary.totals.cost!, 2)
                }
                tone="text-success"
              />
            )}
          </div>
        )
      }
    </div>
  );
}

export function StatisticsCard(props: { card: DashboardCard }) {
  const range = signal<{ start: number; end: number } | null>(null);
  const period = (): StatPeriod => props.card.period ?? "day";
  clientEffect(() => {
    range.set(defaultRange(period()));
  });
  return (
    <div class="col-span-full flex flex-col gap-4 rounded-2xl border border-separator bg-surface p-4 shadow-xs">
      {props.card.title && <h3 class="font-semibold">{props.card.title}</h3>}
      {(props.card.entities ?? []).map((id) => (
        <div>
          <p class="mb-1 text-sm text-muted">{entityName(id)}</p>
          {() =>
            range() ? (
              <StatisticsChart
                entityId={id}
                start={range()!.start}
                end={range()!.end}
                period={period()}
                height={150}
                unit={entity(id)()?.attributes.unit_of_measurement}
              />
            ) : (
              <Skeleton class="h-[150px] rounded-xl" />
            )
          }
        </div>
      ))}
    </div>
  );
}

interface ActivityRow {
  key: string;
  when: string;
  entityId: string | null;
  title: string;
  text: string;
  /** Something Alfred did (daily brief item), not a plain logbook row. */
  alfred: boolean;
}

/**
 * Last N logbook rows for the card's entities / area (all when none are set), plus what Alfred did (brief items that
 * touched them). The hub filters both to the signed-in user's scope.
 */
export function ActivityCard(props: { card: DashboardCard }) {
  const hours = () => (typeof props.card.hours === "number" && props.card.hours > 0 ? Math.min(props.card.hours, 24 * 7) : 24);
  const limit = () => (typeof props.card.limit === "number" && props.card.limit > 0 ? Math.min(Math.round(props.card.limit), 50) : 8);
  const log = signal<LogbookEntry[] | null>(null);
  const error = signal("");
  clientEffect(() => {
    const back = hours();
    const load = () =>
      api
        .logbook(new Date(Date.now() - back * 3600_000).toISOString())
        .then((rows) => {
          log.set(Array.isArray(rows) ? rows : []);
          error.set("");
        })
        .catch((err) => error.set(errorMessage(err)));
    void load();
    if (props.card.alfred !== false) void refreshBrief();
    const id = setInterval(() => void load(), 60_000);
    return () => clearInterval(id);
  });
  const filtered = () => !!(props.card.entities?.length || props.card.area_id);
  const matches = (id: string | null | undefined): boolean => {
    if (!filtered()) return true;
    if (!id) return false;
    const area = props.card.area_id;
    return (props.card.entities ?? []).includes(id) || (!!area && entityAreaId(id) === area);
  };
  const rows = computed<ActivityRow[]>(() => {
    const out: ActivityRow[] = [];
    for (const [i, e] of (log() ?? []).entries()) {
      if (!matches(e.entity_id)) continue;
      out.push({ key: `l${i}:${e.when}`, when: e.when, entityId: e.entity_id, title: e.name, text: e.message, alfred: false });
    }
    if (props.card.alfred !== false) {
      const since = now() - hours() * 3600_000;
      for (const item of brief()?.items ?? []) {
        if (Date.parse(item.at) < since) continue;
        const touched = item.changes.map((c) => c.entity_id);
        if (filtered() && !touched.some(matches)) continue;
        out.push({ key: `b:${item.id}`, when: item.at, entityId: touched[0] ?? null, title: hubDeep(item, "text"), text: hubDeep(item, "why"), alfred: true });
      }
    }
    return out.sort((a, b) => Date.parse(b.when) - Date.parse(a.when)).slice(0, limit());
  });
  return (
    <div class="col-span-full rounded-2xl border border-separator bg-surface p-4 shadow-xs">
      <div class="mb-2 flex items-center justify-between gap-2">
        <h3 class="flex items-center gap-2 font-semibold">
          <Icon icon={History} size={16} class="text-muted" />
          {props.card.title || t("dashboards.card.activity_title")}
        </h3>
        <a href={href("/logbook")} class="inline-flex items-center gap-1 text-xs text-accent hover:underline">
          {t("dashboards.card.logbook")}
          <Icon icon={ArrowRight} size={12} class="rtl:-scale-x-100" />
        </a>
      </div>
      {() =>
        error() && !log() ? (
          <p class="text-sm text-muted">{t("dashboards.card.activity_unavailable", { error: error() })}</p>
        ) : !log() ? (
          <div class="flex flex-col gap-2">
            <Skeleton class="h-9 rounded-xl" />
            <Skeleton class="h-9 rounded-xl" />
            <Skeleton class="h-9 rounded-xl" />
          </div>
        ) : !rows().length ? (
          <p class="py-3 text-sm text-muted">{t("dashboards.card.activity_empty", { hours: hours() })}</p>
        ) : null
      }
      <ul class="-mx-2 flex flex-col">
        <For each={rows()} by={(r) => r.key}>
          {(r) => (
            <li>
              <button
                type="button"
                class="flex w-full items-start gap-3 rounded-xl px-2 py-2 text-start outline-none hover:bg-surface-secondary focus-visible:ring-2 focus-visible:ring-focus disabled:cursor-default disabled:hover:bg-transparent"
                disabled={!r().entityId}
                onClick={() => {
                  const id = r().entityId;
                  if (id) openEntity(id);
                }}
              >
                <span
                  class={[
                    "mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-full",
                    r().alfred ? "bg-accent-soft text-accent-soft-foreground" : "bg-surface-secondary text-muted",
                  ]}
                >
                  <Icon icon={r().alfred ? Sparkles : r().entityId ? entityIcon(r().entityId!, entity(r().entityId!)()) : History} size={14} />
                </span>
                <span class="min-w-0 flex-1">
                  <span class="flex items-center gap-2">
                    <span class="truncate text-sm font-medium">{r().title}</span>
                    {r().alfred && (
                      <Chip size="sm" variant="soft" color="accent">
                        {/* i18n-ignore */}
                        Alfred
                      </Chip>
                    )}
                  </span>
                  {r().text && <span class="line-clamp-2 block text-xs text-muted">{r().text}</span>}
                </span>
                <span class="shrink-0 pt-0.5 text-xs tabular-nums text-muted">{relativeTime(r().when)}</span>
              </button>
            </li>
          )}
        </For>
      </ul>
    </div>
  );
}

/**
 * One number with its trend: a counter's amount this period so far (kWh today) or a measurement's live value, and the
 * change against the same stretch of the previous period (from long-term statistics).
 */
export function KpiCard(props: { card: DashboardCard }) {
  const id = () => props.card.entity ?? props.card.entities?.[0] ?? "";
  const period = (): StatPeriod => props.card.period ?? "day";
  const figures = signal<KpiFigures | null>(null);
  clientEffect(() => {
    const eid = id();
    const p = period();
    const tz = houseTimeZone();
    if (!eid) return;
    const load = () => {
      const w = kpiWindows(Date.now(), p, tz);
      api
        .statistics([eid], new Date(w.start).toISOString(), new Date(w.end).toISOString(), kpiGranularity(p))
        .then((res) => figures.set(kpiFigures((res[eid] ?? []) as StatRow[], w)))
        .catch(() => figures.set({ kind: "mean", current: null, previous: null, delta: null }));
    };
    load();
    const timer = setInterval(load, 5 * 60_000);
    return () => clearInterval(timer);
  });
  const st = () => entity(id())();
  const counter = () => figures()?.kind === "change" && figures()!.current !== null;
  const numeric = () => counter() || isNumeric(st()?.state ?? "");
  const unit = () => {
    const u = st()?.attributes.unit_of_measurement;
    return typeof u === "string" && numeric() ? u : "";
  };
  const value = () => {
    if (counter()) return formatNumber(figures()!.current!, 1);
    const s = st();
    if (!s) return "–";
    return isNumeric(s.state) ? formatNumber(s.state, 1) : formatState(s);
  };
  const delta = () => figures()?.delta ?? null;
  const description = () => {
    if (!id()) return t("dashboards.kpi.no_entity");
    const f = figures();
    if (!f) return t("dashboards.kpi.loading");
    const p = period();
    if (delta() !== null) return counter() ? t(`dashboards.kpi.so_far_vs.${p}`) : t(`dashboards.kpi.average_vs.${p}`);
    return counter() ? t(`dashboards.kpi.so_far.${p}`) : t("dashboards.kpi.no_history");
  };
  return (
    <button
      type="button"
      class="col-span-2 rounded-[min(28px,var(--radius-3xl))] text-start outline-none focus-visible:ring-2 focus-visible:ring-focus"
      aria-label={t("dashboards.kpi.aria", { title: props.card.title || entityName(id(), st()), value: unit() ? t("dashboards.card.value_unit", { value: value(), unit: unit() }) : value() })}
      onClick={() => {
        if (id()) openEntity(id());
      }}
    >
      <Kpi class="h-full border border-separator shadow-xs">
        <Kpi.Header>
          <Kpi.Title>{props.card.title || (id() ? entityName(id(), st()) : t("dashboards.kpi.fallback_title"))}</Kpi.Title>
          <Kpi.Icon>
            <Icon icon={namedIcon(props.card.icon) ?? entityIcon(id(), st())} size={16} />
          </Kpi.Icon>
        </Kpi.Header>
        <Kpi.Content>
          <Kpi.Value>
            <span class="font-display text-3xl font-semibold tabular-nums tracking-[-0.03em]">{value()}</span>
            {unit() && <span class="ms-1 text-base font-normal text-muted">{unit()}</span>}
          </Kpi.Value>
          {delta() !== null && (
            <TrendChip trend={trendOf(delta())} isInverted={props.card.invert === true}>
              {t("dashboards.widget.percent", { pct: formatNumber(Math.abs(delta()! * 100), 0) })}
            </TrendChip>
          )}
        </Kpi.Content>
        <Kpi.Description>{description()}</Kpi.Description>
      </Kpi>
    </button>
  );
}

/** Home, zones and people / trackers on the self-contained map (street tiles only when an admin turned them on). */
export function MapCard(props: { card: DashboardCard }) {
  return (
    <div class="col-span-full rounded-2xl border border-separator bg-surface p-4 shadow-xs">
      <div class="mb-3 flex items-center justify-between gap-2">
        <h3 class="flex items-center gap-2 font-semibold">
          <Icon icon={MapIcon} size={16} class="text-accent" />
          {props.card.title || t("shell.nav.map")}
        </h3>
        <a href={href("/map")} class="inline-flex items-center gap-1 text-xs text-accent hover:underline">
          {t("dashboards.card.details")}
          <Icon icon={ArrowRight} size={12} class="rtl:-scale-x-100" />
        </a>
      </div>
      <LiveMap entities={props.card.entities} zones={props.card.zones !== false} class="h-72" label={props.card.title || t("map.aria")} />
    </div>
  );
}
