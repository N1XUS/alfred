// i18n: strict
// Domain-specific entity controls, shared by dashboard tiles and the entity detail dialog. Sliders run left→right in
// every language (RTL included).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Pick } from "./Pick.tsx";
import { Slider } from "@rivetjs/ui/slider";
import { Switch } from "@rivetjs/ui/switch";
import { ArrowDown, ArrowUp, Lock, LockOpen, Minus, Pause, Play, Plus, SkipBack, SkipForward, Square, Volume2, Zap } from "lucide";
import { callService, domainOf, isUnavailable } from "../api/store.ts";
import type { State } from "../api/types.ts";
import { formatNumber } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { climateTarget, lightHasBrightness } from "../widgets/caps.ts";
import { FIELD } from "./common.tsx";
import { Tip } from "./Tip.tsx";

export const TOGGLE_DOMAINS = new Set(["light", "switch", "fan", "input_boolean", "automation", "siren", "humidifier"]);

type StateGetter = () => State | undefined;

export function toggle(st: State | undefined): void {
  if (!st || isUnavailable(st)) return;
  const domain = domainOf(st.entity_id);
  const on = st.state === "on";
  if (domain === "automation")
    void callService("automation", on ? "turn_off" : "turn_on", {
      entity_id: st.entity_id,
    });
  else
    void callService(domain, on ? "turn_off" : "turn_on", {
      entity_id: st.entity_id,
    });
}

export function run(st: State | undefined): void {
  if (!st || isUnavailable(st)) return;
  const domain = domainOf(st.entity_id);
  const service = domain === "button" || domain === "input_button" ? "press" : "turn_on";
  void callService(domain, service, { entity_id: st.entity_id });
}

export function hasBrightness(st: State | undefined): boolean {
  return !!st && lightHasBrightness(st);
}

/** Toggle switch bound to the entity state; writes go through the service call. */
export function EntityToggle(props: { state: StateGetter; label: string; size?: "sm" | "md" | "lg" }) {
  return (
    <Switch
      aria-label={t("dashboards.widget.parts.toggle", { name: props.label })}
      size={props.size ?? "md"}
      isSelected={() => props.state()?.state === "on"}
      isDisabled={() => isUnavailable(props.state())}
      onChange={() => toggle(props.state())}
    >
      <Switch.Content>
        <Switch.Control>
          <Switch.Thumb />
        </Switch.Control>
      </Switch.Content>
    </Switch>
  );
}

/**
 * Slider whose value follows the entity but can be dragged freely; the service is called on release.
 */
export function EntitySlider(props: {
  value: () => number;
  min?: number;
  max?: number;
  step?: number;
  label: string;
  disabled?: () => boolean;
  showOutput?: boolean;
  format?: (n: number) => string;
  onCommit: (v: number) => void;
  class?: string;
}) {
  const local = signal(props.value());
  clientEffect(() => {
    const v = props.value();
    local.set(v);
  });
  return (
    <Slider
      class={"w-full " + (props.class ?? "")}
      aria-label={props.label}
      minValue={props.min ?? 0}
      maxValue={props.max ?? 100}
      step={props.step ?? 1}
      value={local}
      isDisabled={() => !!props.disabled?.()}
      onChangeEnd={(v: number | number[]) => props.onCommit(Array.isArray(v) ? v[0] : v)}
    >
      {props.showOutput && (
        <div class="mb-1 flex justify-between text-xs text-muted">
          <span>{props.label}</span>
          <span class="tabular-nums">{props.format ? props.format(local()) : local()}</span>
        </div>
      )}
      <Slider.Track>
        <Slider.Fill />
        <Slider.Thumb />
      </Slider.Track>
    </Slider>
  );
}

