// Logbook (what happened, day by day) and History (charts for chosen entities).
import { DateInput } from "../components/DateTimeInputs.tsx";
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Label } from "@rivetjs/ui/label";
import { Segment } from "@rivetjs/ui/segment";
import { Tabs } from "@rivetjs/ui/tabs";
import { ChevronLeft, ChevronRight, LineChart, ScrollText, X } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { domainOf, entityName } from "../api/store.ts";
import type { LogbookEntry, StatPeriod } from "../api/types.ts";
import { entity, entityIds } from "../api/ws.ts";
import { Empty, LoadError, Loading, PageHeader, Panel, FIELD } from "../components/common.tsx";
import { openEntity } from "../components/entityDialog.ts";
import { HistoryChart } from "../components/HistoryChart.tsx";
import { StatisticsChart, statisticsMeta } from "../components/StatisticsChart.tsx";
import { isNumeric, now, timeOnly } from "../lib/format.ts";
import { domainIcon } from "../lib/icons.ts";
import { Tip } from "../components/Tip.tsx";
import { SuggestInput } from "../components/SuggestInput.tsx";

/** Entity id suggestions for the filters. */
const entitySuggestions = computed(() => entityIds().map((id) => ({ id })));

export function Logbook(props: { tab: "logbook" | "history" }) {
  const tab = signal<string | number | null>(untrack(() => props.tab));
  return (
    <div>
      <PageHeader title="Logbook & History" subtitle="What changed in your home, and how values evolved." />
      <Tabs class="w-full" selectedKey={tab}>
        <Tabs.List aria-label="Logbook or history">
          <Tabs.Tab id="logbook">Logbook</Tabs.Tab>
          <Tabs.Tab id="history">History</Tabs.Tab>
        </Tabs.List>
        <Tabs.Panel id="logbook" class="pt-5">
          {() => <LogbookView />}
        </Tabs.Panel>
        <Tabs.Panel id="history" class="pt-5">
          {() => <HistoryView />}
        </Tabs.Panel>
      </Tabs>
    </div>
  );
}

const pad = (n: number) => String(n).padStart(2, "0");
const isoDay = (d: Date) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;

