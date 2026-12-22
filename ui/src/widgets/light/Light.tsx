// i18n: strict
// light.color widget (Hue-style) and the full light panel of the detail dialog.
// Only controls the light supports are shown: supported_color_modes decides wheel / white / brightness; effect_list the effects.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Segment } from "@rivetjs/ui/segment";
import { Slider } from "@rivetjs/ui/slider";
import { ToggleButton } from "@rivetjs/ui/toggle-button";
import { ToggleButtonGroup } from "@rivetjs/ui/toggle-button-group";
import { Sparkles } from "lucide";
import { CHIP_ROW, CHIP_SOLID, SAME_LIST, firstKey } from "../../components/toggleClasses.ts";
import { callService, entityName, isUnavailable } from "../../api/store.ts";
import type { State } from "../../api/types.ts";
import { entity } from "../../api/ws.ts";
import { BrightnessSlider } from "../../components/controls.tsx";
import { cap, count } from "../../lib/format.ts";
import { kelvinRange, lightColorField, lightEffects, lightHasBrightness, lightHasColor, lightHasColorTemp, num } from "../caps.ts";
import { WidgetFrame, WidgetHeader } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { type HS, type RGB, favoritesFrom, hsToRgb, kelvinToRgb, lightCss, lightHs, rgbCss, rgbHex, rgbToHs } from "./color.ts";
import { GradientSection } from "./Gradient.tsx";
import { HsWheel } from "./Wheel.tsx";
import { t } from "../../lib/i18n.ts";

function turnOn(st: State | undefined, data: Record<string, unknown>) {
  if (st) void callService("light", "turn_on", { entity_id: st.entity_id, ...data });
}

function sendColor(st: State | undefined, hs: HS) {
  if (lightColorField(st) === "hs_color") turnOn(st, { hs_color: hs });
  else turnOn(st, { rgb_color: hsToRgb(hs) });
}

/** Kelvin slider over a warm → cool gradient, limited to the light's min/max. */
function KelvinSlider(props: { entityId: string }) {
  const st = entity(props.entityId);
  const range = computed(() => kelvinRange(st()));
  const remote = computed(() => Math.round(num(st()?.attributes.color_temp_kelvin) ?? (range()[0] + range()[1]) / 2));
  const local = signal(remote());
  clientEffect(() => {
    local.set(remote());
  });
  const gradient = computed(() => {
    const [a, b] = range();
    const stops = [0, 0.25, 0.5, 0.75, 1].map((f) => rgbCss(kelvinToRgb(a + (b - a) * f)));
    return `linear-gradient(to right, ${stops.join(", ")})`;
  });
  return (
    <Slider
      class="w-full"
      aria-label={t("dashboards.widget.light.white_temp")}
      minValue={range()[0]}
      maxValue={range()[1]}
      step={50}
      value={local}
      isDisabled={isUnavailable(st())}
      onChangeEnd={(v: number | number[]) => turnOn(st(), { color_temp_kelvin: Array.isArray(v) ? v[0] : v })}
    >
      <div class="mb-1 flex justify-between text-xs text-muted">
        <span>{t("dashboards.widget.light.white")}</span>
        <span class="tabular-nums">{t("dashboards.widget.light.kelvin", { k: count(local()) })}</span>
      </div>
      <Slider.Track class="h-3 rounded-full" style={{ background: gradient() }}>
        <Slider.Thumb />
      </Slider.Track>
    </Slider>
  );
}

function EffectPicker(props: { entityId: string; compact?: boolean }) {
  const st = entity(props.entityId);
  const effects = computed(() => lightEffects(st()), SAME_LIST);
  const current = computed(() => String(st()?.attributes.effect ?? ""));
  return (
    <ToggleButtonGroup
      aria-label={t("dashboards.widget.light.effects")}
      selectionMode="single"
      disallowEmptySelection
      isDetached
      size="sm"
      selectedKey={current()}
      isDisabled={isUnavailable(st())}
      class={CHIP_ROW}
      onSelectionChange={(keys) => {
        const fx = firstKey(keys);
        if (fx !== undefined && fx !== current()) turnOn(st(), { effect: fx });
      }}
    >
      {effects().map((fx) => (
        <ToggleButton id={fx} class={props.compact ? `${CHIP_SOLID} h-7 px-2.5 text-xs` : CHIP_SOLID}>
          {current() === fx && <Icon icon={Sparkles} size={12} />}
          {cap(fx.replace(/_/g, " "))}
        </ToggleButton>
      ))}
    </ToggleButtonGroup>
  );
}

