// Home stage: the current weather as an illustrated landscape behind the top of the house (fading into the stage),
// with temperature, condition and today's high / low at the top left. Opens the weather entity on press.
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { api } from "../../api/client.ts";
import { entity, entityIds } from "../../api/ws.ts";
import { formatNumber } from "../../lib/format.ts";
import { num } from "../../widgets/caps.ts";
import { conditionArt, conditionLabel } from "../../widgets/weather/Forecast.tsx";
import { openEntity } from "../entityDialog.ts";

export function WeatherBackdrop() {
  const id = computed(() => entityIds().find((e) => e.startsWith("weather.")));
  const st = computed(() => (id() ? entity(id()!)() : undefined));
  const sun = entity("sun.sun");
  const art = computed(() => (st() && st()!.state !== "unavailable" ? conditionArt(st()!.state, sun()?.state === "below_horizon") : null));
  const temp = computed(() => num(st()?.attributes.temperature));
  const today = signal<{ hi?: number; lo?: number }>({});

  // Today's high / low from the daily forecast; refreshed every 30 min.
  clientEffect(() => {
    const e = id();
    if (!e) return;
    const load = () =>
      api
        .callService("weather", "get_forecasts", { entity_id: e, type: "daily" })
        .then((res) => {
          const r = res?.response as Record<string, { forecast?: Record<string, unknown>[] }> | undefined;
          const d = r?.[e]?.forecast?.[0];
          today.set(d ? { hi: num(d.temperature), lo: num(d.templow) } : {});
        })
        .catch(() => {});
    void load();
    const t = setInterval(load, 30 * 60_000);
    return () => clearInterval(t);
  });

  return (
    <>
      {() =>
        art() && (
          <div class="home-weather" aria-hidden="true">
            <img src={art()!} alt="" decoding="async" class="home-weather__art" />
          </div>
        )
      }
      {() =>
        art() && (
          <button type="button" class="home-weather__text" aria-label={`Weather: ${conditionLabel(st()?.state)}, ${temp() ?? "–"} degrees. Show forecast`} onClick={() => openEntity(id()!)}>
            <span class="home-weather__temp">{temp() !== undefined ? `${formatNumber(temp()!, 0)}°` : "–"}</span>
            <span class="home-weather__cond">
              {conditionLabel(st()?.state)}
              {today().hi !== undefined && (
                <span class="home-weather__range">
                  {" "}
                  · H {formatNumber(today().hi!, 0)}° L {today().lo !== undefined ? `${formatNumber(today().lo!, 0)}°` : "–"}
                </span>
              )}
            </span>
          </button>
        )
      }
    </>
  );
}
