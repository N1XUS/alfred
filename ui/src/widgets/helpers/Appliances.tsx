// i18n: strict
// Glance controls for the smaller appliance domains: humidifier, water_heater, lawn_mower, plus the read-only
// event (last press / ring) and image (still picture) cards.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Bell, House, ImageOff, Minus, Pause, Play, Plus, Power } from "lucide";
import { hubUrl } from "../../api/camera.ts";
import { callService, isUnavailable } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { EntitySlider } from "../../components/controls.tsx";
import { Pick } from "../../components/Pick.tsx";
import { Tip } from "../../components/Tip.tsx";
import { cap, formatNumber, relativeTime, stateWord } from "../../lib/format.ts";
import { list, num } from "../caps.ts";
import { modeWord, WidgetFrame, WidgetHeader } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { t, tOr } from "../../lib/i18n.ts";

/** Device activity in words (`dashboards.widget.activity.<state>`), else the shared state word. */
const activity = (s: string) => tOr(`dashboards.widget.activity.${s}`, stateWord(s));

// ---------------------------------------------------------------- humidifier

export function HumidifierControls(props: { entityId: string }) {
  const st = entity(props.entityId);
  const a = () => st()?.attributes ?? {};
  const run = (service: string, data: Record<string, unknown>) => void callService("humidifier", service, { entity_id: props.entityId, ...data });
  const modes = computed(() => list(a().available_modes).map(String));
  const current = () => num(a().current_humidity);
  const action = () => (typeof a().action === "string" ? activity(a().action as string) : undefined);
  return (
    <div class="flex flex-col gap-3">
      <div class="text-sm">
        <span class="text-muted">
          {current() !== undefined ? t("dashboards.widget.appliance.humidity_now", { pct: formatNumber(current()!) }) : ""}
          {action() && st()?.state === "on" ? ` · ${action()}` : ""}
        </span>
      </div>
      <EntitySlider
        label={t("dashboards.widget.climate.target_humidity")}
        showOutput
        format={(n) => t("dashboards.widget.percent", { pct: formatNumber(n, 0) })}
        value={() => num(a().humidity) ?? 50}
        min={num(a().min_humidity) ?? 0}
        max={num(a().max_humidity) ?? 100}
        disabled={() => isUnavailable(st())}
        onCommit={(v) => run("set_humidity", { humidity: v })}
      />
      {modes().length > 0 && (
        <Pick
          aria-label={t("dashboards.widget.appliance.mode")}
          items={modes().map((m) => ({ value: m, label: modeWord(m) }))}
          value={String(a().mode ?? "")}
          isDisabled={isUnavailable(st())}
          onChange={(v) => run("set_mode", { mode: v })}
        />
      )}
    </div>
  );
}

export function HumidifierWidget(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="humidifier.controls">
      <WidgetHeader entityId={props.entityId} />
      <div class="mt-auto">
        <HumidifierControls entityId={props.entityId} />
      </div>
    </WidgetFrame>
  );
}

// ---------------------------------------------------------------- water heater

const WH_TARGET = 1;
const WH_MODE = 2;
const WH_ON_OFF = 8;

