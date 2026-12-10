// i18n: strict
// Live widget picker: every widget that fits the entity, rendered as a real (inert) preview; then size and options.
// Used by the dashboard editor (`widget` cards) and the entity dialog (the entity's default widget).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Segment } from "@rivetjs/ui/segment";
import { Check } from "lucide";
import type { Dict } from "../api/types.ts";
import { entity } from "../api/ws.ts";
import { SchemaForm } from "../components/SchemaForm.tsx";
import { deviceClass } from "./caps.ts";
import { resolveWidget, widgetDefaults, widgetsFor } from "./registry.ts";
import { presetFor, rulesFrom, type ThresholdRule } from "./sensor/thresholds.ts";
import { ThresholdEditor } from "./ThresholdEditor.tsx";
import { SIZE_LABEL, type WidgetChoice, type WidgetDef, type WidgetSize } from "./types.ts";
import { EntityWidget } from "./WidgetHost.tsx";
import { t } from "../lib/i18n.ts";

const PREVIEW_W: Record<WidgetSize, string> = {
  small: "w-[11rem]",
  medium: "w-[22rem]",
  large: "w-[22rem]",
};

export function WidgetPicker(props: { entityId: string; initial?: WidgetChoice | null; onChange: (choice: WidgetChoice) => void; idPrefix: string }) {
  const st = entity(props.entityId);
  const init = untrack(() => props.initial ?? null);
  const options = computed(() => widgetsFor(props.entityId, st()));
  const widget = signal<string>(untrack(() => resolveWidget(props.entityId, st(), init?.widget).id));
  const def = computed<WidgetDef>(() => options().find((w) => w.id === widget()) ?? options()[0]);
  const size = signal<string | number | null>(init?.size ?? untrack(def).defaultSize);
  const values = signal<Dict>({
    ...untrack(() => widgetDefaults(def(), st())),
    ...(init?.widget === untrack(def).id ? (init?.options ?? {}) : {}),
  });

  const pick = (w: WidgetDef) => {
    if (w.id === widget()) return;
    widget.set(w.id);
    size.set(w.defaultSize);
    values.set(widgetDefaults(w, st()));
  };
  const chosenSize = computed<WidgetSize>(() => (def().sizes.includes(size() as WidgetSize) ? (size() as WidgetSize) : def().defaultSize));

  clientEffect(() => {
    props.onChange({ widget: def().id, size: chosenSize(), options: values() });
  });

  return (
    <div class="flex flex-col gap-5">
      <div>
        <p class="mb-2 text-sm font-medium" id={`${props.idPrefix}-label`}>
          {t("dashboards.widget.picker.widget")}
        </p>
        <div role="radiogroup" aria-labelledby={`${props.idPrefix}-label`} class="-mx-1 flex snap-x gap-3 overflow-x-auto px-1 pb-2">
          {() =>
            options().map((w) => (
              <button
                type="button"
                role="radio"
                aria-checked={w.id === widget() ? "true" : "false"}
                aria-label={t("dashboards.widget.picker.option_label", { label: w.label, description: w.description })}
                class={[
                  "group/opt flex shrink-0 snap-start flex-col gap-2 rounded-2xl border-2 p-2 text-start outline-none transition-colors focus-visible:ring-2 focus-visible:ring-focus",
                  w.id === widget() ? "border-accent bg-accent-soft/40" : "border-transparent bg-surface-secondary hover:border-separator",
                ]}
                onClick={() => pick(w)}
              >
                <span class="flex items-center justify-between gap-2 px-1">
                  <span class="text-sm font-medium">{w.label}</span>
                  {w.id === widget() && <Icon icon={Check} size={14} class="text-accent" />}
                </span>
                <div class={["pointer-events-none select-none", PREVIEW_W[w.defaultSize]]} inert>
                  <EntityWidget entityId={props.entityId} widget={w.id} size={w.defaultSize} preview />
                </div>
              </button>
            ))
          }
        </div>
        <p class="text-xs text-muted">{def().description}</p>
      </div>

      {() =>
        def().sizes.length > 1
          ? untrack(() => (
              <div class="flex flex-col gap-2">
                <span class="text-sm font-medium">{t("dashboards.widget.picker.size")}</span>
                <Segment aria-label={t("dashboards.widget.picker.size_label")} size="sm" selectedKey={size} class="self-start">
                  {def().sizes.map((s) => (
                    <Segment.Item id={s}>{SIZE_LABEL[s]}</Segment.Item>
                  ))}
                </Segment>
              </div>
            ))
          : null
      }

      {() => {
        const d = def();
        return untrack(() =>
          d.options || d.customOptions?.length ? (
            <div class="flex flex-col gap-4">
              <span class="text-sm font-medium">{t("dashboards.widget.picker.options")}</span>
              {d.options && <SchemaForm schema={d.options} values={values} idPrefix={`${props.idPrefix}-${d.id}`} />}
              {d.customOptions?.includes("thresholds") && (
                <ThresholdEditor
                  rules={() => rulesFrom(values().rules, deviceClass(st()))}
                  preset={presetFor(deviceClass(st()))}
                  unit={st()?.attributes.unit_of_measurement}
                  onChange={(rules: ThresholdRule[]) => values.set({ ...values(), rules })}
                />
              )}
            </div>
          ) : null,
        );
      }}

      <div class="flex flex-col gap-2">
        <span class="text-sm font-medium">{t("dashboards.widget.picker.preview")}</span>
        <div class="rounded-2xl bg-surface-secondary p-3">
          <div class={["grid gap-3", chosenSize() === "small" ? "max-w-[12rem] grid-cols-1" : "max-w-[24rem] grid-cols-2"]}>
            {() => {
              const id = def().id;
              const s = chosenSize();
              return untrack(() => (
                <EntityWidget entityId={props.entityId} widget={id} size={s} options={values()} class={s === "small" ? "col-span-1" : "col-span-2"} />
              ));
            }}
          </div>
        </div>
      </div>
    </div>
  );
}
