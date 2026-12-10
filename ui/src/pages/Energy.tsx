// i18n: strict
// Energy: grid / solar / battery / gas / water usage over a day, week, month or year, plus a device
// breakdown. Sensors are picked in a config modal from the long-term statistics that have a sum.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { BarChart } from "@rivetjs/ui/chart";
import { Segment } from "@rivetjs/ui/segment";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ChevronLeft, ChevronRight, Droplet, Flame, PlugZap, Settings2, SolarPanel, Sun, Upload, Wallet, Zap } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { attempt, entityName, isAdmin } from "../api/store.ts";
import { ENERGY_KEYS, type EnergyConfig, type EnergyKey, type EnergyPeriod, type EnergySummary, type StatMeta } from "../api/types.ts";
import { Empty, LoadError, PageHeader, Panel, SectionTitle, FIELD, FormDialog } from "../components/common.tsx";
import { periodLabel, statisticsMeta } from "../components/StatisticsChart.tsx";
import { formatCalendarDate, formatNumber } from "../lib/format.ts";
import type { IconData } from "../lib/icons.ts";
import { Tip } from "../components/Tip.tsx";
import { Savings } from "../components/energy/Savings.tsx";
import { buildTariff, fillDraft, TariffEditor, tariffDraft, tariffSummary } from "../components/energy/TariffEditor.tsx";
import { Disclosure } from "@rivetjs/ui/disclosure";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { getTariff, setTariff, unitFor } from "../api/tariff.ts";
import { SmartCharging } from "../components/energy/SmartCharging.tsx";
import { EntityField } from "../components/EntityField.tsx";
import { t } from "../lib/i18n.ts";

type RangeKind = "day" | "week" | "month" | "year";
const PERIOD_OF: Record<RangeKind, EnergyPeriod> = {
  day: "hour",
  week: "day",
  month: "day",
  year: "month",
};

/** Label of a meter group in the settings dialog (`energy.source.<key>`); call while rendering. */
const sourceLabel = (k: EnergyKey | "devices") => t(`energy.source.${k}`);

/** [start, end) of the range `offset` steps away from the current one (local time). */
function rangeBounds(kind: RangeKind, offset: number): { start: Date; end: Date } {
  const s = new Date();
  s.setHours(0, 0, 0, 0);
  if (kind === "day") s.setDate(s.getDate() + offset);
  if (kind === "week") s.setDate(s.getDate() - ((s.getDay() + 6) % 7) + offset * 7);
  if (kind === "month") s.setMonth(s.getMonth() + offset, 1);
  if (kind === "year") s.setFullYear(s.getFullYear() + offset, 0, 1);
  const e = new Date(s);
  if (kind === "day") e.setDate(e.getDate() + 1);
  if (kind === "week") e.setDate(e.getDate() + 7);
  if (kind === "month") e.setMonth(e.getMonth() + 1);
  if (kind === "year") e.setFullYear(e.getFullYear() + 1);
  return { start: s, end: e };
}

function rangeLabel(kind: RangeKind, start: Date, end: Date): string {
  // Range bounds are local calendar dates (rangeBounds): formatted without a zone shift.
  if (kind === "day") return formatCalendarDate(start, { weekday: "long", day: "numeric", month: "long" });
  if (kind === "week") {
    const last = new Date(end.getTime() - 86400_000);
    return `${formatCalendarDate(start, { day: "numeric", month: "short" })} – ${formatCalendarDate(last, { day: "numeric", month: "short", year: "numeric" })}`;
  }
  if (kind === "month") return formatCalendarDate(start, { month: "long", year: "numeric" });
  return String(start.getFullYear());
}

const sum = (l: { value: number }[] | undefined) => (l ?? []).reduce((a, p) => a + p.value, 0);
const hasEnergy = (c: EnergyConfig | null) => !!c && ENERGY_KEYS.some((k) => (c[k] ?? []).length > 0);