function FavoriteSwatches(props: { entityId: string; favorites: RGB[]; size?: "sm" | "md" }) {
  const st = entity(props.entityId);
  const hs = computed(() => (st()?.state === "on" ? lightHs(st()) : undefined));
  const isCurrent = (c: RGB) => {
    const cur = hs();
    if (!cur) return false;
    const f = rgbToHs(c);
    return Math.abs(f[0] - cur[0]) <= 3 && Math.abs(f[1] - cur[1]) <= 3;
  };
  // Key = the favourite's index; selected = the first favourite matching the light's colour (follows the entity state).
  const currentKey = computed(() => {
    const i = props.favorites.findIndex((c) => isCurrent(c));
    return i < 0 ? null : String(i);
  });
  return (
    <ToggleButtonGroup
      aria-label={t("dashboards.widget.light.favorites")}
      selectionMode="single"
      disallowEmptySelection
      isDetached
      selectedKey={currentKey()}
      isDisabled={isUnavailable(st())}
      class="flex flex-wrap justify-start gap-2"
      onSelectionChange={(keys) => {
        const k = firstKey(keys);
        const c = k === undefined ? undefined : props.favorites[Number(k)];
        if (c && k !== currentKey()) sendColor(st(), rgbToHs(c));
      }}
    >
      {props.favorites.map((c, i) => (
        <ToggleButton
          id={String(i)}
          class={[
            "rounded-full border border-black/10 p-0 shadow-xs outline-none transition-transform duration-150 hover:scale-110 focus-visible:ring-2 focus-visible:ring-focus active:scale-95 data-[selected=true]:ring-2 data-[selected=true]:ring-foreground data-[selected=true]:ring-offset-2 data-[selected=true]:ring-offset-surface dark:border-white/15",
            props.size === "sm" ? "size-7" : "size-9",
          ].join(" ")}
          style={{ "background-color": rgbCss(c) }}
          aria-label={t("dashboards.widget.light.set_color", { color: rgbHex(c) })}
        />
      ))}
    </ToggleButtonGroup>
  );
}

/** light.color widget. */
export function LightColor(props: WidgetProps) {
  const st = entity(props.entityId);
  const favorites = computed(() => favoritesFrom(props.options.favorites));
  const glow = computed(() => lightCss(st()));
  const on = computed(() => st()?.state === "on");
  return (
    <WidgetFrame
      entityId={props.entityId}
      size={props.size}
      widget="light.color"
      style={{
        background: on() ? `linear-gradient(150deg, color-mix(in oklab, ${glow()} 26%, var(--color-surface)), var(--color-surface) 70%)` : "",
      }}
    >
      <WidgetHeader entityId={props.entityId} tone={on() ? "bg-white/70 text-amber-600 dark:bg-white/15 dark:text-amber-300" : undefined} />
      {props.size === "large" && lightHasColor(st()) ? (
        <div class="flex flex-1 flex-col items-center gap-3">
          <HsWheel
            class="w-full max-w-[11rem]"
            value={lightHs(st())}
            disabled={isUnavailable(st())}
            onCommit={(hs) => sendColor(st(), hs)}
            label={t("dashboards.widget.light.color_of", { name: entityName(props.entityId, st()) })}
          />
        </div>
      ) : null}
      <div class="mt-auto flex flex-col gap-3">
        {lightHasBrightness(st()) && <BrightnessSlider state={st} />}
        {props.size !== "small" && lightHasColorTemp(st()) && <KelvinSlider entityId={props.entityId} />}
        {props.size !== "small" && lightHasColor(st()) && <FavoriteSwatches entityId={props.entityId} favorites={favorites()} size="sm" />}
        {props.size === "large" && props.options.show_effects !== false && lightEffects(st()).length > 0 && <EffectPicker entityId={props.entityId} compact />}
      </div>
    </WidgetFrame>
  );
}

/** Full light controls for the detail dialog. */
export function LightPanel(props: { entityId: string }) {
  const st = entity(props.entityId);
  const hasColor = computed(() => lightHasColor(st()));
  const hasTemp = computed(() => lightHasColorTemp(st()));
  // A boolean, so a state update does not re-create the effect row (and drop focus from the effect just picked).
  const hasEffects = computed(() => lightEffects(st()).length > 0);
  const mode = signal<string | number | null>(String(st()?.attributes.color_mode ?? "") === "color_temp" || !lightHasColor(st()) ? "white" : "color");
  const favorites = favoritesFrom(undefined);
  return (
    <div class="flex flex-col gap-5">
      {() => (!lightHasBrightness(st()) ? <p class="text-sm text-muted">{t("dashboards.widget.light.on_off_only")}</p> : null)}
      {lightHasBrightness(st()) && <BrightnessSlider state={st} showOutput />}
      {hasColor() && hasTemp() && (
        <Segment aria-label={t("dashboards.widget.light.mode")} size="sm" selectedKey={mode} class="self-start">
          <Segment.Item id="color">{t("dashboards.widget.light.color")}</Segment.Item>
          <Segment.Item id="white">{t("dashboards.widget.light.white")}</Segment.Item>
        </Segment>
      )}
      {() =>
        hasColor() && (mode() === "color" || !hasTemp()) ? (
          <div class="flex flex-col items-center gap-4">
            <HsWheel
              class="w-full max-w-[15rem]"
              value={lightHs(st())}
              disabled={isUnavailable(st())}
              onCommit={(hs) => sendColor(st(), hs)}
              label={t("dashboards.widget.light.light_color")}
            />
            <FavoriteSwatches entityId={props.entityId} favorites={favorites} />
          </div>
        ) : null
      }
      {() => (hasTemp() && (mode() === "white" || !hasColor()) ? <KelvinSlider entityId={props.entityId} /> : null)}
      <GradientSection entityId={props.entityId} />
      {() =>
        hasEffects() ? (
          <div class="flex flex-col gap-2">
            <span class="text-xs font-semibold uppercase tracking-wide text-muted">{t("dashboards.widget.light.effects")}</span>
            <EffectPicker entityId={props.entityId} />
          </div>
        ) : null
      }
    </div>
  );
}
