// i18n: strict
// Gradient section of the light panel.
// - Hue gradient lights (gradient_points_capable ≥ 2): 2..N colour stops, each edited with the colour wheel, moved
//   along the strip with arrow buttons, added / removed within the light's limits; live preview, blend mode, Apply
//   (hue.set_gradient). The current gradient comes from the `gradient` attribute.
// - WiZ (no local gradient command): `multicolor_effects` scene shortcuts in the same spot.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { ChevronLeft, ChevronRight, Plus, Sparkles, Trash2 } from "lucide";
import { callService, isUnavailable } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { Pick } from "../../components/Pick.tsx";
import { cap, count } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";
import { hsToRgb, rgbCss, rgbHex, rgbToHs } from "./color.ts";
import {
  addStop,
  canAddStop,
  canRemoveStop,
  gradientCapable,
  gradientCss,
  gradientModes,
  gradientOf,
  gradientServiceData,
  initialStops,
  moveStop,
  multicolorEffects,
  removeStop,
  setStop,
} from "./gradient.ts";
import { HsWheel } from "./Wheel.tsx";

const SECTION_TITLE = "text-xs font-semibold uppercase tracking-wide text-muted";

function modeLabel(m: string): string {
  if (m === "interpolated_palette") return t("dashboards.widget.light.gradient_mode_blend");
  if (m === "interpolated_palette_mirrored") return t("dashboards.widget.light.gradient_mode_mirrored");
  if (m === "random_pixelated") return t("dashboards.widget.light.gradient_mode_scattered");
  return cap(m.replace(/_/g, " "));
}

function GradientEditor(props: { entityId: string }) {
  const st = entity(props.entityId);
  const max = computed(() => gradientCapable(st()));
  const stops = signal(initialStops(st()));
  const selected = signal(0);
  const dirty = signal(false);
  const mode = signal(String(st()?.attributes.gradient_mode ?? ""));
  const modes = computed(() => gradientModes(st()));
  const hasModes = computed(() => modes().length > 0);
  const busy = signal(false);
  const off = computed(() => isUnavailable(st()) || busy());

  // Follow the light (eventstream / poll) until the user starts editing.
  clientEffect(() => {
    const g = gradientOf(st());
    const m = String(st()?.attributes.gradient_mode ?? "");
    untrack(() => {
      if (dirty()) return;
      if (g.length >= 2) stops.set(g);
      mode.set(m);
      if (selected() >= stops().length) selected.set(0);
    });
  });

  const edit = (next: ReturnType<typeof stops>, sel?: number) => {
    stops.set(next);
    if (sel !== undefined) selected.set(Math.max(0, Math.min(next.length - 1, sel)));
    dirty.set(true);
  };
  const apply = async () => {
    busy.set(true);
    const ok = await callService("hue", "set_gradient", gradientServiceData(props.entityId, stops(), mode() || null));
    busy.set(false);
    if (ok) dirty.set(false);
  };
  const reset = () => {
    dirty.set(false);
    const g = gradientOf(st());
    stops.set(g.length >= 2 ? g : initialStops(st()));
    mode.set(String(st()?.attributes.gradient_mode ?? ""));
    selected.set(0);
  };
  const current = computed(() => stops()[selected()] ?? stops()[0]);

  return (
    <div class="flex flex-col gap-3">
      <div class="flex items-baseline justify-between gap-2">
        <span class={SECTION_TITLE}>{t("dashboards.widget.light.gradient")}</span>
        <span class="text-xs tabular-nums text-muted">{t("dashboards.widget.light.gradient_count", { n: count(stops().length), max: count(max()) })}</span>
      </div>
      {/* Preview and stops follow the physical strip (first colour = strip start), not the text direction:
          kept LTR on purpose, also in Hebrew / Arabic. */}
      <div
        dir="ltr"
        role="img"
        aria-label={t("dashboards.widget.light.gradient_preview", { colors: stops().map(rgbHex).join(", ") })}
        class="h-7 w-full rounded-full border border-black/10 shadow-inner dark:border-white/15"
        style={{ background: gradientCss(stops(), mode()) }}
      />
      <div dir="ltr" role="group" aria-label={t("dashboards.widget.light.gradient_stops")} class="flex flex-wrap items-center gap-2">
        {() =>
          stops().map((c, i) => (
            <button
              type="button"
              class={[
                "size-9 rounded-full border border-black/10 shadow-xs outline-none transition-transform duration-150 hover:scale-110 focus-visible:ring-2 focus-visible:ring-focus active:scale-95 dark:border-white/15",
                selected() === i && "ring-2 ring-foreground ring-offset-2 ring-offset-surface",
              ]}
              style={{ "background-color": rgbCss(c) }}
              aria-label={t("dashboards.widget.light.gradient_stop", { n: count(i + 1), total: count(stops().length), color: rgbHex(c) })}
              aria-pressed={selected() === i ? "true" : "false"}
              disabled={off()}
              onClick={() => selected.set(i)}
              onKeyDown={(e: KeyboardEvent) => {
                // Alt + arrows move the stop along the strip (strip order, like the preview).
                if (!e.altKey || (e.key !== "ArrowLeft" && e.key !== "ArrowRight")) return;
                e.preventDefault();
                const by = e.key === "ArrowLeft" ? -1 : 1;
                edit(moveStop(stops(), i, by), i + by);
              }}
            />
          ))
        }
        <Button
          isIconOnly
          size="sm"
          variant="tertiary"
          aria-label={t("dashboards.widget.light.gradient_add")}
          isDisabled={off() || !canAddStop(stops(), max())}
          onPress={() => edit(addStop(stops(), max(), selected()), selected() + 1)}
        >
          <Icon icon={Plus} size={16} />
        </Button>
      </div>
      <div class="flex flex-col items-center gap-3">
        <HsWheel
          class="w-full max-w-[12rem]"
          value={rgbToHs(current())}
          disabled={off()}
          onCommit={(hs) => edit(setStop(stops(), selected(), hsToRgb(hs)))}
          label={t("dashboards.widget.light.gradient_stop_color", { n: count(selected() + 1) })}
        />
        <div dir="ltr" class="flex items-center gap-1">
          <Button
            isIconOnly
            size="sm"
            variant="tertiary"
            aria-label={t("dashboards.widget.light.gradient_earlier", { n: count(selected() + 1) })}
            isDisabled={off() || selected() === 0}
            onPress={() => edit(moveStop(stops(), selected(), -1), selected() - 1)}
          >
            <Icon icon={ChevronLeft} size={16} />
          </Button>
          <Button
            isIconOnly
            size="sm"
            variant="tertiary"
            aria-label={t("dashboards.widget.light.gradient_later", { n: count(selected() + 1) })}
            isDisabled={off() || selected() >= stops().length - 1}
            onPress={() => edit(moveStop(stops(), selected(), 1), selected() + 1)}
          >
            <Icon icon={ChevronRight} size={16} />
          </Button>
          <Button
            isIconOnly
            size="sm"
            variant="tertiary"
            aria-label={t("dashboards.widget.light.gradient_remove", { n: count(selected() + 1) })}
            isDisabled={off() || !canRemoveStop(stops())}
            onPress={() => edit(removeStop(stops(), selected()), selected() - 1)}
          >
            <Icon icon={Trash2} size={16} />
          </Button>
        </div>
      </div>
      {() =>
        hasModes() ? (
          <Pick
            label={t("dashboards.widget.light.gradient_mode")}
            items={modes().map((m) => ({ value: m, label: modeLabel(m) }))}
            value={mode()}
            isDisabled={off()}
            onChange={(v) => {
              mode.set(v);
              dirty.set(true);
            }}
          />
        ) : null
      }
      <div class="flex justify-end gap-2">
        {() =>
          dirty() ? (
            <Button size="sm" variant="ghost" isDisabled={busy()} onPress={reset}>
              {t("dashboards.widget.light.gradient_reset")}
            </Button>
          ) : null
        }
        <Button size="sm" variant="primary" isDisabled={off()} onPress={() => void apply()}>
          {t("dashboards.widget.light.gradient_apply")}
        </Button>
      </div>
    </div>
  );
}