function Stat(props: { icon: IconData; label: string; value: string; hint?: string; tone?: string }) {
  return (
    <div class="flex min-w-0 flex-col gap-1 rounded-2xl border border-separator bg-surface p-4 shadow-xs">
      <span class="flex items-center gap-1.5 text-xs font-medium text-muted">
        <Icon icon={props.icon} size={14} class={props.tone ?? ""} />
        {props.label}
      </span>
      <span class="truncate text-xl font-semibold tabular-nums">{props.value}</span>
      {props.hint && <span class="text-xs text-muted">{props.hint}</span>}
    </div>
  );
}

export function Energy() {
  const kind = signal<string | number | null>("day");
  const offset = signal(0);
  const label = signal("");
  const config = signal<EnergyConfig | null>(null);
  const configError = signal("");
  const summary = signal<EnergySummary | null>(null);
  const loading = signal(true);
  const loadError = signal("");
  const configOpen = signal(false);

  const loadConfig = () => {
    configError.set("");
    api
      .energyConfig()
      .then((c) => config.set(c))
      .catch((err) => configError.set(errorMessage(err)));
  };

  clientEffect(() => {
    loadConfig();
  });

  // Reload the summary whenever the range or the config changes.
  clientEffect(() => {
    const k = (kind() ?? "day") as RangeKind;
    const o = offset();
    const c = config();
    if (!c) return;
    const { start, end } = rangeBounds(k, o);
    label.set(rangeLabel(k, start, end));
    loading.set(true);
    loadError.set("");
    let cancelled = false;
    api
      .energySummary(start.toISOString(), end.toISOString(), PERIOD_OF[k])
      .then((s) => !cancelled && summary.set(s))
      .catch((err) => !cancelled && loadError.set(errorMessage(err)))
      .finally(() => !cancelled && loading.set(false));
    return () => {
      cancelled = true;
    };
  });

  const chart = computed(() => {
    const s = summary();
    if (!s) return [];
    const byStart = new Map<string, Record<string, number | string>>();
    const row = (iso: string) => {
      let r = byStart.get(iso);
      if (!r) {
        r = {
          label: periodLabel(iso, s.period),
          grid: 0,
          solar: 0,
          battery: 0,
          exported: 0,
        };
        byStart.set(iso, r);
      }
      return r;
    };
    const add = (l: { start: string; value: number }[] | undefined, key: string, sign = 1) => {
      for (const p of l ?? []) (row(p.start)[key] as number) += sign * p.value;
    };
    add(s.series.grid_import, "grid");
    add(s.series.solar, "solar");
    add(s.series.grid_export, "solar", -1);
    add(s.series.grid_export, "exported");
    add(s.series.battery_out, "battery");
    return [...byStart.entries()]
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([, r]) => ({
        ...r,
        solar: Math.max(0, Math.round((r.solar as number) * 100) / 100),
        grid: Math.round((r.grid as number) * 100) / 100,
        battery: Math.round((r.battery as number) * 100) / 100,
        exported: Math.round((r.exported as number) * 100) / 100,
      }));
  });
  const chartSeries = computed(() => {
    const c = config();
    const out = [{ key: "grid", label: t("energy.series.from_grid"), color: "var(--chart-1)" }];
    if (c?.solar.length) out.push({ key: "solar", label: t("energy.series.solar_used"), color: "var(--warning)" });
    if (c?.battery_out.length)
      out.push({
        key: "battery",
        label: t("energy.series.from_battery"),
        color: "var(--success)",
      });
    if (c?.grid_export.length) out.push({ key: "exported", label: t("energy.series.returned"), color: "var(--chart-3)" });
    return out;
  });

  const devices = computed(() => {
    const s = summary();
    if (!s) return [];
    const total = Math.max(1e-9, s.totals.grid_import + s.totals.self_consumed_solar + (s.totals.battery_out ?? 0));
    return Object.entries(s.series.devices ?? {})
      .map(([id, l]) => ({
        id,
        name: entityName(id),
        value: Math.round(sum(l) * 100) / 100,
        share: (sum(l) / total) * 100,
      }))
      .sort((a, b) => b.value - a.value);
  });

  const kwh = (v: number | undefined) => `${formatNumber(v ?? 0, 1)} ${summary()?.units.energy ?? "kWh"}`;

  return (
    <div>
      <PageHeader
        title={t("energy.page.title")}
        subtitle={t("energy.page.subtitle")}
        actions={
          isAdmin() && (
            <Button variant="secondary" onPress={() => configOpen.set(true)}>
              <Icon icon={Settings2} size={16} />
              {t("energy.page.configure")}
            </Button>
          )
        }
      />
      {() =>
        configError() ? (
          <LoadError message={t("energy.page.config_load_failed", { error: configError() })} onRetry={loadConfig} />
        ) : !config() ? (
          <Skeleton class="h-64 rounded-2xl" />
        ) : !hasEnergy(config()) ? (
          <Empty
            icon={Zap}
            title={t("energy.page.empty_title")}
            description={t("energy.page.empty_description")}
            action={
              isAdmin() ? (
                <Button variant="primary" onPress={() => configOpen.set(true)}>
                  <Icon icon={Settings2} size={16} />
                  {t("energy.page.configure_energy")}
                </Button>
              ) : undefined
            }
          />
        ) : (
          untrack(() => (
            <div class="flex flex-col gap-5">
              <div class="flex flex-wrap items-center gap-3">
                <Segment aria-label={t("energy.range.label")} selectedKey={kind} onSelectionChange={() => offset.set(0)}>
                  <Segment.Item id="day">{t("common.time.today")}</Segment.Item>
                  <Segment.Item id="week">{t("energy.range.week")}</Segment.Item>
                  <Segment.Item id="month">{t("energy.range.month")}</Segment.Item>
                  <Segment.Item id="year">{t("energy.range.year")}</Segment.Item>
                </Segment>
                <div class="flex items-center gap-1">
                  <Tip label={t("energy.range.previous")}>
                    <Button size="sm" variant="ghost" isIconOnly aria-label={t("energy.range.previous")} onPress={() => offset.set(offset() - 1)}>
                      <Icon icon={ChevronLeft} size={16} class="rtl:-scale-x-100" />
                    </Button>
                  </Tip>
                  <Tip label={t("energy.range.next")}>
                    <Button size="sm" variant="ghost" isIconOnly aria-label={t("energy.range.next")} isDisabled={offset() >= 0} onPress={() => offset.set(offset() + 1)}>
                      <Icon icon={ChevronRight} size={16} class="rtl:-scale-x-100" />
                    </Button>
                  </Tip>
                </div>
                <span class="text-sm font-medium">{label()}</span>
                {offset() !== 0 && (
                  <Button size="sm" variant="ghost" onPress={() => offset.set(0)}>
                    {t("energy.range.back_to_now")}
                  </Button>
                )}
              </div>

              {() =>
                loadError() ? (
                  <LoadError message={t("energy.page.data_load_failed", { error: loadError() })} onRetry={() => offset.set(offset())} />
                ) : !summary() ? (
                  <Skeleton class="h-80 rounded-2xl" />
                ) : (
                  <div class={["flex flex-col gap-5 transition-opacity", loading() && "opacity-60"]}>
                    <div class="grid grid-cols-2 gap-3 md:grid-cols-3 xl:grid-cols-6">
                      <Stat icon={PlugZap} label={t("energy.series.from_grid")} value={kwh(summary()!.totals.grid_import)} tone="text-accent" />
                      {config()!.solar.length > 0 && (
                        <Stat
                          icon={Sun}
                          label={t("energy.stat.solar")}
                          value={kwh(summary()!.totals.solar)}
                          hint={
                            summary()!.totals.solar > 0
                              ? t("energy.stat.solar_used_hint", { pct: formatNumber((summary()!.totals.self_consumed_solar / summary()!.totals.solar) * 100, 0) })
                              : undefined
                          }
                          tone="text-warning"
                        />
                      )}
                      {config()!.grid_export.length > 0 && <Stat icon={Upload} label={t("energy.series.returned")} value={kwh(summary()!.totals.grid_export)} />}
                      {config()!.solar.length > 0 && (
                        <Stat icon={SolarPanel} label={t("energy.stat.self_consumed")} value={kwh(summary()!.totals.self_consumed_solar)} tone="text-success" />
                      )}
                      {config()!.gas.length > 0 && (
                        <Stat icon={Flame} label={t("energy.stat.gas")} value={`${formatNumber(summary()!.totals.gas, 2)} ${summary()!.units.gas}`} tone="text-danger" />
                      )}
                      {config()!.water.length > 0 && (
                        <Stat icon={Droplet} label={t("energy.stat.water")} value={`${formatNumber(summary()!.totals.water, 0)} ${summary()!.units.water}`} tone="text-accent" />
                      )}
                      {summary()!.totals.cost != null && (
                        <Stat
                          icon={Wallet}
                          label={t("energy.stat.net_cost")}
                          value={`${formatNumber(summary()!.totals.cost!, 2)} ${config()!.currency ?? ""}`}
                          hint={t("energy.stat.net_cost_hint")}
                        />
                      )}
                    </div>

                    <Panel>
                      <SectionTitle title={t("energy.chart.title")} icon={Zap} />
                      {chart().length ? (
                        <BarChart
                          data={chart()}
                          index="label"
                          series={chartSeries()}
                          stacked
                          height={280}
                          showLegend
                          valueFormatter={(v: number) => `${formatNumber(v, 2)} kWh`}
                          aria-label={t("energy.chart.aria")}
                        />
                      ) : (
                        <p class="py-10 text-center text-sm text-muted">{t("energy.chart.no_data")}</p>
                      )}
                    </Panel>

                    {devices().length > 0 && (
                      <Panel>
                        <SectionTitle title={t("energy.devices.title")} icon={PlugZap} count={devices().length} />
                        <ul class="flex flex-col gap-3">
                          <For each={devices()} by={(d) => d.id}>
                            {(d) => (
                              <li class="flex flex-col gap-1">
                                <div class="flex items-baseline justify-between gap-3 text-sm">
                                  <span class="truncate font-medium">{d().name}</span>
                                  <span class="shrink-0 tabular-nums text-muted">
                                    {`${kwh(d().value)} · ${formatNumber(d().share, 0)}%`}
                                  </span>
                                </div>
                                <div class="h-2 overflow-hidden rounded-full bg-surface-secondary">
                                  <div
                                    class="h-full rounded-full bg-accent"
                                    style={{
                                      width: `${Math.min(100, d().share)}%`,
                                    }}
                                  />
                                </div>
                              </li>
                            )}
                          </For>
                        </ul>
                      </Panel>
                    )}
                  </div>
                )
              }
            </div>
          ))
        )
      }
      <div class="mt-4">
        <Savings />
      </div>
      <div class="mt-4">
        <SmartCharging />
      </div>
      {() => (configOpen() ? untrack(() => <EnergyConfigModal open={configOpen} config={config()} onSaved={(c) => config.set(c)} />) : null)}
    </div>
  );
}

