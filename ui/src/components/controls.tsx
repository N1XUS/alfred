// Domain-specific entity controls, shared by dashboard tiles and the entity detail dialog.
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
import { cap, formatNumber } from "../lib/format.ts";
import { kelvinRange, lightHasBrightness } from "../widgets/caps.ts";
import { FIELD } from "./common.tsx";
import { Tip } from "./Tip.tsx";

export const TOGGLE_DOMAINS = new Set(["light", "switch", "fan", "input_boolean", "automation", "siren", "humidifier"]);
export const RUN_DOMAINS = new Set(["scene", "script", "button", "input_button"]);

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

export function supports(st: State | undefined, feature: string): boolean {
  if (!st) return false;
  const f = st.attributes.supported_features;
  if (Array.isArray(f)) return f.includes(feature);
  return false;
}

export function hasBrightness(st: State | undefined): boolean {
  return !!st && lightHasBrightness(st);
}

/** Toggle switch bound to the entity state; writes go through the service call. */
export function EntityToggle(props: { state: StateGetter; label: string; size?: "sm" | "md" | "lg" }) {
  return (
    <Switch
      aria-label={`Toggle ${props.label}`}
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
      label="Brightness"
      value={pct}
      min={0}
      max={100}
      showOutput={props.showOutput}
      format={(n) => `${n}%`}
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

export function ColorTempSlider(props: { state: StateGetter }) {
  const min = () => kelvinRange(props.state())[0];
  const max = () => kelvinRange(props.state())[1];
  const value = computed(() => {
    const a = props.state()?.attributes;
    const k = Number(a?.color_temp_kelvin ?? (a?.color_temp ? 1e6 / Number(a.color_temp) : 4000));
    return Math.round(k);
  });
  return (
    <EntitySlider
      label="Color temperature"
      value={value}
      min={min()}
      max={max()}
      step={50}
      showOutput
      format={(n) => `${n} K`}
      disabled={() => props.state()?.state !== "on"}
      onCommit={(v) => {
        const st = props.state();
        if (st)
          void callService("light", "turn_on", {
            entity_id: st.entity_id,
            color_temp_kelvin: v,
          });
      }}
    />
  );
}

const SWATCHES: [number, number, number][] = [
  [255, 255, 255],
  [255, 196, 120],
  [255, 99, 71],
  [255, 165, 0],
  [255, 230, 80],
  [120, 220, 120],
  [64, 200, 224],
  [80, 120, 255],
  [170, 90, 255],
  [255, 105, 180],
];

export function ColorSwatches(props: { state: StateGetter }) {
  return (
    <div class="flex flex-wrap gap-2" role="group" aria-label="Color">
      {SWATCHES.map((rgb) => (
        <button
          type="button"
          class="size-8 rounded-full border border-separator shadow-xs outline-none transition hover:scale-110 focus-visible:ring-2 focus-visible:ring-focus"
          style={{ "background-color": `rgb(${rgb.join(",")})` }}
          aria-label={`Set color rgb(${rgb.join(", ")})`}
          onClick={() => {
            const st = props.state();
            if (st)
              void callService("light", "turn_on", {
                entity_id: st.entity_id,
                rgb_color: rgb,
              });
          }}
        />
      ))}
    </div>
  );
}

export function FanSpeedSlider(props: { state: StateGetter; showOutput?: boolean }) {
  const pct = computed(() => {
    const st = props.state();
    return st?.state === "on" ? Number(st.attributes.percentage ?? 100) : 0;
  });
  return (
    <EntitySlider
      label="Speed"
      value={pct}
      showOutput={props.showOutput}
      format={(n) => `${n}%`}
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
      <Tip label="Open">
        <Button isIconOnly size={props.size ?? "sm"} variant="secondary" aria-label="Open" isDisabled={disabled()} onPress={() => call("open_cover")}>
          <Icon icon={ArrowUp} size={16} />
        </Button>
      </Tip>
      <Tip label="Stop">
        <Button isIconOnly size={props.size ?? "sm"} variant="secondary" aria-label="Stop" isDisabled={disabled()} onPress={() => call("stop_cover")}>
          <Icon icon={Square} size={14} />
        </Button>
      </Tip>
      <Tip label="Close">
        <Button isIconOnly size={props.size ?? "sm"} variant="secondary" aria-label="Close" isDisabled={disabled()} onPress={() => call("close_cover")}>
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
      label="Position"
      value={pos}
      showOutput
      format={(n) => `${n}%`}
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

export function climateTarget(st: State | undefined): number | undefined {
  const t = st?.attributes.temperature ?? st?.attributes.target_temperature;
  return typeof t === "number" ? t : undefined;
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
      <Tip label="Lower target temperature">
        <Button
          isIconOnly
          size={props.size ?? "sm"}
          variant="secondary"
          aria-label="Lower target temperature"
          isDisabled={disabled()}
          onPress={() => set(-step())}
        >
          <Icon icon={Minus} size={16} />
        </Button>
      </Tip>
      <span class="min-w-[2.75rem] text-center text-base font-semibold tabular-nums">
        {climateTarget(props.state()) !== undefined ? `${formatNumber(climateTarget(props.state())!)}°` : "–"}
      </span>
      <Tip label="Raise target temperature">
        <Button
          isIconOnly
          size={props.size ?? "sm"}
          variant="secondary"
          aria-label="Raise target temperature"
          isDisabled={disabled()}
          onPress={() => set(step())}
        >
          <Icon icon={Plus} size={16} />
        </Button>
      </Tip>
    </div>
  );
}

export function ClimateModeSelect(props: { state: StateGetter }) {
  const modes = computed(() => {
    const st = props.state();
    const list = st?.attributes.hvac_modes ?? ["off", "heat", "cool", "auto"];
    return list.map((m) => ({ value: m, label: cap(m.replace(/_/g, " ")) }));
  });
  return (
    <Pick
      variant={FIELD}
      class="w-full"
      label="Mode"
      items={modes()}
      value={props.state()?.state ?? "off"}
      isDisabled={isUnavailable(props.state())}
      onChange={(v: string) => {
        const st = props.state();
        if (st && v !== st.state)
          void callService("climate", "set_hvac_mode", {
            entity_id: st.entity_id,
            hvac_mode: v,
          });
      }}
    />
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
      {locked() ? "Unlock" : "Lock"}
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
        <Tip label="Previous track">
          <Button
            isIconOnly
            size={props.size ?? "sm"}
            variant="ghost"
            aria-label="Previous track"
            isDisabled={disabled()}
            onPress={() => call("media_previous_track")}
          >
            <Icon icon={SkipBack} size={16} />
          </Button>
        </Tip>
      )}
      <Tip label={playing() ? "Pause" : "Play"}>
        <Button
          isIconOnly
          size={props.size ?? "sm"}
          variant="secondary"
          aria-label={playing() ? "Pause" : "Play"}
          isDisabled={disabled()}
          onPress={() => call("media_play_pause")}
        >
          <Icon icon={playing() ? Pause : Play} size={16} />
        </Button>
      </Tip>
      {props.full && (
        <Tip label="Next track">
          <Button isIconOnly size={props.size ?? "sm"} variant="ghost" aria-label="Next track" isDisabled={disabled()} onPress={() => call("media_next_track")}>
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
        label="Volume"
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
export function optionLabel(o: string): string {
  if (/[A-Z]/.test(o)) return o;
  const t = o.replace(/[_-]+/g, " ").trim();
  return t.charAt(0).toUpperCase() + t.slice(1);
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
      aria-label={props.label ?? "Option"}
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
      label="Value"
      value={value}
      min={Number(a()?.min ?? 0)}
      max={Number(a()?.max ?? 100)}
      step={Number(a()?.step ?? 1)}
      showOutput={props.showOutput}
      format={(n) => `${formatNumber(n, 2)}${a()?.unit_of_measurement ? " " + a()!.unit_of_measurement : ""}`}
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
    return d === "button" || d === "input_button" ? "Press" : d === "scene" ? "Activate" : "Run";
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
      Run now
    </Button>
  );
}
