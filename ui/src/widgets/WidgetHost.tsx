// i18n: strict
// Renders one entity through the widget registry: explicit widget (dashboard card) > entity default > domain default.
import { computed, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import type { Dict } from "../api/types.ts";
import { entity } from "../api/ws.ts";
import { SIZE_SPAN } from "./parts.tsx";
import { entityChoice, ensurePrefs } from "./prefs.ts";
import { resolveOptions, resolveSize, resolveWidget } from "./registry.ts";
import type { WidgetSize } from "./types.ts";

interface EntityWidgetProps {
  entityId: string;
  /** Dashboard card override; when absent the entity default (or domain default) is used. */
  widget?: string;
  size?: WidgetSize;
  options?: Dict;
  /** Picker previews: no grid span, no chosen-default lookup. */
  preview?: boolean;
  class?: string;
}

export function EntityWidget(props: EntityWidgetProps) {
  const st = entity(props.entityId);
  clientEffect(() => {
    if (!props.preview) void ensurePrefs();
  });
  /** Entity default applies when the card does not name a widget. */
  const choice = computed(() => (props.widget || props.preview ? undefined : entityChoice(props.entityId)));
  // Only the capability-relevant identity of the state matters here; re-resolve when the entity appears / changes shape.
  const def = computed(() => resolveWidget(props.entityId, st(), props.widget ?? choice()?.widget));
  const size = computed(() => resolveSize(def(), props.size ?? choice()?.size));
  const options = computed(() => resolveOptions(def(), st(), choice()?.widget === def().id ? choice()?.options : undefined, props.options));
  return (
    <div class={[props.preview ? "h-full" : SIZE_SPAN[size()], props.class]} data-widget-host={def().id}>
      {() => {
        const d = def();
        return untrack(() => {
          const Comp = d.component;
          return <Comp entityId={props.entityId} size={size()} options={options()} preview={props.preview} />;
        });
      }}
    </div>
  );
}