function EnergyConfigModal(props: { open: ReturnType<typeof signal<boolean>>; config: EnergyConfig | null; onSaved: (c: EnergyConfig) => void }) {
  const init = untrack(() => props.config);
  const draft = signal<EnergyConfig>({
    grid_import: [],
    grid_export: [],
    solar: [],
    battery_in: [],
    battery_out: [],
    gas: [],
    water: [],
    devices: [],
    ...(init ?? {}),
  } as EnergyConfig);
  const tariff = tariffDraft(init?.price_per_kwh ?? null);
  const currency = signal(init?.currency ?? "");
  const meta = signal<StatMeta[] | null>(null);
  const metaError = signal("");
  const saving = signal(false);

  clientEffect(() => {
    getTariff()
      .then((tf) => fillDraft(tariff, tf))
      .catch(() => undefined);
  });

  clientEffect(() => {
    statisticsMeta()
      .then((m) => meta.set(m.filter((x) => x.has_sum)))
      .catch((err) => {
        metaError.set(errorMessage(err));
        meta.set([]);
      });
  });

  const save = async () => {
    const built = buildTariff(tariff, unitFor(currency(), tariff.loaded()?.unit ?? "€/kWh"));
    if (typeof built === "string") {
      toast.danger(built);
      return;
    }
    await attempt(
      async () => {
        if (built) await setTariff(built);
        const body: EnergyConfig = {
          ...draft(),
          // Standard price: the energy cost uses it when there are no cheaper hours.
          price_per_kwh: built ? built.price : tariff.mode() === "flat" || tariff.mode() === "tou" ? null : (init?.price_per_kwh ?? null),
          currency: currency().trim() || null,
        };
        const saved = await api.saveEnergyConfig(body);
        props.onSaved(saved);
        props.open.set(false);
        toast.success(t("energy.settings.saved"));
      },
      t("energy.settings.save_failed"),
      undefined,
      saving,
    );
  };

  const keys = [...ENERGY_KEYS, "devices"] as (EnergyKey | "devices")[];
  const meterCount = () => keys.reduce((n, k) => n + (draft()[k]?.length ?? 0), 0);
  const meterSummary = () => (meterCount() ? t("energy.settings.meters_picked", { n: meterCount() }) : t("energy.settings.meters_none"));
  // Meters open until some are picked; the price section stays open (it is short).
  const metersOpen = signal(untrack(meterCount) === 0);
  const priceOpen = signal(true);

  return (
    <FormDialog open={props.open} title={t("energy.settings.title")} size="lg" pending={saving()} onSave={save}>
      <div class="flex flex-col gap-3">
        <Section title={t("energy.settings.price")} hint={tariffSummary(tariff)} open={priceOpen}>
          <TariffEditor draft={tariff} />
          {/* i18n-ignore: currency code placeholder */}
          <TextField variant={FIELD} class="max-w-56" label={t("energy.settings.currency")} value={currency} placeholder="EUR" />
        </Section>
        <Section title={t("energy.settings.meters")} hint={meterSummary()} open={metersOpen}>
          <p class="text-sm text-muted">
            {t("energy.settings.meters_hint")}
          </p>
          {metaError() && <p class="text-sm text-danger">{t("energy.settings.sensors_load_failed", { error: metaError() })}</p>}
          {keys.map((k) => (
            <SourcePicker
              label={sourceLabel(k)}
              value={() => draft()[k] ?? []}
              options={() => meta() ?? []}
              onChange={(ids) => draft.set({ ...draft(), [k]: ids })}
            />
          ))}
        </Section>
      </div>
    </FormDialog>
  );
}

