// i18n: strict
// Shared building blocks of widgets: the card frame, the icon + name header and small helpers.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { domainOf, entityName, isUnavailable, registryById } from "../api/store.ts";
import type { State } from "../api/types.ts";
import { entity } from "../api/ws.ts";
import { EntityToggle, TOGGLE_DOMAINS, toggle } from "../components/controls.tsx";
import { openEntity } from "../components/entityDialog.ts";
import { formatNumber, formatState, isActive, stateWord } from "../lib/format.ts";
import { entityIcon } from "../lib/icons.ts";
import type { WidgetSize } from "./types.ts";
import { t, tOr } from "../lib/i18n.ts";

/** Grid spans per size (the grid uses `grid-flow-row-dense`). */
export const SIZE_SPAN: Record<WidgetSize, string> = {
  small: "col-span-1",
  medium: "col-span-2",
  large: "col-span-2 row-span-2",
};

const SIZE_MIN_H: Record<WidgetSize, string> = {
  small: "min-h-[8.5rem]",
  medium: "min-h-[8.5rem]",
  large: "min-h-[18rem]",
};

/** Accent of an active entity's icon bubble, per domain. */
function bubbleTone(st: State | undefined): string {
  if (isUnavailable(st) || !isActive(st)) return "bg-default text-muted";
  const domain = domainOf(st!.entity_id);
  if (domain === "light") return "bg-warning-soft text-warning-soft-foreground";
  if (domain === "climate") return st!.state === "cool" ? "bg-accent-soft text-accent-soft-foreground" : "bg-danger-soft text-danger-soft-foreground";
  if (domain === "lock") return "bg-danger-soft text-danger-soft-foreground";
  if (domain === "binary_sensor") return "bg-warning-soft text-warning-soft-foreground";
  return "bg-accent-soft text-accent-soft-foreground";
}

/** Rounded card every widget sits in. */
export function WidgetFrame(props: { entityId: string; size: WidgetSize; widget: string; children?: Content; class?: string; style?: Record<string, string> }) {
  const st = entity(props.entityId);
  return (
    <div
      class={[
        "group relative flex h-full flex-col gap-3 overflow-hidden rounded-[1.375rem] border bg-surface p-4 shadow-xs transition-[box-shadow,border-color,background-color,transform] duration-200 hover:-translate-y-px hover:shadow-md motion-reduce:hover:translate-y-0",
        SIZE_MIN_H[props.size],
        isActive(st()) ? "border-separator-secondary" : "border-separator",
        isUnavailable(st()) && "opacity-60",
        props.class,
      ]}
      style={props.style}
      data-domain={domainOf(props.entityId)}
      data-widget={props.widget}
      data-size={props.size}
      data-active={isActive(st()) ? "true" : "false"}
    >
      {props.children}
    </div>
  );
}

/** Icon bubble (toggles toggleable domains, else opens the detail), name + state line, optional switch. */
export function WidgetHeader(props: { entityId: string; subtitle?: string; showToggle?: boolean; tone?: string; trailing?: Content }) {
  const st = entity(props.entityId);
  const domain = domainOf(props.entityId);
  const name = computed(() => entityName(props.entityId, st()));
  const icon = computed(() => entityIcon(props.entityId, st(), registryById().get(props.entityId)?.icon));
  const toggles = TOGGLE_DOMAINS.has(domain);
  const open = () => openEntity(props.entityId);
  return (
    <>
      <div class="flex items-start justify-between gap-2">
        <button
          type="button"
          data-bubble
          class={[
            "flex size-10 shrink-0 items-center justify-center rounded-xl outline-none transition-[background-color,color,box-shadow] duration-300 focus-visible:ring-2 focus-visible:ring-focus",
            props.tone ?? bubbleTone(st()),
          ]}
          aria-label={toggles ? t("dashboards.widget.parts.toggle", { name: name() }) : t("dashboards.widget.parts.open", { name: name() })}
          onClick={() => (toggles ? toggle(st()) : open())}
        >
          <Icon icon={icon()} size={20} />
        </button>
        {props.trailing}
        {(props.showToggle ?? toggles) && (
          <div class="shrink-0 pt-1.5">
            <EntityToggle state={st} label={name()} size="sm" />
          </div>
        )}
      </div>
      <EntityTitle entityId={props.entityId} subtitle={props.subtitle} />
    </>
  );
}

/** Name + state line; a button that opens the detail dialog. */
export function EntityTitle(props: { entityId: string; subtitle?: string; class?: string }) {
  const st = entity(props.entityId);
  const name = computed(() => entityName(props.entityId, st()));
  return (
    <button
      type="button"
      class={["-mt-1 min-w-0 rounded-md text-start outline-none focus-visible:ring-2 focus-visible:ring-focus", props.class]}
      onClick={() => openEntity(props.entityId)}
    >
      <span class="block truncate text-[0.9375rem] font-medium tracking-[-0.01em] text-foreground" title={name()}>
        {name()}
      </span>
      <span class="block truncate text-xs text-muted">{props.subtitle ?? formatState(st())}</span>
    </button>
  );
}

// Symbols and abbreviations, the same in every language.
// i18n-ignore
const DEVICE_CLASS_SYMBOL: Record<string, string> = { pm25: "PM2.5", pm10: "PM10", pm1: "PM1", co2: "CO₂", volatile_organic_compounds: "VOC" };

/** Device class in words: `dashboards.widget.device_class.<dc>` when the catalog has it, else prettified. */
export function deviceClassLabel(dc: string | undefined): string {
  if (!dc) return t("dashboards.widget.device_class.sensor");
  return DEVICE_CLASS_SYMBOL[dc] ?? tOr(`dashboards.widget.device_class.${dc}`, dc.replace(/_/g, " ").replace(/^\w/, (c) => c.toUpperCase()));
}

/** A mode / preset value ("eco", "fan_only") in words: `dashboards.widget.mode.<m>` when the catalog has it, else the shared state word. */
export const modeWord = (m: string) => tOr(`dashboards.widget.mode.${m}`, stateWord(m));

export const clamp = (v: number, min: number, max: number) => Math.min(max, Math.max(min, v));
export const roundStep = (v: number, step: number) => Math.round(v / step) * step;
export const fmtTemp = (v: number | undefined) => (v === undefined ? "–" : `${formatNumber(v, 1)}°`);