/** WiZ: no local gradients; offer its multi-colour scenes instead. */
function MulticolorScenes(props: { entityId: string }) {
  const st = entity(props.entityId);
  const current = computed(() => String(st()?.attributes.effect ?? ""));
  return (
    <div class="flex flex-col gap-2">
      <span class={SECTION_TITLE}>{t("dashboards.widget.light.multicolor")}</span>
      <p class="text-xs text-muted">{t("dashboards.widget.light.multicolor_hint")}</p>
      <div role="group" aria-label={t("dashboards.widget.light.multicolor")} class="flex flex-wrap gap-1.5">
        {multicolorEffects(st()).map((fx) => (
          <Button
            size="sm"
            variant={current() === fx ? "primary" : "tertiary"}
            aria-pressed={current() === fx ? "true" : "false"}
            isDisabled={isUnavailable(st())}
            onPress={() => void callService("light", "turn_on", { entity_id: props.entityId, effect: fx })}
          >
            {current() === fx && <Icon icon={Sparkles} size={12} />}
            {fx}
          </Button>
        ))}
      </div>
    </div>
  );
}

/** Gradient editor for gradient lights, multi-colour scene shortcuts for WiZ, else nothing. */
export function GradientSection(props: { entityId: string }) {
  const st = entity(props.entityId);
  // Booleans, so state updates don't re-create the editor (and drop its edits).
  const isGradient = computed(() => gradientCapable(st()) > 0);
  const hasScenes = computed(() => multicolorEffects(st()).length > 0);
  return (
    <>
      {() =>
        isGradient() ? (
          <GradientEditor entityId={props.entityId} />
        ) : hasScenes() ? (
          <MulticolorScenes entityId={props.entityId} />
        ) : null
      }
    </>
  );
}
