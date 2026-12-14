// i18n: strict
// Per-entity default widget ("show this thermostat as a dial everywhere").
// Storage, in order of preference:
//  1. Entity registry `options.ui` = { widget, widget_size, widget_options } via PATCH /api/entities/{id}
//     — used as soon as the hub serves `options` on entity entries (hub change pending).
//  2. Fallback that works with today's hub: a reserved, hidden dashboard document `_entity_widgets`
//     (PUT /api/dashboards/_entity_widgets, admin) holding { entities: { [entity_id]: WidgetChoice } }.
//     Dashboards whose id starts with "_" are never listed as dashboards.
import { computed, signal } from "@rivetjs/reactivity";
import { api } from "../api/client.ts";
import { attempt, registry, registryById, upsertRegistry } from "../api/store.ts";
import type { Dashboard, Dict } from "../api/types.ts";
import type { WidgetChoice, WidgetSize } from "./types.ts";
import { t } from "../lib/i18n.ts";

const PREFS_DOC_ID = "_entity_widgets";

/** Internal documents stored next to dashboards (never shown as dashboards). */
export const isInternalDashboard = (d: { id: string }) => d.id.startsWith("_");

const kvPrefs = signal<Record<string, WidgetChoice>>({});
export const prefsLoaded = signal(false);
let loading: Promise<void> | null = null;

/** Where choices are stored: the registry once the hub supports entity `options`, else the kv document. */
export const prefsBackend = computed<"registry" | "kv">(() => (registry().some((e) => e.options !== undefined) ? "registry" : "kv"));

function fromRegistry(ui: Dict | undefined): WidgetChoice | undefined {
  if (!ui || typeof ui.widget !== "string" || !ui.widget) return undefined;
  return {
    widget: ui.widget,
    size: typeof ui.widget_size === "string" ? (ui.widget_size as WidgetSize) : undefined,
    options: ui.widget_options && typeof ui.widget_options === "object" ? (ui.widget_options as Dict) : undefined,
  };
}

/** The entity's default widget choice (reactive), or undefined for the domain default. */
export function entityChoice(entityId: string): WidgetChoice | undefined {
  if (prefsBackend() === "registry") return fromRegistry(registryById().get(entityId)?.options?.ui);
  return kvPrefs()[entityId];
}

function parseDoc(d: Dashboard | undefined): Record<string, WidgetChoice> {
  const raw = d?.entities;
  if (!raw || typeof raw !== "object") return {};
  const out: Record<string, WidgetChoice> = {};
  for (const [id, v] of Object.entries(raw as Record<string, unknown>)) {
    const c = v as WidgetChoice;
    if (c && typeof c.widget === "string") out[id] = { widget: c.widget, size: c.size, options: c.options };
  }
  return out;
}

/** Load the kv fallback once (idempotent; cheap to call from every widget). A failed load is retried on the next call. */
export function ensurePrefs(): Promise<void> {
  if (!loading) {
    loading = api
      .dashboards()
      .then((list) => {
        kvPrefs.set(parseDoc((Array.isArray(list) ? list : []).find((d) => d.id === PREFS_DOC_ID)));
      })
      .catch(() => {
        loading = null;
      })
      .finally(() => prefsLoaded.set(true));
  }
  return loading!;
}

/** Save (or clear with null) the entity's default widget. Returns success; errors are toasted. */
export async function saveEntityChoice(entityId: string, choice: WidgetChoice | null): Promise<boolean> {
  const ok = await attempt(async () => {
    if (prefsBackend() === "registry") {
      const ui = choice
        ? {
            widget: choice.widget,
            widget_size: choice.size ?? null,
            widget_options: choice.options ?? {},
          }
        : null;
      const existing = registryById().get(entityId)?.options ?? {};
      const updated = await api.updateEntity(entityId, {
        options: { ...existing, ui },
      });
      upsertRegistry(updated);
      return true;
    }
    // kv: re-read the document so parallel edits of other entities are kept.
    const list = await api.dashboards();
    const doc = (Array.isArray(list) ? list : []).find((d) => d.id === PREFS_DOC_ID);
    const entities = { ...parseDoc(doc) };
    if (choice)
      entities[entityId] = {
        widget: choice.widget,
        ...(choice.size ? { size: choice.size } : {}),
        ...(choice.options && Object.keys(choice.options).length ? { options: choice.options } : {}),
      };
    else delete entities[entityId];
    await api.saveDashboard({
      id: PREFS_DOC_ID,
      title: "Entity widgets (internal)", // i18n-ignore
      icon: null,
      views: [],
      ...(doc ?? {}),
      entities,
    } as Dashboard);
    kvPrefs.set(entities);
    return true;
  }, t("dashboards.widget.prefs.save_failed"));
  return ok ?? false;
}