export function WaterHeaterControls(props: { entityId: string; size?: "sm" | "md" }) {
  const st = entity(props.entityId);
  const a = () => st()?.attributes ?? {};
  const f = () => num(a().supported_features) ?? 0;
  const run = (service: string, data: Record<string, unknown> = {}) => void callService("water_heater", service, { entity_id: props.entityId, ...data });
  const target = () => num(a().temperature);
  const step = () => num(a().target_temp_step) ?? 0.5;
  const unit = () => String(a().unit_of_measurement ?? "°C").replace(/^°?C$/, "°").replace(/^°?F$/, "°F");
  const bump = (d: number) => {
    const cur = target();
    if (cur === undefined) return;
    const min = num(a().min_temp) ?? 30;
    const max = num(a().max_temp) ?? 70;
    run("set_temperature", { temperature: Math.min(max, Math.max(min, Math.round((cur + d) / step()) * step())) });
  };
  const modes = computed(() => list(a().operation_list).map(String));
  const off = () => st()?.state === "off";
  const disabled = () => isUnavailable(st());
  return (
    <div class="flex flex-col gap-3">
      <div class="flex items-center justify-between gap-2">
        <span class="text-sm text-muted tabular-nums">{num(a().current_temperature) !== undefined ? t("dashboards.widget.appliance.temp_now", { temp: `${formatNumber(num(a().current_temperature)!)}${unit()}` }) : ""}</span>
        {(f() & WH_TARGET) !== 0 && (
          <div class="flex items-center gap-2">
            <Tip label={t("dashboards.widget.climate.lower")}>
              <Button isIconOnly size={props.size ?? "sm"} variant="secondary" aria-label={t("dashboards.widget.climate.lower")} isDisabled={disabled() || target() === undefined} onPress={() => bump(-step())}>
                <Icon icon={Minus} size={16} />
              </Button>
            </Tip>
            <span class="min-w-[2.75rem] text-center text-base font-semibold tabular-nums">{target() !== undefined ? `${formatNumber(target()!)}${unit()}` : "–"}</span>
            <Tip label={t("dashboards.widget.climate.raise")}>
              <Button isIconOnly size={props.size ?? "sm"} variant="secondary" aria-label={t("dashboards.widget.climate.raise")} isDisabled={disabled() || target() === undefined} onPress={() => bump(step())}>
                <Icon icon={Plus} size={16} />
              </Button>
            </Tip>
          </div>
        )}
      </div>
      <div class="flex items-center gap-1.5">
        {(f() & WH_MODE) !== 0 && modes().length > 0 && (
          <Pick
            class="flex-1"
            aria-label={t("dashboards.widget.appliance.operation_mode")}
            items={modes().map((m) => ({ value: m, label: modeWord(m) }))}
            value={String(a().operation_mode ?? st()?.state ?? "")}
            isDisabled={disabled()}
            onChange={(v) => run("set_operation_mode", { operation_mode: v })}
          />
        )}
        {(f() & WH_ON_OFF) !== 0 && (
          <Tip label={off() ? t("dashboards.widget.control.turn_on") : t("dashboards.widget.control.turn_off")}>
            <Button isIconOnly size={props.size ?? "sm"} variant={off() ? "secondary" : "primary"} aria-label={off() ? t("dashboards.widget.control.turn_on") : t("dashboards.widget.control.turn_off")} isDisabled={disabled()} onPress={() => run(off() ? "turn_on" : "turn_off")}>
              <Icon icon={Power} size={14} />
            </Button>
          </Tip>
        )}
      </div>
    </div>
  );
}

export function WaterHeaterWidget(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="water_heater.controls">
      <WidgetHeader entityId={props.entityId} showToggle={false} />
      <div class="mt-auto">
        <WaterHeaterControls entityId={props.entityId} />
      </div>
    </WidgetFrame>
  );
}

// ---------------------------------------------------------------- lawn mower

const LM_START = 1;
const LM_PAUSE = 2;
const LM_DOCK = 4;

