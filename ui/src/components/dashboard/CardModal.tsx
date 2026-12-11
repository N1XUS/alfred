// i18n: strict
// Add / edit one dashboard card: a visual form per card type plus a JSON tab (for fields the form does not cover, e.g.
// `visibility`). Visibility has no builder (docs/design/ui-polish.md §1b): the form shows it in plain words with a
// "Change with Alfred" shortcut. Unknown card fields are kept.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack, type Signal } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { Switch } from "@rivetjs/ui/switch";
import { Tabs } from "@rivetjs/ui/tabs";
import { TextArea } from "@rivetjs/ui/textarea";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { Eye, Sparkles } from "lucide";
import { areas, entityName } from "../../api/store.ts";
import type { DashboardCard, DashboardCardType, StatPeriod, State } from "../../api/types.ts";
import { entity, entityIds } from "../../api/ws.ts";
import { formatState } from "../../lib/format.ts";
import { t, tOr } from "../../lib/i18n.ts";
import { badgeIds, badgesFromIds, describeVisibility, hasVisibility } from "../../lib/visibility.ts";
import { getWidget } from "../../widgets/registry.ts";
import type { WidgetChoice } from "../../widgets/types.ts";
import { WidgetPicker } from "../../widgets/WidgetPicker.tsx";
import { FIELD } from "../common.tsx";
import { EntityField } from "../EntityField.tsx";
import { createJsonMode, JsonPane } from "../JsonPane.tsx";
import { Pick } from "../Pick.tsx";
import { SuggestInput } from "../SuggestInput.tsx";

/** Card types in picker order; label `dashboards.card_modal.type.<type>`, hint `dashboards.card_modal.type_hint.<type>`. */
const CARD_TYPES: DashboardCardType[] = ["tile", "widget", "heading", "kpi", "activity", "entities", "area", "sensor_graph", "statistics", "energy", "map", "markdown"];

/** Picker items (translated: call while rendering). */
const periods = (): { value: StatPeriod; label: string }[] =>
  (["hour", "day", "week", "month"] as StatPeriod[]).map((value) => ({ value, label: t(`dashboards.card_modal.period.${value}`) }));
const compareLabel = (p: StatPeriod): string => t(`dashboards.card_modal.compare.${p}`);
const compares = (): { value: StatPeriod; label: string }[] =>
  (["day", "week", "month", "hour"] as StatPeriod[]).map((value) => ({ value, label: compareLabel(value) }));
const hourItems = () => [
  ...[6, 12, 24].map((n) => ({ value: String(n), label: t("dashboards.card_modal.last_hours", { n }) })),
  { value: "48", label: t("dashboards.card_modal.last_days", { n: 2 }) },
  { value: "168", label: t("dashboards.card_modal.last_week") },
];
const NEEDS_ENTITIES = new Set(["tile", "entities", "sensor_graph", "statistics"]);
const ONE_ENTITY = new Set(["widget", "kpi"]);

export function cardTypeLabel(kind: string): string {
  return (CARD_TYPES as string[]).includes(kind) ? t(`dashboards.card_modal.type.${kind}`) : kind;
}