function LogbookView() {
  const today = signal(isoDay(new Date(now())));
  const day = signal(today());
  const entityFilter = signal("");
  const entries = signal<LogbookEntry[] | null>(null);
  const error = signal("");

  // Only the newest request may fill the list (a slow answer for the previous day must not win).
  let seq = 0;
  const load = async () => {
    const my = ++seq;
    const [y, m, d] = day().split("-").map(Number);
    const start = new Date(y, m - 1, d);
    const end = new Date(y, m - 1, d + 1);
    const eid = entityFilter().trim();
    entries.set(null);
    error.set("");
    try {
      const list = await api.logbook(start.toISOString(), end.toISOString(), eid && entity(eid)() ? eid : undefined);
      if (my !== seq) return;
      entries.set([...list].sort((a, b) => b.when.localeCompare(a.when)));
    } catch (err) {
      if (my !== seq) return;
      error.set(errorMessage(err));
      entries.set([]);
    }
  };

  clientEffect(() => {
    day();
    const eid = entityFilter().trim();
    // Reload when the filter is empty or names a known entity (not on every keystroke).
    if (!eid || untrack(() => entity(eid)())) void untrack(load);
  });

  const shift = (days: number) => {
    const [y, m, d] = day().split("-").map(Number);
    day.set(isoDay(new Date(y, m - 1, d + days)));
  };
  const isToday = computed(() => day() >= today());

  const hours = computed(() => {
    const groups = new Map<string, LogbookEntry[]>();
    for (const e of entries() ?? []) {
      const h = new Date(e.when);
      const key = `${pad(h.getHours())}:00`;
      if (!groups.has(key)) groups.set(key, []);
      groups.get(key)!.push(e);
    }
    return [...groups.entries()].map(([hour, items]) => ({ hour, items }));
  });

  return (
    <div class="flex flex-col gap-4">
      <div class="flex flex-wrap items-end gap-3">
        <div class="flex items-end gap-1">
          <Tip label="Previous day">
            <Button isIconOnly variant="secondary" aria-label="Previous day" onPress={() => shift(-1)}>
              <Icon icon={ChevronLeft} size={16} />
            </Button>
          </Tip>
          <div class="flex flex-col gap-1">
            <Label for="logbook-day" class="text-xs">
              Day
            </Label>
            <DateInput id="logbook-day" aria-label="Day" value={() => day()} max={today()} onChange={(s) => day.set(s)} />
          </div>
          <Tip label="Next day">
            <Button isIconOnly variant="secondary" aria-label="Next day" isDisabled={isToday()} onPress={() => shift(1)}>
              <Icon icon={ChevronRight} size={16} />
            </Button>
          </Tip>
        </div>
        <div class="flex min-w-[14rem] flex-1 flex-col gap-1 sm:max-w-sm">
          <Label for="logbook-entity" class="text-xs">
            Entity (optional)
          </Label>
          <SuggestInput
            id="logbook-entity"
            aria-label="Entity (optional)"
            options={entitySuggestions()}
            placeholder="All entities"
            value={entityFilter()}
            onChange={(v) => entityFilter.set(v)}
          />
        </div>
        {entityFilter() && (
          <Button variant="ghost" size="sm" onPress={() => entityFilter.set("")}>
            <Icon icon={X} size={14} />
            Clear filter
          </Button>
        )}
      </div>
      {() =>
        entries() === null ? (
          <Loading label="Loading logbook…" />
        ) : error() ? (
          <LoadError message={error()} onRetry={load} />
        ) : !entries()!.length ? (
          <Empty icon={ScrollText} title="Nothing logged" description="No events for this day and filter." />
        ) : (
          <div class="flex flex-col gap-4">
            <For each={hours()} by={(g) => g.hour}>
              {(g) => (
                <section>
                  <p class="mb-2 text-xs font-semibold uppercase tracking-wide text-muted">{g().hour}</p>
                  <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
                    {g().items.map((e) => (
                      <li class="flex items-start gap-3 px-4 py-2.5">
                        <div class="mt-0.5 flex size-8 shrink-0 items-center justify-center rounded-lg bg-default text-muted">
                          <Icon icon={domainIcon(e.domain ?? (e.entity_id ? domainOf(e.entity_id) : "event"))} size={16} />
                        </div>
                        <div class="min-w-0 flex-1 text-sm">
                          {e.entity_id ? (
                            <button type="button" class="font-medium text-foreground hover:underline" onClick={() => openEntity(e.entity_id!)}>
                              {e.name}
                            </button>
                          ) : (
                            <span class="font-medium">{e.name}</span>
                          )}{" "}
                          <span class="text-muted">{e.message}</span>
                          {e.context_user_id && (
                            <Chip size="sm" variant="soft" class="ml-2">
                              by user
                            </Chip>
                          )}
                        </div>
                        <span class="shrink-0 text-xs tabular-nums text-muted">{timeOnly(e.when)}</span>
                      </li>
                    ))}
                  </ul>
                </section>
              )}
            </For>
          </div>
        )
      }
    </div>
  );
}

