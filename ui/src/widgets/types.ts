// i18n: strict
// Widget system types: a widget is one way to show and control an entity on a dashboard.
import type { Component } from "@rivetjs/runtime/dom";
import type { Dict, JSONSchema, State } from "../api/types.ts";
import { t } from "../lib/i18n.ts";

/** Grid footprint: small = 1×1 cell, medium = 2 columns, large = 2 columns × 2 rows. */
export type WidgetSize = "small" | "medium" | "large";
/** Size names, translated when read: read them while rendering. */
export const SIZE_LABEL: Record<WidgetSize, string> = {
  get small() {
    return t("dashboards.widget.size.small");
  },
  get medium() {
    return t("dashboards.widget.size.medium");
  },
  get large() {
    return t("dashboards.widget.size.large");
  },
};

export interface WidgetProps {
  entityId: string;
  size: WidgetSize;
  /** Resolved options: schema defaults, then the entity default, then the dashboard card override. */
  options: Dict;
  /** Rendered inside a picker preview: no side effects such as history fetches beyond what is shown. */
  preview?: boolean;
}

/** Custom option editors that a JSON schema cannot express. */
type CustomOptionEditor = "thresholds";

export interface WidgetDef {
  /** Stable id stored in preferences and dashboard cards, e.g. `climate.dial`. */
  id: string;
  label: string;
  description: string;
  /** Entity domains it can show. `*` = any domain. */
  domains: string[];
  /** Restrict to these device classes (sensor / binary_sensor). */
  deviceClasses?: string[];
  /** Capability predicate over the current state; absent = always applicable for the domain. */
  supports?: (st: State | undefined) => boolean;
  sizes: WidgetSize[];
  defaultSize: WidgetSize;
  /** Domain default (current behaviour); a predicate picks it per entity. */
  isDefault?: boolean | ((st: State | undefined) => boolean);
  /** Per-widget options, rendered with SchemaForm (object schema). */
  options?: JSONSchema;
  /** Extra option editors next to the schema form. */
  customOptions?: CustomOptionEditor[];
  /** Default values of custom options, per entity (e.g. threshold presets by device class). */
  customDefaults?: (st: State | undefined) => Dict;
  /** Heavy widgets live in their own chunk (loaded on first render). */
  lazy?: boolean;
  component: Component<WidgetProps>;
}

/** Stored choice: entity default (registry / kv) or a dashboard card override. */
export interface WidgetChoice {
  widget: string;
  size?: WidgetSize;
  options?: Dict;
}
