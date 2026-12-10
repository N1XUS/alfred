// i18n: strict
// weather.forecast: current conditions plus a daily forecast strip.
// Forecast from the `forecast` attribute, else the `weather.get_forecasts` service response (HA 2023.9+).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Cloud, CloudDrizzle, CloudFog, CloudLightning, CloudMoon, CloudRain, CloudSnow, CloudSun, Droplets, Moon, Sun, Tornado, Wind } from "lucide";
import { api } from "../../api/client.ts";
import { entity } from "../../api/ws.ts";
import { cap, formatNumber, weekday as dayOfWeek } from "../../lib/format.ts";
import type { IconData } from "../../lib/icons.ts";
import { num } from "../caps.ts";
import { EntityTitle, WidgetFrame } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { t, tOr } from "../../lib/i18n.ts";

interface Day {
  datetime: string;
  condition?: string;
  temperature?: number;
  templow?: number;
  precipitation_probability?: number;
}

const CONDITIONS: Record<string, [IconData, string]> = {
  "clear-night": [Moon, "#818cf8"],
  cloudy: [Cloud, "#94a3b8"],
  exceptional: [Tornado, "#ef4444"],
  fog: [CloudFog, "#94a3b8"],
  hail: [CloudSnow, "#7dd3fc"],
  lightning: [CloudLightning, "#eab308"],
  "lightning-rainy": [CloudLightning, "#eab308"],
  partlycloudy: [CloudSun, "#f59e0b"],
  pouring: [CloudRain, "#3b82f6"],
  rainy: [CloudDrizzle, "#3b82f6"],
  snowy: [CloudSnow, "#7dd3fc"],
  "snowy-rainy": [CloudSnow, "#60a5fa"],
  sunny: [Sun, "#f59e0b"],
  windy: [Wind, "#14b8a6"],
  "windy-variant": [Wind, "#14b8a6"],
  night: [CloudMoon, "#818cf8"],
};
const conditionIcon = (c: string | undefined): [IconData, string] => CONDITIONS[c ?? ""] ?? [CloudSun, "var(--color-muted)"];
/** Illustrations in `public/weather/` (`<condition>-day|night.webp`; sunny is day-only, clear-night night-only). */
const ART = new Set(["partlycloudy", "cloudy", "fog", "rainy", "pouring", "snowy", "snowy-rainy", "lightning", "lightning-rainy", "hail", "windy", "exceptional"]);
function conditionArt(c: string | undefined, night: boolean): string {
  const base = c === "windy-variant" ? "windy" : (c ?? "");
  if (base === "sunny" || base === "clear-night") return night || base === "clear-night" ? "/weather/clear-night.webp" : "/weather/sunny-day.webp";
  return `/weather/${ART.has(base) ? base : "partlycloudy"}-${night ? "night" : "day"}.webp`;
}
/** Condition in words: `dashboards.widget.weather.cond.<condition>` when the catalog has it, else prettified. */
const conditionLabel = (c: string | undefined) => (c ? tOr(`dashboards.widget.weather.cond.${c.replace(/-/g, "_")}`, cap(c.replace(/-/g, " "))) : "");

function parseDays(v: unknown): Day[] {
  return Array.isArray(v)
    ? v
        .filter((d): d is Record<string, unknown> => !!d && typeof d === "object" && typeof (d as Day).datetime === "string")
        .map((d) => ({
          datetime: String(d.datetime),
          condition: d.condition ? String(d.condition) : undefined,
          temperature: num(d.temperature),
          templow: num(d.templow),
          precipitation_probability: num(d.precipitation_probability),
        }))
    : [];
}