export function cardSummary(c: DashboardCard): string {
  const names = (ids: string[]) => {
    const shown = ids.slice(0, 3).map((id) => entityName(id)).join(", ");
    return ids.length > 3 ? t("dashboards.card_modal.names_more", { names: shown, n: ids.length - 3 }) : shown;
  };
  switch (c.type) {
    case "markdown":
      return (c.content ?? "").split("\n")[0].slice(0, 80) || t("dashboards.card_modal.empty_text");
    case "area":
      return areas().find((a) => a.id === (c.area_id ?? c.entities?.[0]))?.name ?? (c.area_id || t("dashboards.card_modal.no_area"));
    case "energy":
      return t("dashboards.card_modal.todays_energy");
    case "widget":
      if (!c.entity) return t("dashboards.kpi.no_entity");
      return t(c.size ? "dashboards.card_modal.summary_widget_size" : "dashboards.card_modal.summary_widget", {
        entity: entityName(c.entity),
        widget: getWidget(c.widget)?.label ?? t("dashboards.card_modal.default_widget"),
        size: c.size ? tOr(`dashboards.widget.size.${c.size}`, c.size) : "",
      });
    case "heading": {
      const ids = badgeIds(c.badges ?? c.entities);
      return ids.length
        ? t("dashboards.card_modal.summary_chips", { names: names(ids) })
        : c.heading_style === "subtitle"
          ? t("dashboards.card_modal.style_subtitle")
          : t("dashboards.card_modal.style_title");
    }
    case "kpi":
      return c.entity
        ? t("dashboards.card_modal.summary_pair", { a: entityName(c.entity), b: compareLabel(c.period ?? "day") })
        : t("dashboards.kpi.no_entity");
    case "map":
      return c.entities?.length ? names(c.entities) : t("dashboards.card_modal.everyone");
    case "activity": {
      const area = c.area_id ? (areas().find((a) => a.id === c.area_id)?.name ?? c.area_id) : "";
      const what = [area, names(c.entities ?? [])].filter(Boolean).join(" · ") || t("dashboards.card_modal.everything");
      return t(c.alfred === false ? "dashboards.card_modal.summary_activity" : "dashboards.card_modal.summary_activity_alfred", { what, hours: c.hours ?? 24 });
    }
    default: {
      const ids = c.entities ?? [];
      if (!ids.length) return t("dashboards.card_modal.no_entities");
      return c.type === "statistics" && c.period
        ? t("dashboards.card_modal.summary_pair", { a: names(ids), b: tOr(`dashboards.card_modal.period_short.${c.period}`, c.period) })
        : names(ids);
    }
  }
}

/** Plain-language visibility of a card / view / badge for the editor. */
export function visibilityText(conditions: unknown, userName: (id: string) => string): string {
  return describeVisibility(conditions, {
    entity: (id) => entityName(id),
    user: userName,
    state: (id, s) => {
      const st = entity(id)();
      return formatState({ ...(st ?? { entity_id: id, attributes: {} }), entity_id: id, state: s } as State).toLowerCase();
    },
  });
}

