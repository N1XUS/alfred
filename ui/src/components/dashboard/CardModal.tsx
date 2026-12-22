// i18n: strict
// Add / edit one dashboard card: a visual form per card type plus a JSON tab (for fields the form does not cover, e.g.
// `visibility`). Visibility has no builder (docs/design/ui-polish.md §1b): the form shows it in plain words with a
// "Change with Alfred" shortcut. Unknown card fields are kept.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack, type Signal } from "@rivetjs/reactivity";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { Spinner } from "@rivetjs/ui/spinner";
import { Switch } from "@rivetjs/ui/switch";
import { Tabs } from "@rivetjs/ui/tabs";
import { TextArea } from "@rivetjs/ui/textarea";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ToggleButton } from "@rivetjs/ui/toggle-button";
import { ToggleButtonGroup } from "@rivetjs/ui/toggle-button-group";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { ArrowDown, ArrowUp, Eye, LayoutGrid, Pencil, Plus, Puzzle, ShieldAlert, Sparkles, Trash2 } from "lucide";
import { areas, entityName } from "../../api/store.ts";
import type { DashboardCard, DashboardCardType, StatPeriod, State } from "../../api/types.ts";
import { entity, entityIds } from "../../api/ws.ts";
import { formatState } from "../../lib/format.ts";
import { t, tOr } from "../../lib/i18n.ts";
import { badgeIds, badgesFromIds, describeVisibility, hasVisibility } from "../../lib/visibility.ts";
import { isStack, MAX_DEPTH, move, STACK_TYPES } from "../../lib/sections.ts";
import { customTag } from "../../lib/hass.ts";
import { ensureResources, registeredCards, resourceLoad, stubConfig } from "../../lib/customCards.ts";
import { getWidget } from "../../widgets/registry.ts";
import type { WidgetChoice } from "../../widgets/types.ts";
import { WidgetPicker } from "../../widgets/WidgetPicker.tsx";
import { Empty, FIELD } from "../common.tsx";
import { EntityField } from "../EntityField.tsx";
import { firstKey } from "../toggleClasses.ts";
import { createJsonMode, JsonPane } from "../JsonPane.tsx";
import { Pick } from "../Pick.tsx";
import { SuggestInput } from "../SuggestInput.tsx";
import { HaCardForm, haCardProblem, haCardSummary } from "./HaCardForms.tsx";
import { HA_CARD_TYPES, type HaCardType } from "./haCards.ts";

/**
 * Card types in picker order; label `dashboards.card_modal.type.<type>`, hint `dashboards.card_modal.type_hint.<type>`.
 * `custom` stands for every `custom:<tag>` card (docs/custom-cards.md).
 */
const CARD_TYPES: string[] = ["tile", "widget", "heading", "kpi", "activity", "entities", "area", "sensor_graph", "statistics", "energy", "map", "markdown", "custom", ...HA_CARD_TYPES];
const isHa = (kind: string): kind is HaCardType => (HA_CARD_TYPES as readonly string[]).includes(kind);
/** Stack cards (lib/sections.ts), offered after the others; label / hint keys as above. */
const STACK_CARD_TYPES: string[] = [...STACK_TYPES];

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
const ONE_ENTITY = new Set(["widget", "kpi", "media-control"]);

export function cardTypeLabel(kind: string): string {
  const tag = customTag(kind);
  if (tag) return registeredCards().find((c) => c.type === tag)?.name ?? t("dashboards.card_modal.custom_named", { tag });
  if (isStack(kind)) return t(`dashboards.card_modal.type.${kind}`);
  return CARD_TYPES.includes(kind) ? t(`dashboards.card_modal.type.${kind}`) : kind;
}