export function LawnMowerControls(props: { entityId: string; size?: "sm" | "md" }) {
  const st = entity(props.entityId);
  const f = () => num(st()?.attributes.supported_features) ?? 0;
  const has = (bit: number) => (f() & bit) !== 0;
  const run = (service: string) => void callService("lawn_mower", service, { entity_id: props.entityId });
  const mowing = () => st()?.state === "mowing";
  const disabled = () => isUnavailable(st());
  return (
    <div class="flex flex-col gap-3">
      <span class={["text-sm font-medium", st()?.state === "error" ? "text-danger" : "text-foreground"]}>{st()?.state ? activity(st()!.state) : ""}</span>
      <div class="flex items-center gap-1.5">
        <Button
          size={props.size ?? "sm"}
          variant="primary"
          class="flex-1"
          isDisabled={disabled() || (mowing() ? !has(LM_PAUSE) : !has(LM_START))}
          onPress={() => run(mowing() ? "pause" : "start_mowing")}
        >
          <Icon icon={mowing() ? Pause : Play} size={14} />
          {mowing() ? t("dashboards.widget.control.pause") : st()?.state === "paused" ? t("dashboards.widget.control.resume") : t("dashboards.widget.control.mow")}
        </Button>
        {has(LM_DOCK) && (
          <Tip label={t("dashboards.widget.appliance.send_to_dock")}>
            <Button size={props.size ?? "sm"} variant="secondary" isIconOnly aria-label={t("dashboards.widget.appliance.send_to_dock")} isDisabled={disabled() || st()?.state === "docked"} onPress={() => run("dock")}>
              <Icon icon={House} size={14} />
            </Button>
          </Tip>
        )}
      </div>
    </div>
  );
}

export function LawnMowerWidget(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="lawn_mower.controls">
      <WidgetHeader entityId={props.entityId} showToggle={false} />
      <div class="mt-auto">
        <LawnMowerControls entityId={props.entityId} />
      </div>
    </WidgetFrame>
  );
}

// ---------------------------------------------------------------- event

/** Last event type and how long ago it happened. */
export function EventSummary(props: { entityId: string }) {
  const st = entity(props.entityId);
  const when = () => {
    const s = st()?.state;
    return s && !isUnavailable(st()) && s !== "unknown" ? s : undefined;
  };
  return (
    <div class="flex items-center gap-2 text-sm">
      <Icon icon={Bell} size={16} class={when() ? "text-accent" : "text-muted"} />
      {when() ? (
        <span>
          <span class="font-medium">{st()?.attributes.event_type ? cap(String(st()!.attributes.event_type).replace(/_/g, " ")) : t("common.state.event_default")}</span>
          <span class="text-muted"> · {relativeTime(when())}</span>
        </span>
      ) : (
        <span class="text-muted">{t("dashboards.widget.appliance.nothing_yet")}</span>
      )}
    </div>
  );
}

export function EventWidget(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="event.last">
      <WidgetHeader entityId={props.entityId} showToggle={false} />
      <div class="mt-auto">
        <EventSummary entityId={props.entityId} />
      </div>
    </WidgetFrame>
  );
}

// ---------------------------------------------------------------- image

/** The entity's current picture (`entity_picture`, refreshed when the image changes). */
export function ImageView(props: { entityId: string; class?: string }) {
  const st = entity(props.entityId);
  // An unavailable / unknown image has no picture to serve: asking the image proxy would only fail (401 / 404).
  const unavailable = () => st()?.state === "unavailable";
  const src = () => {
    const p = st()?.attributes.entity_picture;
    return !unavailable() && typeof p === "string" && p ? hubUrl(p) : undefined;
  };
  return (
    <Show
      when={src()}
      fallback={
        <div class={["flex w-full items-center justify-center gap-2 rounded-lg bg-surface-secondary py-8 text-sm text-muted", props.class]}>
          <Icon icon={ImageOff} size={16} />
          {unavailable() ? t("dashboards.widget.appliance.image_unavailable") : t("dashboards.widget.appliance.no_image")}
        </div>
      }
    >
      <img src={src()} alt={String(st()?.attributes.friendly_name ?? props.entityId)} class={["w-full rounded-lg bg-surface-secondary object-contain", props.class]} loading="lazy" />
    </Show>
  );
}

export function ImageWidget(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="image.picture">
      <WidgetHeader entityId={props.entityId} showToggle={false} />
      <div class="mt-2 min-h-0 flex-1">
        <ImageView entityId={props.entityId} class="max-h-full" />
      </div>
    </WidgetFrame>
  );
}