export function WeatherForecast(props: WidgetProps) {
  const st = entity(props.entityId);
  const sun = entity("sun.sun");
  const art = computed(() => conditionArt(st()?.state, sun()?.state === "below_horizon"));
  const fetched = signal<Day[]>([]);
  const days = computed(() => {
    const own = parseDays(st()?.attributes.forecast);
    return (own.length ? own : fetched()).slice(0, Math.max(3, Math.min(7, Number(props.options.days ?? 5) || 5)));
  });
  clientEffect(() => {
    if (props.preview || parseDays(st()?.attributes.forecast).length) return;
    api
      .callService("weather", "get_forecasts", {
        entity_id: props.entityId,
        type: "daily",
      })
      .then((res) => {
        const r = res?.response as Record<string, { forecast?: unknown }> | undefined;
        fetched.set(parseDays(r?.[props.entityId]?.forecast));
      })
      .catch(() => {});
  });
  const temp = computed(() => num(st()?.attributes.temperature));
  const range = computed(() => {
    const vals = days()
      .flatMap((d) => [d.temperature, d.templow])
      .filter((x): x is number => x !== undefined);
    return vals.length ? [Math.min(...vals), Math.max(...vals)] : [0, 1];
  });
  const weekday = (iso: string, i: number) => (i === 0 ? t("common.time.today") : dayOfWeek(iso));
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="weather.forecast">
      <div class={["relative flex items-start justify-between gap-3 overflow-hidden rounded-xl p-3 text-white", props.size === "large" ? "min-h-40" : "min-h-28"]}>
        <img src={art()} alt="" aria-hidden="true" decoding="async" class="absolute inset-0 size-full object-cover object-[70%_72%]" />
        <span class="absolute inset-0 bg-gradient-to-r from-black/55 via-black/25 to-transparent rtl:bg-gradient-to-l" aria-hidden="true" />
        <div class="relative">
          <p class="font-display text-4xl font-semibold tabular-nums tracking-tight drop-shadow">{temp() !== undefined ? `${formatNumber(temp()!)}°` : "–"}</p>
          <p class="text-sm text-white/85 drop-shadow">{conditionLabel(st()?.state)}</p>
        </div>
        <div class="relative flex flex-col items-end gap-0.5 text-xs text-white/85 drop-shadow">
          <EntityTitle entityId={props.entityId} subtitle="" class="text-end [&_span]:text-white" />
          {st()?.attributes.humidity !== undefined && (
            <span class="flex items-center gap-1">
              <Icon icon={Droplets} size={12} />
              {t("dashboards.widget.percent", { pct: formatNumber(Number(st()!.attributes.humidity), 0) })}
            </span>
          )}
          {num(st()?.attributes.wind_speed) !== undefined && (
            <span class="flex items-center gap-1">
              <Icon icon={Wind} size={12} />
              {formatNumber(num(st()!.attributes.wind_speed)!)} {String(st()?.attributes.wind_speed_unit ?? "km/h") /* i18n-ignore */}
            </span>
          )}
        </div>
      </div>
      {() =>
        days().length ? (
          <ol class={["mt-auto grid gap-1", props.size === "large" ? "grid-cols-1" : "grid-flow-col auto-cols-fr"]} aria-label={t("dashboards.widget.weather.forecast")}>
            {days().map((d, i) =>
              props.size === "large" ? (
                <li dir="ltr" class="grid grid-cols-[3.5rem_1.5rem_2.5rem_1fr_2.5rem] items-center gap-2 text-sm">
                  <span class="text-muted">{weekday(d.datetime, i)}</span>
                  <Icon icon={conditionIcon(d.condition)[0]} size={18} style={{ color: conditionIcon(d.condition)[1] }} title={conditionLabel(d.condition)} />
                  <span class="text-right tabular-nums text-muted">{d.templow !== undefined ? `${formatNumber(d.templow, 0)}°` : ""}</span>
                  <span class="relative h-1.5 rounded-full bg-surface-tertiary">
                    <span
                      class="absolute inset-y-0 rounded-full bg-gradient-to-r from-sky-400 to-amber-400"
                      style={{
                        left: `${(((d.templow ?? d.temperature ?? range()[0]) - range()[0]) / Math.max(1, range()[1] - range()[0])) * 100}%`,
                        right: `${100 - (((d.temperature ?? range()[1]) - range()[0]) / Math.max(1, range()[1] - range()[0])) * 100}%`,
                      }}
                    />
                  </span>
                  <span class="tabular-nums">{d.temperature !== undefined ? `${formatNumber(d.temperature, 0)}°` : ""}</span>
                </li>
              ) : (
                <li class="flex flex-col items-center gap-1 rounded-lg py-1 text-xs">
                  <span class="text-muted">{weekday(d.datetime, i)}</span>
                  <Icon icon={conditionIcon(d.condition)[0]} size={20} style={{ color: conditionIcon(d.condition)[1] }} title={conditionLabel(d.condition)} />
                  <span class="tabular-nums font-medium">{d.temperature !== undefined ? `${formatNumber(d.temperature, 0)}°` : "–"}</span>
                  {d.templow !== undefined && <span class="tabular-nums text-muted">{formatNumber(d.templow, 0)}°</span>}
                </li>
              ),
            )}
          </ol>
        ) : (
          <p class="mt-auto text-xs text-muted">{t("dashboards.widget.weather.no_forecast")}</p>
        )
      }
    </WidgetFrame>
  );
}