function HistoryView() {
  const hours = signal<string | number | null>("24");
  const picked = signal<string[]>([]);
  const adding = signal("");
  /** Entities with long-term statistics (`statistics/meta`). */
  const statIds = signal<Set<string>>(new Set());
  /** End of the chart range, fixed when the range changes (statistics are fetched for [end - hours, end]). */
  const rangeEnd = signal(0);
  const longRange = computed(() => Number(hours() ?? 24) > 72);
  const statPeriod = computed<StatPeriod>(() => {
    const h = Number(hours() ?? 24);
    return h <= 168 ? "hour" : h <= 31 * 24 ? "day" : "week";
  });

  clientEffect(() => {
    statisticsMeta()
      .then((m) => statIds.set(new Set(m.map((x) => x.entity_id))))
      .catch(() => statIds.set(new Set()));
  });
  clientEffect(() => {
    hours();
    rangeEnd.set(Date.now());
  });

  // Default selection: up to four numeric sensors.
  clientEffect(() => {
    const ids = entityIds();
    if (untrack(picked).length || !ids.length) return;
    const numeric = ids.filter((id) => domainOf(id) === "sensor" && isNumeric(untrack(() => entity(id)())?.state ?? ""));
    picked.set(numeric.slice(0, 4));
  });

  const add = (raw: string) => {
    const id = raw.trim();
    if (!id || !untrack(() => entity(id)())) return false;
    picked.update((l) => (l.includes(id) ? l : [...l, id]));
    adding.set("");
    return true;
  };

  return (
    <div class="flex flex-col gap-4">
      <div class="flex flex-wrap items-end justify-between gap-3">
        <form
          class="flex min-w-[14rem] flex-1 flex-col gap-1 sm:max-w-sm"
          onSubmit={(e) => {
            e.preventDefault();
            add(adding());
          }}
        >
          <Label for="history-add" class="text-xs">
            Add entity
          </Label>
          <SuggestInput
            id="history-add"
            aria-label="Add entity"
            options={entitySuggestions()}
            placeholder="sensor.living_temperature"
            value={adding()}
            onChange={(v) => adding.set(v)}
            onPick={(id) => add(id)}
          />
        </form>
        <Segment aria-label="Range" size="sm" selectedKey={hours}>
          <Segment.Item id="1">1 h</Segment.Item>
          <Segment.Item id="6">6 h</Segment.Item>
          <Segment.Item id="24">24 h</Segment.Item>
          <Segment.Item id="72">3 d</Segment.Item>
          <Segment.Item id="168">7 d</Segment.Item>
          <Segment.Item id="720">30 d</Segment.Item>
          <Segment.Item id="8760">1 y</Segment.Item>
        </Segment>
      </div>
      {() =>
        !picked().length ? (
          <Empty icon={LineChart} title="Pick entities to chart" description="Add one or more entities above to see their history." />
        ) : (
          <div class="grid gap-4 xl:grid-cols-2">
            <For each={picked()} by={(id) => id}>
              {(id) => (
                <Panel>
                  <div class="mb-3 flex items-center gap-2">
                    <button type="button" class="min-w-0 flex-1 text-left" onClick={() => openEntity(id())}>
                      <p class="truncate text-sm font-medium hover:underline">{entityName(id())}</p>
                      <p class="truncate font-mono text-xs text-muted">{id()}</p>
                    </button>
                    <Tip label="Remove">
                      <Button
                        isIconOnly
                        size="sm"
                        variant="ghost"
                        aria-label={`Remove ${id()}`}
                        onPress={() => picked.update((l) => l.filter((x) => x !== id()))}
                      >
                        <Icon icon={X} size={14} />
                      </Button>
                    </Tip>
                  </div>
                  {() =>
                    longRange() && statIds().has(id()) && rangeEnd() > 0 ? (
                      <div>
                        <StatisticsChart
                          entityId={id()}
                          start={rangeEnd() - Number(hours() ?? 24) * 3600_000}
                          end={rangeEnd()}
                          period={statPeriod()}
                          height={170}
                          unit={entity(id())()?.attributes.unit_of_measurement}
                        />
                        <p class="mt-1 text-[11px] text-muted">
                          Long-term statistics per {statPeriod()}: dashed lines show min and max, the solid line the mean (totals show the change per{" "}
                          {statPeriod()}).
                        </p>
                      </div>
                    ) : (
                      <HistoryChart
                        entityId={id()}
                        hours={Number(hours() ?? 24)}
                        height={170}
                        attribute={domainOf(id()) === "climate" ? "current_temperature" : undefined}
                        unit={domainOf(id()) === "climate" ? "°" : entity(id())()?.attributes.unit_of_measurement}
                      />
                    )
                  }
                </Panel>
              )}
            </For>
          </div>
        )
      }
    </div>
  );
}
