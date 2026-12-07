// Dashboard cards that fetch their own data: today's energy summary and long-term statistics charts.
// Loaded on demand by the Overview so the main dashboard chunk stays small.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { ArrowRight, PlugZap, Sun, Upload, Wallet, Zap } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { entityName } from "../api/store.ts";
import type { DashboardCard, EnergyConfig, EnergySummary, StatPeriod } from "../api/types.ts";
import { entity } from "../api/ws.ts";
import { formatNumber } from "../lib/format.ts";
import type { IconData } from "../lib/icons.ts";
import { href } from "../router.ts";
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
    const start = new Date();
    start.setHours(0, 0, 0, 0);
    const end = new Date(start.getTime() + 86400_000);
    Promise.all([api.energySummary(start.toISOString(), end.toISOString(), "hour"), api.energyConfig()])
      .then(([summary, config]) => data.set({ summary, config }))
      .catch((err) => error.set(errorMessage(err)));
  });
  return (
    <div class="col-span-full rounded-2xl border border-separator bg-surface p-4 shadow-xs">
      <div class="mb-3 flex items-center justify-between gap-2">
        <h3 class="flex items-center gap-2 font-semibold">
          <Icon icon={Zap} size={16} class="text-warning" />
          {props.card.title || "Energy today"}
        </h3>
        <a href={href("/energy")} class="inline-flex items-center gap-1 text-xs text-accent hover:underline">
          Details
          <Icon icon={ArrowRight} size={12} />
        </a>
      </div>
      {() =>
        error() ? (
          <p class="text-sm text-muted">Energy data unavailable: {error()}</p>
        ) : !data() ? (
          <Skeleton class="h-12 rounded-xl" />
        ) : (
          <div class="grid grid-cols-2 gap-4 sm:grid-cols-4">
            <Figure icon={PlugZap} label="From grid" value={`${formatNumber(data()!.summary.totals.grid_import, 1)} kWh`} tone="text-accent" />
            {data()!.config.solar.length > 0 && (
              <Figure icon={Sun} label="Solar" value={`${formatNumber(data()!.summary.totals.solar, 1)} kWh`} tone="text-warning" />
            )}
            {data()!.config.grid_export.length > 0 && (
              <Figure icon={Upload} label="Returned" value={`${formatNumber(data()!.summary.totals.grid_export, 1)} kWh`} tone="text-muted" />
            )}
            {data()!.summary.totals.cost != null && (
              <Figure
                icon={Wallet}
                label="Net cost"
                value={`${formatNumber(data()!.summary.totals.cost!, 2)} ${data()!.config.currency ?? ""}`}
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