export function BrightnessSlider(props: { state: StateGetter; showOutput?: boolean }) {
  const pct = computed(() => {
    const st = props.state();
    if (!st || st.state !== "on") return 0;
    const b = st.attributes.brightness;
    return typeof b === "number" ? Math.round((b / 255) * 100) : 100;
  });
  return (
    <EntitySlider
      label={t("dashboards.controls.brightness")}
      value={pct}
      min={0}
      max={100}
      showOutput={props.showOutput}
      format={(n) => t("dashboards.widget.percent", { pct: n })}
      disabled={() => isUnavailable(props.state())}
      onCommit={(v) => {
        const st = props.state();
        if (!st) return;
        if (v <= 0) void callService("light", "turn_off", { entity_id: st.entity_id });
        else
          void callService("light", "turn_on", {
            entity_id: st.entity_id,
            brightness: Math.round((v / 100) * 255),
          });
      }}
    />
  );
}

export function FanSpeedSlider(props: { state: StateGetter; showOutput?: boolean }) {
  const pct = computed(() => {
    const st = props.state();
    return st?.state === "on" ? Number(st.attributes.percentage ?? 100) : 0;
  });
  return (
    <EntitySlider
      label={t("dashboards.controls.speed")}
      value={pct}
      showOutput={props.showOutput}
      format={(n) => t("dashboards.widget.percent", { pct: n })}
      disabled={() => isUnavailable(props.state())}
      onCommit={(v) => {
        const st = props.state();
        if (!st) return;
        if (v <= 0) void callService("fan", "turn_off", { entity_id: st.entity_id });
        else
          void callService("fan", "set_percentage", {
            entity_id: st.entity_id,
            percentage: v,
          });
      }}
    />
  );
}

export function CoverButtons(props: { state: StateGetter; size?: "sm" | "md" }) {
  const call = (service: string) => {
    const st = props.state();
    if (st) void callService("cover", service, { entity_id: st.entity_id });
  };
  const disabled = () => isUnavailable(props.state());
  return (
    <div class="flex items-center gap-1.5">
      <Tip label={t("dashboards.widget.control.open")}>
        <Button isIconOnly size={props.size ?? "sm"} variant="secondary" aria-label={t("dashboards.widget.control.open")} isDisabled={disabled()} onPress={() => call("open_cover")}>
          <Icon icon={ArrowUp} size={16} />
        </Button>
      </Tip>
      <Tip label={t("dashboards.widget.control.stop")}>
        <Button isIconOnly size={props.size ?? "sm"} variant="secondary" aria-label={t("dashboards.widget.control.stop")} isDisabled={disabled()} onPress={() => call("stop_cover")}>
          <Icon icon={Square} size={14} />
        </Button>
      </Tip>
      <Tip label={t("dashboards.widget.control.close")}>
        <Button isIconOnly size={props.size ?? "sm"} variant="secondary" aria-label={t("dashboards.widget.control.close")} isDisabled={disabled()} onPress={() => call("close_cover")}>
          <Icon icon={ArrowDown} size={16} />
        </Button>
      </Tip>
    </div>
  );
}

export function CoverPositionSlider(props: { state: StateGetter }) {
  const pos = computed(() => Number(props.state()?.attributes.current_position ?? (props.state()?.state === "open" ? 100 : 0)));
  return (
    <EntitySlider
      label={t("dashboards.widget.control.position")}
      value={pos}
      showOutput
      format={(n) => t("dashboards.widget.percent", { pct: n })}
      disabled={() => isUnavailable(props.state())}
      onCommit={(v) => {
        const st = props.state();
        if (st)
          void callService("cover", "set_cover_position", {
            entity_id: st.entity_id,
            position: v,
          });
      }}
    />
  );
}