/** A collapsible section of the energy settings dialog. */
function Section(props: { title: string; hint: string; open: ReturnType<typeof signal<boolean>>; children?: Content }) {
  return (
    <Disclosure isExpanded={props.open} class="rounded-xl border border-separator/70 bg-surface px-4">
      <Disclosure.Heading>
        <Button slot="trigger" variant="ghost" class="-mx-2 w-[calc(100%+1rem)] justify-between font-normal">
          <span class="flex flex-col items-start text-start">
            <span class="font-medium">{props.title}</span>
            <span class="text-xs text-muted">{props.hint}</span>
          </span>
          <Disclosure.Indicator />
        </Button>
      </Disclosure.Heading>
      <Disclosure.Content>
        <Disclosure.Body class="flex flex-col gap-4 pb-4 pt-1">{props.children}</Disclosure.Body>
      </Disclosure.Content>
    </Disclosure>
  );
}

function SourcePicker(props: { label: string; value: () => string[]; options: () => StatMeta[]; onChange: (ids: string[]) => void }) {
  return (
    <div class="flex flex-col gap-2">
      <span class="text-sm font-medium">{props.label}</span>
      <EntityField
        multiple
        strict
        variant="chips"
        placeholder={t("energy.settings.add_sensor")}
        options={() => props.options().map((m) => ({ id: m.entity_id, label: `${m.name || m.entity_id}${m.unit ? ` (${m.unit})` : ""}` }))}
        value={props.value}
        onChange={(v) => props.onChange(Array.isArray(v) ? v : [])}
      />
    </div>
  );
}
