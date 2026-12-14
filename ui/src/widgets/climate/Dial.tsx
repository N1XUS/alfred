// i18n: strict
// climate.dial: Nest-style round thermostat. Drag the ring (or use the keyboard on a handle) to set the target;
// two handles for a heat/cool range (target_temp_low / target_temp_high). Tinted by hvac_action.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, ref } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Droplets, Minus, Plus } from "lucide";
import { callService, isUnavailable } from "../../api/store.ts";
import type { State } from "../../api/types.ts";
import { entity } from "../../api/ws.ts";
import { formatNumber } from "../../lib/format.ts";
import { ArcRing, TONE, arcPoint, fractionAt, toFraction } from "../arc.tsx";
import { climateAction, climateCurrent, climateHasRange, climateLimits, climateTarget, num } from "../caps.ts";
import { clamp, EntityTitle, roundStep, WidgetFrame } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { actionLabel, actionTone } from "./Gauge.tsx";
import { HvacModeButtons, PresetButtons } from "./ModeButtons.tsx";
import { Tip } from "../../components/Tip.tsx";
import { t } from "../../lib/i18n.ts";

const TICKS = 61;

interface Targets {
  t?: number;
  lo?: number;
  hi?: number;
}

function readTargets(st: State | undefined): Targets {
  return {
    t: climateTarget(st),
    lo: num(st?.attributes.target_temp_low),
    hi: num(st?.attributes.target_temp_high),
  };
}

export function ClimateDial(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="climate.dial" class="items-stretch">
      <EntityTitle entityId={props.entityId} />
      <div class={["flex flex-1 gap-4", props.size === "medium" ? "flex-row items-center" : "flex-col items-center justify-center"]}>
        <ThermostatDial entityId={props.entityId} class={props.size === "medium" ? "w-40 shrink-0" : "w-full max-w-[17rem]"} />
        {(props.options.show_modes !== false || props.options.show_presets !== false) && (
          <div class={["flex min-w-0 flex-col gap-2", props.size === "medium" ? "flex-1" : "w-full items-center"]}>
            {props.options.show_modes !== false && <HvacModeButtons entityId={props.entityId} compact />}
            {props.options.show_presets !== false && <PresetButtons entityId={props.entityId} compact />}
          </div>
        )}
      </div>
    </WidgetFrame>
  );
}