export function cardSummary(c: DashboardCard): string {
  const names = (ids: string[]) => {
    const shown = ids.slice(0, 3).map((id) => entityName(id)).join(", ");
    return ids.length > 3 ? t("dashboards.card_modal.names_more", { names: shown, n: ids.length - 3 }) : shown;
  };
  if (isStack(c.type)) {
    const kids = Array.isArray(c.cards) ? c.cards : [];
    return kids.length ? t("dashboards.card_modal.summary_stack", { n: kids.length, names: kids.slice(0, 3).map((k) => k.title || cardTypeLabel(k.type)).join(", ") }) : t("dashboards.card_modal.no_cards");
  }
  if (String(c.type).startsWith("custom:")) {
    const tag = customTag(c.type) ?? String(c.type);
    return registeredCards().find((r) => r.type === tag)?.description ?? t("dashboards.card_modal.summary_custom", { tag });
  }
  if (isHa(c.type)) return haCardSummary(c.type, c);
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
  /** Hand the card's visibility to Alfred (prefills the chat); none for cards inside a stack. */
  onAsk?: () => void;
  userName: (id: string) => string;
  /** Stack nesting of this card (0 = on the view); stacks are not offered at the depth cap. */
  depth?: number;
}) {
  const depth = untrack(() => props.depth ?? 0);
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
  /** `custom` cards: the element tag (`custom:<tag>`). */
  const tag = signal("");
  const showZones = signal(true);
  const tab = signal<string>("visual");
  /** Bumped when JSON is applied, so the visual form rebuilds from the new values. */
  const version = signal(0);
  const patch = (p: Partial<DashboardCard>) => card.set({ ...card(), ...p });

  const load = (c: DashboardCard) => {
    card.set(c);
    const custom = String(c.type ?? "").startsWith("custom:");
    type.set(custom ? "custom" : String(c.type ?? "tile"));
    tag.set(custom ? String(c.type).slice(7) : "");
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
    if (type() === "custom") {
      // A custom card's config is free-form: everything else rides along untouched.
      const c: DashboardCard = { ...card(), type: `custom:${tag().trim()}`, title: title().trim() || undefined };
      if (!c.title) delete c.title;
      return c;
    }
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
    if (!isStack(kind)) delete c.cards;
    else if (!Array.isArray(c.cards)) c.cards = [];
    if (kind !== "grid") {
      // `glance` cards have their own `columns`.
      if (!isHa(kind)) delete c.columns;
      delete c.square;
    }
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
    if (type() === "custom" && !customTag(c.type)) return void toast.warning(t("dashboards.card_modal.need_custom_tag"));
    if (c.type === "widget" && (!c.entity || !entityIds().includes(c.entity))) return void toast.warning(t("dashboards.card_modal.need_entity"));
    if (c.type === "kpi" && !c.entity) return void toast.warning(t("dashboards.card_modal.need_entity"));
    if (NEEDS_ENTITIES.has(c.type) && !(c.entities ?? []).length) return void toast.warning(t("dashboards.card_modal.need_entities"));
    if (c.type === "area" && !c.area_id) return void toast.warning(t("dashboards.card_modal.need_area"));
    if (c.type === "heading" && !c.title) return void toast.warning(t("dashboards.card_modal.need_heading_title"));
    if (isStack(c.type) && !(c.cards ?? []).length) return void toast.warning(t("dashboards.card_modal.need_cards"));
    const problem = isHa(c.type) ? haCardProblem(c.type, c) : null;
    if (problem) return void toast.warning(problem);
    props.onCommit(c);
  };

  const shownWhen = computed(() => {
    version();
    return visibilityText(card().visibility, props.userName);
  });

  const areaItems = (any: string) => [{ value: "", label: any }, ...areas().map((a) => ({ value: a.id, label: a.name }))];

  const form = (kind: string) => {
    if (kind === "custom") return <CustomCardForm tag={tag} card={card} />;
    if (isStack(kind)) return <StackForm kind={kind} card={card} depth={depth} userName={props.userName} />;
    if (isHa(kind)) return <HaCardForm kind={kind} card={card} oneEntity={oneEntity} />;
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
    <Modal.Content isOpen={props.open} size={type() === "widget" || type() === "picture-elements" ? "lg" : "md"} scroll="inside">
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
                  <Pick
                    variant={FIELD}
                    label={t("dashboards.card_modal.card_type")}
                    items={[...CARD_TYPES, ...(depth < MAX_DEPTH ? STACK_CARD_TYPES : [])].map((value) => ({ value, label: cardTypeLabel(value) }))}
                    value={type}
                  />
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
          {props.onAsk ? (
            <Button size="sm" variant="ghost" onPress={() => props.onAsk?.()}>
              <Icon icon={Sparkles} size={14} />
              {t("dashboards.card_modal.change_with_alfred")}
            </Button>
          ) : null}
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

/**
 * `custom:` cards: pick one the loaded dashboard resources registered (`window.customCards`) or type an element name;
 * options go in the JSON tab. Loads the resources (once) when shown.
 */
function CustomCardForm(props: { tag: Signal<string>; card: Signal<DashboardCard> }) {
  clientEffect(() => {
    void ensureResources();
  });
  const choose = async (type: string) => {
    props.tag.set(type);
    const stub = await stubConfig(type);
    if (!stub) return;
    // Fill what the card suggests without overwriting what is already set.
    const c = { ...props.card() } as Record<string, unknown>;
    for (const [k, v] of Object.entries(stub)) if (k !== "type" && c[k] === undefined) c[k] = v;
    props.card.set(c as DashboardCard);
  };
  return (
    <div class="flex flex-col gap-4">
      {() => {
        const load = resourceLoad();
        if (load.status === "loading" || load.status === "idle")
          return (
            <p class="flex items-center gap-2 text-sm text-muted">
              <Spinner size="sm" />
              {t("dashboards.card_modal.custom_loading")}
            </p>
          );
        if (load.status === "skipped")
          return (
            <p class="text-sm text-muted">
              {load.reason === "safe_url"
                ? t("dashboards.custom.skipped_safe_url")
                : load.reason === "safe_mode"
                  ? t("dashboards.custom.skipped_safe_mode")
                  : load.reason === "disabled"
                    ? t("dashboards.custom.skipped_disabled")
                    : t("dashboards.custom.skipped_error")}
            </p>
          );
        const cards = registeredCards();
        if (!cards.length) return <p class="text-sm text-muted">{t("dashboards.card_modal.custom_none")}</p>;
        return (
          <div class="flex flex-col gap-1">
            <span class="text-sm font-medium">{t("dashboards.card_modal.custom_registered")}</span>
            {/* Selection follows the tag field (it can also be typed): a typed tag that is no registered card selects none. */}
            <ToggleButtonGroup
              aria-label={t("dashboards.card_modal.custom_registered")}
              selectionMode="single"
              disallowEmptySelection
              isDetached
              orientation="vertical"
              selectedKey={props.tag()}
              class="flex w-full flex-col items-stretch gap-1"
              onSelectionChange={(keys) => {
                const k = firstKey(keys);
                if (k !== undefined && k !== props.tag()) void choose(k);
              }}
            >
              {cards.map((c) => (
                <ToggleButton
                  id={c.type}
                  class="h-auto w-full items-start justify-start gap-3 whitespace-normal rounded-xl border border-separator bg-transparent px-3 py-2 text-start font-normal hover:bg-surface-secondary data-[selected=true]:border-accent data-[selected=true]:bg-accent-soft data-[selected=true]:text-foreground md:h-auto"
                >
                  <Icon icon={Puzzle} size={16} class="mt-0.5 shrink-0 text-muted" />
                  <span class="min-w-0">
                    <span class="block text-sm font-medium">{c.name ?? c.type}</span>
                    {c.description && <span class="block text-xs text-muted">{c.description}</span>}
                    <span class="block font-mono text-xs text-muted">{`custom:${c.type}`}</span>
                  </span>
                </ToggleButton>
              ))}
            </ToggleButtonGroup>
          </div>
        );
      }}
      <TextField variant={FIELD} label={t("dashboards.card_modal.custom_tag")} value={props.tag} />
      <p class="-mt-2 text-xs text-muted">{t("dashboards.card_modal.custom_options_hint")}</p>
      <Alert status="default">
        <Alert.Indicator>
          <Icon icon={ShieldAlert} size={16} />
        </Alert.Indicator>
        <Alert.Content>
          <Alert.Description class="text-xs">{t("dashboards.card_modal.custom_trust")}</Alert.Description>
        </Alert.Content>
      </Alert>
    </div>
  );
}

/**
 * Stack cards: grid options and the cards they hold (add / reorder / remove; each edited in a nested card editor, which
 * offers stacks again up to the depth cap).
 */
function StackForm(props: { kind: string; card: Signal<DashboardCard>; depth: number; userName: (id: string) => string }) {
  const kids = () => (Array.isArray(props.card().cards) ? props.card().cards! : []);
  const setKids = (cards: DashboardCard[]) => props.card.set({ ...props.card(), cards });
  /** Row identity across reorders: the card object (an edited card takes over its predecessor's key). */
  const keys = new WeakMap<object, number>();
  let seq = 0;
  const keyOf = (o: object) => {
    let k = keys.get(o);
    if (k === undefined) keys.set(o, (k = ++seq));
    return k;
  };
  const columns = signal(String(untrack(() => props.card().columns) ?? 3));
  const square = signal(untrack(() => props.card().square) !== false);
  clientEffect(() => {
    if (props.kind !== "grid") return;
    const cols = Number(columns());
    const sq = square();
    const c: DashboardCard = { ...untrack(props.card), columns: cols };
    if (sq) delete c.square;
    else c.square = false;
    if (cols === 3) delete c.columns;
    props.card.set(c);
  });
  const childOpen = signal(false);
  /** Index of the child being edited; -1 = new. */
  const childIndex = signal(-1);
  const edit = (i: number) => {
    childIndex.set(i);
    childOpen.set(true);
  };
  const commitChild = (c: DashboardCard) => {
    const list = kids();
    const i = childIndex();
    if (i < 0) setKids([...list, c]);
    else {
      keys.set(c, keyOf(list[i]));
      setKids(list.map((x, k) => (k === i ? c : x)));
    }
    childOpen.set(false);
  };
  const rows = computed(() => kids().map((c, i) => ({ key: keyOf(c), c, i })));
  return (
    <div class="flex flex-col gap-4">
      {props.kind === "grid" ? (
        <div class="flex flex-wrap items-end gap-4">
          <Pick
            variant={FIELD}
            class="min-w-[8rem]"
            label={t("dashboards.card_modal.grid_columns")}
            items={[1, 2, 3, 4, 5, 6].map((n) => ({ value: String(n), label: String(n) }))}
            value={columns}
          />
          <Switch isSelected={square} label={t("dashboards.card_modal.grid_square")} />
        </div>
      ) : null}
      <div class="flex flex-col gap-2">
        <span class="text-sm font-medium">{t("dashboards.card_modal.stack_cards")}</span>
        {() => (!rows().length ? <Empty size="sm" icon={LayoutGrid} title={t("dashboards.card_modal.no_cards")} /> : null)}
        <ul class="flex flex-col gap-1.5" role="list">
          <For each={rows()} by={(r) => r.key}>
            {(r) => (
              <li class="flex items-center gap-2 rounded-xl border border-separator px-3 py-2">
                <button type="button" class="min-w-0 flex-1 text-start" onClick={() => edit(r().i)}>
                  <span class="block truncate text-sm font-medium">{r().c.title || cardTypeLabel(r().c.type)}</span>
                  <span class="block truncate text-xs text-muted">{cardSummary(r().c)}</span>
                </button>
                <div class="flex shrink-0 items-center">
                  <Button size="sm" variant="ghost" isIconOnly aria-label={t("dashboards.editor.card_up")} isDisabled={r().i === 0} onPress={() => setKids(move(kids(), r().i, -1))}>
                    <Icon icon={ArrowUp} size={14} />
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    isIconOnly
                    aria-label={t("dashboards.editor.card_down")}
                    isDisabled={r().i >= rows().length - 1}
                    onPress={() => setKids(move(kids(), r().i, 1))}
                  >
                    <Icon icon={ArrowDown} size={14} />
                  </Button>
                  <Button size="sm" variant="ghost" isIconOnly aria-label={t("dashboards.editor.card_edit")} onPress={() => edit(r().i)}>
                    <Icon icon={Pencil} size={14} />
                  </Button>
                  <Button size="sm" variant="ghost" isIconOnly aria-label={t("dashboards.editor.card_remove")} onPress={() => setKids(kids().filter((_, k) => k !== r().i))}>
                    <Icon icon={Trash2} size={14} />
                  </Button>
                </div>
              </li>
            )}
          </For>
        </ul>
        <div>
          <Button size="sm" variant="secondary" onPress={() => edit(-1)}>
            <Icon icon={Plus} size={14} />
            {t("dashboards.card_modal.add_inner_card")}
          </Button>
        </div>
      </div>
      {() =>
        childOpen()
          ? untrack(() => (
              <CardModal
                open={childOpen}
                card={childIndex() >= 0 ? (kids()[childIndex()] ?? null) : null}
                onCommit={commitChild}
                userName={props.userName}
                depth={props.depth + 1}
              />
            ))
          : null
      }
    </div>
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