export function ClimateStepper(props: { state: StateGetter; size?: "sm" | "md" }) {
  const step = () => props.state()?.attributes.target_temp_step ?? 0.5;
  const set = (delta: number) => {
    const st = props.state();
    const cur = climateTarget(st);
    if (!st || cur === undefined) return;
    const min = st.attributes.min_temp ?? 5;
    const max = st.attributes.max_temp ?? 35;
    const next = Math.min(max, Math.max(min, Math.round((cur + delta) / step()) * step()));
    void callService("climate", "set_temperature", {
      entity_id: st.entity_id,
      temperature: next,
    });
  };
  const disabled = () => isUnavailable(props.state()) || climateTarget(props.state()) === undefined;
  return (
    <div class="flex items-center gap-2">
      <Tip label={t("dashboards.widget.climate.lower")}>
        <Button
          isIconOnly
          size={props.size ?? "sm"}
          variant="secondary"
          aria-label={t("dashboards.widget.climate.lower")}
          isDisabled={disabled()}
          onPress={() => set(-step())}
        >
          <Icon icon={Minus} size={16} />
        </Button>
      </Tip>
      <span class="min-w-[2.75rem] text-center text-base font-semibold tabular-nums">
        {climateTarget(props.state()) !== undefined ? t("dashboards.controls.degrees", { temp: formatNumber(climateTarget(props.state())!) }) : "–"}
      </span>
      <Tip label={t("dashboards.widget.climate.raise")}>
        <Button
          isIconOnly
          size={props.size ?? "sm"}
          variant="secondary"
          aria-label={t("dashboards.widget.climate.raise")}
          isDisabled={disabled()}
          onPress={() => set(step())}
        >
          <Icon icon={Plus} size={16} />
        </Button>
      </Tip>
    </div>
  );
}

export function LockButton(props: { state: StateGetter; size?: "sm" | "md" }) {
  const locked = () => props.state()?.state === "locked";
  return (
    <Button
      size={props.size ?? "sm"}
      variant={locked() ? "secondary" : "primary"}
      isDisabled={isUnavailable(props.state()) || props.state()?.state === "locking" || props.state()?.state === "unlocking"}
      onPress={() => {
        const st = props.state();
        if (st)
          void callService("lock", st.state === "locked" ? "unlock" : "lock", {
            entity_id: st.entity_id,
          });
      }}
    >
      <Icon icon={locked() ? LockOpen : Lock} size={14} />
      {locked() ? t("dashboards.widget.lock.unlock") : t("dashboards.widget.lock.lock")}
    </Button>
  );
}

export function MediaButtons(props: { state: StateGetter; size?: "sm" | "md"; full?: boolean }) {
  const call = (service: string) => {
    const st = props.state();
    if (st) void callService("media_player", service, { entity_id: st.entity_id });
  };
  const playing = () => props.state()?.state === "playing";
  const disabled = () => isUnavailable(props.state()) || props.state()?.state === "off";
  return (
    <div class="flex items-center gap-1.5">
      {props.full && (
        <Tip label={t("dashboards.widget.media.previous")}>
          <Button
            isIconOnly
            size={props.size ?? "sm"}
            variant="ghost"
            aria-label={t("dashboards.widget.media.previous")}
            isDisabled={disabled()}
            onPress={() => call("media_previous_track")}
          >
            <Icon icon={SkipBack} size={16} />
          </Button>
        </Tip>
      )}
      <Tip label={playing() ? t("dashboards.widget.control.pause") : t("dashboards.widget.media.play")}>
        <Button
          isIconOnly
          size={props.size ?? "sm"}
          variant="secondary"
          aria-label={playing() ? t("dashboards.widget.control.pause") : t("dashboards.widget.media.play")}
          isDisabled={disabled()}
          onPress={() => call("media_play_pause")}
        >
          <Icon icon={playing() ? Pause : Play} size={16} />
        </Button>
      </Tip>
      {props.full && (
        <Tip label={t("dashboards.widget.media.next")}>
          <Button isIconOnly size={props.size ?? "sm"} variant="ghost" aria-label={t("dashboards.widget.media.next")} isDisabled={disabled()} onPress={() => call("media_next_track")}>
            <Icon icon={SkipForward} size={16} />
          </Button>
        </Tip>
      )}
    </div>
  );
}