/** The dial itself; reused by the thermostat panel in the detail dialog. */
export function ThermostatDial(props: { entityId: string; class?: string }) {
  const st = entity(props.entityId);
  const el = ref<HTMLDivElement>();
  const limits = computed(() => climateLimits(st()));
  const isRange = computed(() => climateHasRange(st()) && (st()?.state === "heat_cool" || climateTarget(st()) === undefined));
  const action = computed(() => climateAction(st()));
  const tone = computed(() => actionTone(action()));
  const off = computed(() => st()?.state === "off" || isUnavailable(st()));
  /** Local targets while dragging / until the hub confirms. */
  const local = signal<Targets | null>(null);
  const targets = computed<Targets>(() => local() ?? readTargets(st()));
  const dragging = signal<"t" | "lo" | "hi" | null>(null);
  let commitTimer: ReturnType<typeof setTimeout> | undefined;
  let releaseTimer: ReturnType<typeof setTimeout> | undefined;

  // Drop the local override once the entity reports the committed values.
  clientEffect(() => {
    const remote = readTargets(st());
    const l = local();
    if (!l || dragging()) return;
    if ((l.t === undefined || l.t === remote.t) && (l.lo === undefined || l.lo === remote.lo) && (l.hi === undefined || l.hi === remote.hi)) local.set(null);
  });

  const snap = (v: number) => {
    const { min, max, step } = limits();
    return clamp(Number(roundStep(v, step).toFixed(2)), min, max);
  };

  const commit = (delay = 0) => {
    clearTimeout(commitTimer);
    commitTimer = setTimeout(() => {
      const s = st();
      const l = local();
      if (!s || !l) return;
      const data: Record<string, unknown> = { entity_id: s.entity_id };
      if (isRange()) {
        data.target_temp_low = l.lo;
        data.target_temp_high = l.hi;
      } else data.temperature = l.t;
      void callService("climate", "set_temperature", data).then((ok) => {
        clearTimeout(releaseTimer);
        // Refused or failed (the error is already shown): snap back to the entity's setpoint now.
        if (!ok) return local.set(null);
        releaseTimer = setTimeout(() => local.set(null), 2500); // fallback if the hub reports other values
      });
    }, delay);
  };

  const setValue = (key: "t" | "lo" | "hi", v: number) => {
    const cur = { ...targets() };
    const { step } = limits();
    let next = snap(v);
    // Keep low/high apart by at least one step.
    if (key === "lo" && cur.hi !== undefined) next = Math.min(next, snap(cur.hi - step));
    if (key === "hi" && cur.lo !== undefined) next = Math.max(next, snap(cur.lo + step));
    cur[key] = next;
    local.set(cur);
  };

  const valueAt = (e: PointerEvent): { f: number; dist: number } | null => {
    const r = el()?.getBoundingClientRect();
    if (!r) return null;
    const dx = e.clientX - (r.left + r.width / 2);
    const dy = e.clientY - (r.top + r.height / 2);
    const f = fractionAt(dx, dy);
    return f === null ? null : { f, dist: Math.hypot(dx, dy) / (r.width / 2) };
  };
  const fToValue = (f: number) => limits().min + f * (limits().max - limits().min);

  const onDown = (e: PointerEvent) => {
    if (off() || e.button > 0) return;
    const p = valueAt(e);
    if (!p || p.dist < 0.62 || p.dist > 1.05) return; // only the ring starts a drag
    const v = fToValue(p.f);
    let key: "t" | "lo" | "hi" = "t";
    if (isRange()) {
      const { lo, hi } = targets();
      key = Math.abs(v - (lo ?? v)) <= Math.abs(v - (hi ?? v)) ? "lo" : "hi";
    } else if (targets().t === undefined) return;
    dragging.set(key);
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    e.preventDefault();
    setValue(key, v);
    el()?.querySelector<HTMLElement>(`[data-handle="${key}"]`)?.focus({ preventScroll: true });
  };
  const onMove = (e: PointerEvent) => {
    const key = dragging();
    if (!key) return;
    const p = valueAt(e);
    if (p) setValue(key, fToValue(p.f));
  };
  const onUp = () => {
    if (!dragging()) return;
    dragging.set(null);
    commit();
  };

  const onKey = (key: "t" | "lo" | "hi", e: KeyboardEvent) => {
    if (off()) return;
    const { min, max, step } = limits();
    const cur = targets()[key];
    if (cur === undefined) return;
    let next: number | null = null;
    if (e.key === "ArrowUp" || e.key === "ArrowRight") next = cur + step;
    else if (e.key === "ArrowDown" || e.key === "ArrowLeft") next = cur - step;
    else if (e.key === "PageUp") next = cur + Math.max(1, step);
    else if (e.key === "PageDown") next = cur - Math.max(1, step);
    else if (e.key === "Home") next = min;
    else if (e.key === "End") next = max;
    if (next === null) return;
    e.preventDefault();
    setValue(key, next);
    commit(700);
  };

  const nudge = (d: number) => {
    const target = targets().t;
    if (target === undefined || off()) return;
    setValue("t", target + d * limits().step);
    commit(700);
  };

  const cur = computed(() => climateCurrent(st()));
  /** Tick span lit between current and target(s), as fractions. */
  const litSpan = computed<[number, number] | null>(() => {
    const { min, max } = limits();
    const tg = targets();
    const c = cur();
    if (off()) return null;
    if (isRange()) return tg.lo !== undefined && tg.hi !== undefined ? [toFraction(tg.lo, min, max), toFraction(tg.hi, min, max)] : null;
    if (tg.t === undefined) return null;
    const a = toFraction(c ?? tg.t, min, max);
    const b = toFraction(tg.t, min, max);
    return [Math.min(a, b), Math.max(a, b)];
  });
  const segments = computed(() => {
    const span = litSpan();
    if (!span) return [];
    const color = isRange() ? TONE.good : tone();
    return [{ from: span[0], to: span[1], color }];
  });
  const handles = computed(() => (isRange() ? (["lo", "hi"] as const) : (["t"] as const)));
  const fmt = (v: number | undefined) => (v === undefined ? "–" : formatNumber(v, 1));
  const humidity = computed(() => num(st()?.attributes.current_humidity));

  return (
    <div class={["@container relative aspect-square select-none", props.class]}>
      <div
        ref={el}
        class="absolute inset-0 touch-none rounded-full"
        style={{
          background: off()
            ? "radial-gradient(circle at 50% 30%, color-mix(in oklab, var(--color-foreground) 6%, var(--color-surface)), var(--color-surface-secondary))"
            : `radial-gradient(circle at 50% 28%, color-mix(in oklab, ${tone()} 22%, var(--color-surface)), color-mix(in oklab, ${tone()} 8%, var(--color-surface-secondary)) 70%)`,
          "box-shadow": `inset 0 1px 0 color-mix(in oklab, white 20%, transparent), 0 10px 30px -12px color-mix(in oklab, ${off() ? "black" : tone()} 45%, transparent)`,
          transition: "background 400ms, box-shadow 400ms",
        }}
        onPointerDown={onDown}
        onPointerMove={onMove}
        onPointerUp={onUp}
        onPointerCancel={onUp}
        on:lostpointercapture={onUp}
      >
        {/* thin progress ring between the ticks and the edge */}
        <div class="absolute inset-[3%]">
          <ArcRing segments={segments()} thickness="4px" />
        </div>
        {/* ticks */}
        {Array.from({ length: TICKS }, (_, i) => {
          const f = i / (TICKS - 1);
          return (
            <span aria-hidden="true" class="pointer-events-none absolute inset-0" style={{ transform: `rotate(${225 + f * 270}deg)` }}>
              <span
                class="absolute left-1/2 top-[7%] w-[2px] -translate-x-1/2 rounded-full transition-[height,background-color] duration-150"
                style={{
                  height: litSpan() && f >= litSpan()![0] - 0.004 && f <= litSpan()![1] + 0.004 ? "9%" : "6%",
                  "background-color":
                    litSpan() && f >= litSpan()![0] - 0.004 && f <= litSpan()![1] + 0.004
                      ? "color-mix(in oklab, var(--color-foreground) 85%, transparent)"
                      : "color-mix(in oklab, var(--color-foreground) 22%, transparent)",
                }}
              />
            </span>
          );
        })}
        {/* current temperature marker */}
        {cur() !== undefined && (
          <span
            aria-hidden="true"
            class="pointer-events-none absolute -translate-x-1/2 -translate-y-1/2 text-[10px] font-semibold tabular-nums text-foreground/80"
            style={arcPoint(toFraction(cur()!, limits().min, limits().max), "22%")}
          >
            {fmt(cur())}
          </span>
        )}
        {/* handles */}
        {handles().map((key) => (
          <span
            data-handle={key}
            role="slider"
            tabIndex={off() ? -1 : 0}
            aria-label={key === "t" ? t("dashboards.widget.climate.target") : key === "lo" ? t("dashboards.widget.climate.heat_to") : t("dashboards.widget.climate.cool_to")}
            aria-valuemin={limits().min}
            aria-valuemax={limits().max}
            aria-valuenow={targets()[key] ?? limits().min}
            aria-valuetext={t("dashboards.widget.climate.degrees", { temp: fmt(targets()[key]) })}
            aria-disabled={off() ? "true" : undefined}
            class={[
              "absolute size-6 -translate-x-1/2 -translate-y-1/2 rounded-full border-[3px] border-white shadow-md outline-none transition-transform duration-150 focus-visible:ring-4 focus-visible:ring-focus",
              dragging() === key ? "scale-125" : "hover:scale-110",
              off() && "opacity-0",
            ]}
            style={{
              ...arcPoint(toFraction(targets()[key] ?? limits().min, limits().min, limits().max), "calc(3% + 2px)"),
              background: key === "lo" ? TONE.heat : key === "hi" ? TONE.cool : tone() === TONE.idle ? "var(--color-foreground)" : tone(),
            }}
            onKeyDown={(e) => onKey(key, e)}
          />
        ))}
        {/* center read-out */}
        <div class="pointer-events-none absolute inset-[22%] flex flex-col items-center justify-center text-center">
          <span class="text-[10px] font-semibold uppercase tracking-[0.14em] text-muted">{actionLabel(action(), st()?.state)}</span>
          {isRange() ? (
            <span dir="ltr" class="flex items-baseline gap-1 font-semibold tabular-nums tracking-tight">
              <span class="text-[clamp(1.25rem,9cqi,2.5rem)]" style={{ color: TONE.heat }}>
                {fmt(targets().lo)}
              </span>
              <span class="text-muted">–</span>
              <span class="text-[clamp(1.25rem,9cqi,2.5rem)]" style={{ color: TONE.cool }}>
                {fmt(targets().hi)}
              </span>
            </span>
          ) : (
            <span class="text-[clamp(2rem,16cqi,4.25rem)] font-light leading-none tabular-nums tracking-tight">{off() ? t("common.state.off") : fmt(targets().t)}</span>
          )}
          <span class="mt-1 flex items-center gap-2 text-xs text-muted">
            <span>{t("dashboards.widget.climate.inside", { temp: fmt(cur()) })}</span>
            {humidity() !== undefined && (
              <span class="flex items-center gap-0.5">
                <Icon icon={Droplets} size={11} />
                {fmt(humidity())}%
              </span>
            )}
          </span>
        </div>
      </div>
      {/* fine steps in the bottom gap */}
      {!isRange() && (
        <div class="absolute inset-x-0 bottom-[2%] flex justify-center gap-6">
          <Tip label={t("dashboards.widget.climate.lower")}>
            <Button isIconOnly size="sm" variant="ghost" class="rounded-full" aria-label={t("dashboards.widget.climate.lower")} isDisabled={off()} onPress={() => nudge(-1)}>
              <Icon icon={Minus} size={16} />
            </Button>
          </Tip>
          <Tip label={t("dashboards.widget.climate.raise")}>
            <Button isIconOnly size="sm" variant="ghost" class="rounded-full" aria-label={t("dashboards.widget.climate.raise")} isDisabled={off()} onPress={() => nudge(1)}>
              <Icon icon={Plus} size={16} />
            </Button>
          </Tip>
        </div>
      )}
    </div>
  );
}