export function CardModal(props: {
  open: Signal<boolean>;
  card: DashboardCard | null;
  onCommit: (c: DashboardCard) => void;
  /** Hand the card's visibility to Alfred (prefills the chat). */
  onAsk: () => void;
  userName: (id: string) => string;
}) {
  const initial = untrack(() => props.card);
  /** The card as loaded / last applied from JSON: fields the form does not edit ride along. */
  const card = signal<DashboardCard>(initial ? structuredClone(initial) : { type: "tile", entities: [] });
  const type = signal<string>("tile");
  const title = signal("");
  const areaId = signal("");
  const period = signal<string>("day");
  const oneEntity = signal("");
  const widgetChoice = signal<WidgetChoice | null>(null);
  const headingStyle = signal("title");
  const hours = signal("24");
  const alfred = signal(true);
  const invert = signal(false);
  const showZones = signal(true);
  const tab = signal<string>("visual");
  /** Bumped when JSON is applied, so the visual form rebuilds from the new values. */
  const version = signal(0);
  const patch = (p: Partial<DashboardCard>) => card.set({ ...card(), ...p });

  const load = (c: DashboardCard) => {
    card.set(c);
    type.set(String(c.type ?? "tile"));
    title.set(String(c.title ?? ""));
    areaId.set(String(c.area_id ?? (c.type === "area" ? (c.entities?.[0] ?? "") : "")));
    period.set(String(c.period ?? "day"));
    oneEntity.set(String(c.entity ?? (c.type === "kpi" ? (c.entities?.[0] ?? "") : "")));
    widgetChoice.set(null);
    headingStyle.set(c.heading_style === "subtitle" ? "subtitle" : "title");
    hours.set(String(c.hours ?? 24));
    alfred.set(c.alfred !== false);
    invert.set(c.invert === true);
    showZones.set(c.zones !== false);
  };
  load(untrack(card));

  /** The card from the form (no checks). */
  const assemble = (): DashboardCard => {
    const kind = type() as DashboardCardType;
    const c: DashboardCard = { ...card(), type: kind, title: title().trim() || undefined };
    if (!c.title) delete c.title;
    if (kind === "area" || kind === "activity") {
      c.area_id = areaId() || undefined;
      // Older dashboards kept the area id in `entities`.
      if (kind === "area" && c.area_id && c.entities?.length === 1 && c.entities[0] === c.area_id) delete c.entities;
    }
    if (c.area_id === undefined || (kind !== "area" && kind !== "activity")) delete c.area_id;
    if (kind === "statistics" || kind === "kpi") c.period = period() as StatPeriod;
    else delete c.period;
    if (ONE_ENTITY.has(kind)) {
      c.entity = oneEntity() || undefined;
      if (!c.entity) delete c.entity;
      delete c.entities;
    } else delete c.entity;
    if (kind === "widget") {
      const w = widgetChoice();
      if (w) {
        c.widget = w.widget;
        c.size = w.size;
        c.options = w.options;
      }
    } else {
      delete c.widget;
      delete c.size;
      delete c.options;
    }
    if (kind === "heading") {
      if (headingStyle() === "subtitle") c.heading_style = "subtitle";
      else delete c.heading_style;
      if (!c.badges?.length) delete c.badges;
    } else {
      delete c.heading_style;
      delete c.badges;
    }
    if (kind === "activity") {
      const h = Number(hours());
      if (h && h !== 24) c.hours = h;
      else delete c.hours;
      if (alfred()) delete c.alfred;
      else c.alfred = false;
    } else {
      delete c.hours;
      delete c.alfred;
      delete c.limit;
    }
    if (kind === "kpi" && invert()) c.invert = true;
    else delete c.invert;
    if (kind === "map" && !showZones()) c.zones = false;
    else delete c.zones;
    if (kind !== "markdown") delete c.content;
    if (Array.isArray(c.entities) && !c.entities.length && !NEEDS_ENTITIES.has(kind)) delete c.entities;
    return c;
  };

  const json = createJsonMode<DashboardCard>({
    build: assemble,
    apply: (v) => {
      load(v);
      version.update((n) => n + 1);
    },
    validate: (v) => {
      if (!v || typeof v !== "object" || Array.isArray(v)) throw new Error(t("dashboards.card_modal.json_not_object"));
      const kind = (v as { type?: unknown }).type;
      if (typeof kind !== "string" || !kind) throw new Error(t("dashboards.card_modal.json_no_type"));
      const vis = (v as { visibility?: unknown }).visibility;
      if (vis !== undefined && !Array.isArray(vis)) throw new Error(t("dashboards.card_modal.json_bad_visibility"));
      return v as DashboardCard;
    },
  });
  const selectTab = (key: string | number) => {
    const next = String(key);
    if (next === tab()) return;
    if (next === "json") json.open();
    else if (!json.leave()) return;
    tab.set(next);
  };

  const commit = () => {
    if (tab() === "json" && !json.leave()) return;
    const c = assemble();
    if (c.type === "widget" && (!c.entity || !entityIds().includes(c.entity))) return void toast.warning(t("dashboards.card_modal.need_entity"));
    if (c.type === "kpi" && !c.entity) return void toast.warning(t("dashboards.card_modal.need_entity"));
    if (NEEDS_ENTITIES.has(c.type) && !(c.entities ?? []).length) return void toast.warning(t("dashboards.card_modal.need_entities"));
    if (c.type === "area" && !c.area_id) return void toast.warning(t("dashboards.card_modal.need_area"));
    if (c.type === "heading" && !c.title) return void toast.warning(t("dashboards.card_modal.need_heading_title"));
    props.onCommit(c);
  };

  const shownWhen = computed(() => {
    version();
    return visibilityText(card().visibility, props.userName);
  });

  const areaItems = (any: string) => [{ value: "", label: any }, ...areas().map((a) => ({ value: a.id, label: a.name }))];

  const form = (kind: string) => {
    if (kind === "markdown")
      return (
        <div class="flex flex-col gap-1">
          <span class="text-sm font-medium">{t("dashboards.card_modal.markdown_label")}</span>
          <TextArea
            variant={FIELD}
            aria-label={t("dashboards.card_modal.markdown_aria")}
            class="min-h-[8rem] w-full font-mono text-sm"
            value={() => card().content ?? ""}
            onInput={(e) => patch({ content: e.currentTarget.value })}
          />
        </div>
      );
    if (kind === "area") return <Pick variant={FIELD} label={t("dashboards.card_modal.area")} items={areaItems(t("dashboards.card_modal.choose_area"))} value={areaId} />;
    if (kind === "energy") return <p class="text-sm text-muted">{t("dashboards.card_modal.energy_hint")}</p>;
    if (kind === "heading")
      return (
        <div class="flex flex-col gap-4">
          <Pick
            variant={FIELD}
            label={t("dashboards.card_modal.style")}
            items={[
              { value: "title", label: t("dashboards.card_modal.style_title") },
              { value: "subtitle", label: t("dashboards.card_modal.style_subtitle") },
            ]}
            value={headingStyle}
          />
          <div class="flex flex-col gap-2">
            <span class="text-sm font-medium">{t("dashboards.card_modal.chips_optional")}</span>
            <EntityField
              multiple
              variant="chips"
              strict
              emptyText={t("dashboards.card_modal.no_chips")}
              placeholder={t("dashboards.card_modal.search_placeholder", { example: "sensor.living_temperature" })}
              value={() => badgeIds(card().badges ?? card().entities)}
              onChange={(v) => {
                const ids = Array.isArray(v) ? v : [];
                const c = { ...card(), badges: badgesFromIds(ids, card().badges) };
                delete c.entities;
                card.set(c);
              }}
            />
          </div>
        </div>
      );
    if (kind === "kpi")
      return (
        <div class="flex flex-col gap-4">
          <EntityField
            placeholder={t("dashboards.card_modal.search_placeholder", { example: "sensor.energy_today" })}
            filter={(id) => id.startsWith("sensor.") || Number.isFinite(Number(entity(id)()?.state))}
            value={() => oneEntity()}
            onChange={(v) => oneEntity.set(typeof v === "string" ? v : "")}
          />
          <Pick variant={FIELD} label={t("dashboards.card_modal.compare_label")} items={compares()} value={period} />
          <Switch isSelected={invert} label={t("dashboards.card_modal.invert")} />
          <p class="text-xs text-muted">{t("dashboards.card_modal.kpi_hint")}</p>
        </div>
      );
    if (kind === "activity")
      return (
        <div class="flex flex-col gap-4">
          <Pick variant={FIELD} label={t("dashboards.card_modal.room_optional")} items={areaItems(t("dashboards.card_modal.any_room"))} value={areaId} />
          <EntityPicker label={t("dashboards.card_modal.entities_optional")} value={() => card().entities ?? []} onChange={(ids) => patch({ entities: ids })} />
          <Pick variant={FIELD} label={t("dashboards.card_modal.how_far_back")} items={hourItems()} value={hours} />
          <Switch isSelected={alfred} label={t("dashboards.card_modal.include_alfred")} />
        </div>
      );
    if (kind === "map")
      return (
        <div class="flex flex-col gap-4">
          <EntityPicker
            label={t("dashboards.card_modal.people_optional")}
            value={() => card().entities ?? []}
            onChange={(ids) => patch({ entities: ids })}
          />
          <Switch isSelected={showZones} label={t("dashboards.card_modal.show_zones")} />
          <p class="text-xs text-muted">{t("dashboards.card_modal.map_hint")}</p>
        </div>
      );
    if (kind === "widget")
      return (
        <div class="flex flex-col gap-4">
          <SuggestInput
            label={t("dashboards.card_modal.entity")}
            options={entityIds().map((id) => ({ id, label: entityName(id) }))}
            placeholder={t("dashboards.card_modal.search_placeholder", { example: "climate.living_room" })}
            value={oneEntity()}
            onChange={(v) => oneEntity.set(v)}
          />
          {() => {
            const id = oneEntity();
            if (!entityIds().includes(id)) return <p class="text-xs text-muted">{t("dashboards.card_modal.pick_entity_first")}</p>;
            return untrack(() => (
              <WidgetPicker
                entityId={id}
                idPrefix={`card-${id}`}
                initial={card().entity === id && card().widget ? { widget: card().widget!, size: card().size, options: card().options } : null}
                onChange={(w) => widgetChoice.set(w)}
              />
            ));
          }}
        </div>
      );
    return (
      <div class="flex flex-col gap-4">
        {kind === "statistics" && <Pick variant={FIELD} label={t("dashboards.card_modal.period_label")} items={periods()} value={period} />}
        <EntityPicker
          value={() => card().entities ?? []}
          onChange={(ids) => patch({ entities: ids })}
          numericOnly={kind === "sensor_graph" || kind === "statistics"}
        />
      </div>
    );
  };

  return (
    <Modal.Content isOpen={props.open} size={type() === "widget" ? "lg" : "md"} scroll="inside">
      <Modal.Header>
        <Modal.Heading>{initial ? t("dashboards.editor.card_edit") : t("dashboards.editor.add_card")}</Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        <Tabs class="w-full" selectedKey={tab()} onSelectionChange={selectTab}>
          <Tabs.List aria-label={t("dashboards.card_modal.editor_mode")}>
            <Tabs.Tab id="visual">{t("dashboards.card_modal.visual")}</Tabs.Tab>
            {/* i18n-ignore */}
            <Tabs.Tab id="json">JSON</Tabs.Tab>
          </Tabs.List>
          <Tabs.Panel id="visual" class="pt-4">
            {() => {
              version();
              return untrack(() => (
                <div class="flex flex-col gap-4">
                  <Pick variant={FIELD} label={t("dashboards.card_modal.card_type")} items={CARD_TYPES.map((value) => ({ value, label: cardTypeLabel(value) }))} value={type} />
                  <p class="-mt-2 text-xs text-muted">{tOr(`dashboards.card_modal.type_hint.${type()}`, "")}</p>
                  <TextField variant={FIELD} label={type() === "heading" ? t("dashboards.card_modal.title") : t("dashboards.card_modal.title_optional")} value={title} />
                  {() => {
                    const kind = type();
                    return untrack(() => form(kind));
                  }}
                </div>
              ));
            }}
          </Tabs.Panel>
          <Tabs.Panel id="json" class="pt-4">
            {() => <JsonPane mode={json} label={t("dashboards.card_modal.json_label")} class="min-h-[18rem]" status={t("dashboards.card_modal.json_status")} />}
          </Tabs.Panel>
        </Tabs>
        <div class="mt-4 flex flex-wrap items-center gap-2 rounded-xl bg-surface-secondary px-3 py-2.5">
          <Icon icon={Eye} size={14} class="shrink-0 text-muted" />
          <p class="min-w-0 flex-1 text-sm">
            <span class={hasVisibility(card()) ? "text-foreground" : "text-muted"}>{shownWhen()}</span>
          </p>
          <Button size="sm" variant="ghost" onPress={() => props.onAsk()}>
            <Icon icon={Sparkles} size={14} />
            {t("dashboards.card_modal.change_with_alfred")}
          </Button>
        </div>
      </Modal.Body>
      <Modal.Footer>
        <Button slot="close" variant="secondary">
          {t("common.action.cancel")}
        </Button>
        <Button variant="primary" onPress={commit}>
          {initial ? t("dashboards.card_modal.apply") : t("common.action.add")}
        </Button>
      </Modal.Footer>
    </Modal.Content>
  );
}

/** Ordered entity list with an autocomplete input. */
function EntityPicker(props: { value: () => string[]; onChange: (ids: string[]) => void; numericOnly?: boolean; label?: string }) {
  return (
    <div class="flex flex-col gap-2">
      <span class="text-sm font-medium">{props.label ?? t("dashboards.card_modal.entities")}</span>
      <EntityField
        multiple
        reorder
        strict
        emptyText={t("dashboards.card_modal.no_entities_yet")}
        placeholder={t("dashboards.card_modal.search_placeholder", { example: "light.kitchen" })}
        filter={(id) => !props.numericOnly || Number.isFinite(Number(entity(id)()?.state)) || id.startsWith("sensor.")}
        value={props.value}
        onChange={(v) => props.onChange(Array.isArray(v) ? v : [])}
      />
    </div>
  );
}