export function VolumeSlider(props: { state: StateGetter }) {
  const vol = computed(() => Math.round(Number(props.state()?.attributes.volume_level ?? 0) * 100));
  return (
    <div class="flex items-center gap-3">
      <Icon icon={Volume2} size={18} class="shrink-0 text-muted" />
      <EntitySlider
        label={t("dashboards.widget.media.volume")}
        value={vol}
        disabled={() => isUnavailable(props.state()) || props.state()?.state === "off"}
        onCommit={(v) => {
          const st = props.state();
          if (st)
            void callService("media_player", "volume_set", {
              entity_id: st.entity_id,
              volume_level: v / 100,
            });
        }}
      />
    </div>
  );
}

/** "home" → "Home", "eco_mode" → "Eco mode"; labels that already carry capitals stay as they are. */
function optionLabel(o: string): string {
  if (/[A-Z]/.test(o)) return o;
  const words = o.replace(/[_-]+/g, " ").trim();
  return words.charAt(0).toUpperCase() + words.slice(1);
}

export function SelectControl(props: { state: StateGetter; label?: string; class?: string }) {
  const items = computed(() =>
    (props.state()?.attributes.options ?? []).map((o) => ({
      value: String(o),
      label: optionLabel(String(o)),
    })),
  );
  return (
    <Pick
      variant={FIELD}
      class={props.class ?? "w-full"}
      aria-label={props.label ?? t("dashboards.controls.option")}
      label={props.label}
      items={items()}
      value={props.state()?.state ?? ""}
      isDisabled={isUnavailable(props.state())}
      onChange={(v: string) => {
        const st = props.state();
        if (!st || v === st.state) return;
        void callService(domainOf(st.entity_id), "select_option", {
          entity_id: st.entity_id,
          option: v,
        });
      }}
    />
  );
}

export function NumberControl(props: { state: StateGetter; showOutput?: boolean }) {
  const a = () => props.state()?.attributes;
  const value = computed(() => Number(props.state()?.state ?? 0) || 0);
  return (
    <EntitySlider
      label={t("dashboards.widget.number.value")}
      value={value}
      min={Number(a()?.min ?? 0)}
      max={Number(a()?.max ?? 100)}
      step={Number(a()?.step ?? 1)}
      showOutput={props.showOutput}
      format={(n) => (a()?.unit_of_measurement ? t("dashboards.card.value_unit", { value: formatNumber(n, 2), unit: a()!.unit_of_measurement }) : formatNumber(n, 2))}
      disabled={() => isUnavailable(props.state())}
      onCommit={(v) => {
        const st = props.state();
        if (st)
          void callService(domainOf(st.entity_id), "set_value", {
            entity_id: st.entity_id,
            value: v,
          });
      }}
    />
  );
}

export function RunButton(props: { state: StateGetter; size?: "sm" | "md" }) {
  const label = () => {
    const d = domainOf(props.state()?.entity_id ?? "");
    return d === "button" || d === "input_button" ? t("dashboards.controls.press") : d === "scene" ? t("dashboards.controls.activate") : t("dashboards.controls.run");
  };
  return (
    <Button
      size={props.size ?? "sm"}
      variant="secondary"
      isDisabled={isUnavailable(props.state()) && domainOf(props.state()?.entity_id ?? "") !== "scene"}
      onPress={() => run(props.state())}
    >
      <Icon icon={domainOf(props.state()?.entity_id ?? "") === "button" ? Zap : Play} size={14} />
      {label()}
    </Button>
  );
}

export function TriggerAutomationButton(props: { state: StateGetter }) {
  return (
    <Button
      size="sm"
      variant="secondary"
      onPress={() => {
        const st = props.state();
        if (st)
          void callService("automation", "trigger", {
            entity_id: st.entity_id,
          });
      }}
    >
      <Icon icon={Play} size={14} />
      {t("dashboards.controls.run_now")}
    </Button>
  );
}
