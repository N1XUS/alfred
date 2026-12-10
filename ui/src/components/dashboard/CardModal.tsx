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
import { badgeIds, badgesFromIds, describeVisibility, hasVisibility } from "../../lib/visibility.ts";
import { getWidget } from "../../widgets/registry.ts";
import type { WidgetChoice } from "../../widgets/types.ts";
import { WidgetPicker } from "../../widgets/WidgetPicker.tsx";
import { FIELD } from "../common.tsx";
import { EntityField } from "../EntityField.tsx";
import { createJsonMode, JsonPane } from "../JsonPane.tsx";
import { Pick } from "../Pick.tsx";
import { SuggestInput } from "../SuggestInput.tsx";

export const CARD_TYPES: { value: DashboardCardType; label: string; hint: string }[] = [
  { value: "tile", label: "Tiles", hint: "Entity tiles with quick controls (each entity's default widget)." },
  { value: "widget", label: "Widget", hint: "One entity shown with a widget of your choice: gauge, dial, color wheel, graph …" },
  { value: "heading", label: "Heading", hint: "A section title, optionally with entity chips beside it." },
  { value: "kpi", label: "Number", hint: "One big number with its trend against the previous day, week or month." },
  { value: "activity", label: "Activity", hint: "What happened lately, and what Alfred did, for some entities or a room." },
  { value: "entities", label: "Entities", hint: "A group of entities." },
  { value: "area", label: "Area", hint: "Every visible entity in one area." },
  { value: "sensor_graph", label: "Sensor graph", hint: "Last 24 hours of sensor history." },
  { value: "statistics", label: "Statistics", hint: "Long-term statistics (min / max / mean or change) over a period." },
  { value: "energy", label: "Energy", hint: "Today's energy summary." },
  { value: "markdown", label: "Text", hint: "Markdown text." },
];

const PERIODS: { value: StatPeriod; label: string }[] = [
  { value: "hour", label: "Hourly (last 2 days)" },
  { value: "day", label: "Daily (last 30 days)" },
  { value: "week", label: "Weekly (last 6 months)" },
  { value: "month", label: "Monthly (last year)" },
];
const COMPARE: { value: StatPeriod; label: string }[] = [
  { value: "day", label: "Today vs yesterday" },
  { value: "week", label: "This week vs last week" },
  { value: "month", label: "This month vs last month" },
  { value: "hour", label: "This hour vs last hour" },
];
const HOURS = [
  { value: "6", label: "Last 6 hours" },
  { value: "12", label: "Last 12 hours" },
  { value: "24", label: "Last 24 hours" },
  { value: "48", label: "Last 2 days" },
  { value: "168", label: "Last week" },
];
const NEEDS_ENTITIES = new Set(["tile", "entities", "sensor_graph", "statistics"]);
const ONE_ENTITY = new Set(["widget", "kpi"]);

export function cardTypeLabel(t: string): string {
  return CARD_TYPES.find((c) => c.value === t)?.label ?? t;
}

export function cardSummary(c: DashboardCard): string {
  const names = (ids: string[]) => ids.slice(0, 3).map((id) => entityName(id)).join(", ") + (ids.length > 3 ? ` +${ids.length - 3}` : "");
  switch (c.type) {
    case "markdown":
      return (c.content ?? "").split("\n")[0].slice(0, 80) || "Empty text";
    case "area":
      return areas().find((a) => a.id === (c.area_id ?? c.entities?.[0]))?.name ?? (c.area_id || "No area chosen");
    case "energy":
      return "Today's energy";
    case "widget":
      return c.entity ? `${entityName(c.entity)} · ${getWidget(c.widget)?.label ?? "Default"}${c.size ? ` · ${c.size}` : ""}` : "No entity chosen";
    case "heading": {
      const ids = badgeIds(c.badges ?? c.entities);
      return ids.length ? `Chips: ${names(ids)}` : c.heading_style === "subtitle" ? "Small label" : "Title";
    }
    case "kpi":
      return c.entity ? `${entityName(c.entity)} · ${COMPARE.find((p) => p.value === (c.period ?? "day"))?.label ?? ""}` : "No entity chosen";
    case "activity": {
      const area = c.area_id ? (areas().find((a) => a.id === c.area_id)?.name ?? c.area_id) : "";
      const what = [area, names(c.entities ?? [])].filter(Boolean).join(" · ") || "Everything";
      return `${what} · last ${c.hours ?? 24} h${c.alfred === false ? "" : " · with Alfred"}`;
    }
    default: {
      const ids = c.entities ?? [];
      if (!ids.length) return "No entities";
      return names(ids) + (c.type === "statistics" && c.period ? ` · ${c.period}` : "");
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
  };
  load(untrack(card));

  /** The card from the form (no checks). */
  const assemble = (): DashboardCard => {
    const t = type() as DashboardCardType;
    const c: DashboardCard = { ...card(), type: t, title: title().trim() || undefined };
    if (!c.title) delete c.title;
    if (t === "area" || t === "activity") {
      c.area_id = areaId() || undefined;
      // Older dashboards kept the area id in `entities`.
      if (t === "area" && c.area_id && c.entities?.length === 1 && c.entities[0] === c.area_id) delete c.entities;
    }
    if (c.area_id === undefined || (t !== "area" && t !== "activity")) delete c.area_id;
    if (t === "statistics" || t === "kpi") c.period = period() as StatPeriod;
    else delete c.period;
    if (ONE_ENTITY.has(t)) {
      c.entity = oneEntity() || undefined;
      if (!c.entity) delete c.entity;
      delete c.entities;
    } else delete c.entity;
    if (t === "widget") {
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
    if (t === "heading") {
      if (headingStyle() === "subtitle") c.heading_style = "subtitle";
      else delete c.heading_style;
      if (!c.badges?.length) delete c.badges;
    } else {
      delete c.heading_style;
      delete c.badges;
    }
    if (t === "activity") {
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
    if (t === "kpi" && invert()) c.invert = true;
    else delete c.invert;
    if (t !== "markdown") delete c.content;
    if (Array.isArray(c.entities) && !c.entities.length && !NEEDS_ENTITIES.has(t)) delete c.entities;
    return c;
  };

  const json = createJsonMode<DashboardCard>({
    build: assemble,
    apply: (v) => {
      load(v);
      version.update((n) => n + 1);
    },
    validate: (v) => {
      if (!v || typeof v !== "object" || Array.isArray(v)) throw new Error("A card is a JSON object");
      const t = (v as { type?: unknown }).type;
      if (typeof t !== "string" || !t) throw new Error('A card needs a "type"');
      const vis = (v as { visibility?: unknown }).visibility;
      if (vis !== undefined && !Array.isArray(vis)) throw new Error('"visibility" must be a list of conditions');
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
    if (c.type === "widget" && (!c.entity || !entityIds().includes(c.entity))) return void toast.warning("Choose an entity");
    if (c.type === "kpi" && !c.entity) return void toast.warning("Choose an entity");
    if (NEEDS_ENTITIES.has(c.type) && !(c.entities ?? []).length) return void toast.warning("Add at least one entity");
    if (c.type === "area" && !c.area_id) return void toast.warning("Choose an area");
    if (c.type === "heading" && !c.title) return void toast.warning("Give the heading a title");
    props.onCommit(c);
  };

  const shownWhen = computed(() => {
    version();
    return visibilityText(card().visibility, props.userName);
  });

  const areaItems = (any: string) => [{ value: "", label: any }, ...areas().map((a) => ({ value: a.id, label: a.name }))];

  const form = (t: string) => {
    if (t === "markdown")
      return (
        <div class="flex flex-col gap-1">
          <span class="text-sm font-medium">Text (Markdown)</span>
          <TextArea
            variant={FIELD}
            aria-label="Markdown text"
            class="min-h-[8rem] w-full font-mono text-sm"
            value={() => card().content ?? ""}
            onInput={(e) => patch({ content: e.currentTarget.value })}
          />
        </div>
      );
    if (t === "area") return <Pick variant={FIELD} label="Area" items={areaItems("Choose an area…")} value={areaId} />;
    if (t === "energy") return <p class="text-sm text-muted">Shows today's grid consumption, solar and cost from the Energy settings.</p>;
    if (t === "heading")
      return (
        <div class="flex flex-col gap-4">
          <Pick
            variant={FIELD}
            label="Style"
            items={[
              { value: "title", label: "Title" },
              { value: "subtitle", label: "Small label" },
            ]}
            value={headingStyle}
          />
          <div class="flex flex-col gap-2">
            <span class="text-sm font-medium">Chips (optional)</span>
            <EntityField
              multiple
              variant="chips"
              strict
              emptyText="No chips."
              placeholder="Type to search, e.g. sensor.living_temperature"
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
    if (t === "kpi")
      return (
        <div class="flex flex-col gap-4">
          <EntityField
            placeholder="Type to search, e.g. sensor.energy_today"
            filter={(id) => id.startsWith("sensor.") || Number.isFinite(Number(entity(id)()?.state))}
            value={() => oneEntity()}
            onChange={(v) => oneEntity.set(typeof v === "string" ? v : "")}
          />
          <Pick variant={FIELD} label="Compare" items={COMPARE} value={period} />
          <Switch isSelected={invert} label="Lower is better (a drop shows green)" />
          <p class="text-xs text-muted">Meters (kWh, litres) show the amount so far; other sensors show the current value and compare averages.</p>
        </div>
      );
    if (t === "activity")
      return (
        <div class="flex flex-col gap-4">
          <Pick variant={FIELD} label="Room (optional)" items={areaItems("Any room")} value={areaId} />
          <EntityPicker label="Entities (optional)" value={() => card().entities ?? []} onChange={(ids) => patch({ entities: ids })} />
          <Pick variant={FIELD} label="How far back" items={HOURS} value={hours} />
          <Switch isSelected={alfred} label="Include what Alfred did" />
        </div>
      );
    if (t === "widget")
      return (
        <div class="flex flex-col gap-4">
          <SuggestInput
            label="Entity"
            options={entityIds().map((id) => ({ id, label: entityName(id) }))}
            placeholder="Type to search, e.g. climate.living_room"
            value={oneEntity()}
            onChange={(v) => oneEntity.set(v)}
          />
          {() => {
            const id = oneEntity();
            if (!entityIds().includes(id)) return <p class="text-xs text-muted">Pick an entity to see its widgets.</p>;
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
        {t === "statistics" && <Pick variant={FIELD} label="Period" items={PERIODS} value={period} />}
        <EntityPicker
          value={() => card().entities ?? []}
          onChange={(ids) => patch({ entities: ids })}
          numericOnly={t === "sensor_graph" || t === "statistics"}
        />
      </div>
    );
  };

  return (
    <Modal.Content isOpen={props.open} size={type() === "widget" ? "lg" : "md"} scroll="inside">
      <Modal.Header>
        <Modal.Heading>{initial ? "Edit card" : "Add card"}</Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        <Tabs class="w-full" selectedKey={tab()} onSelectionChange={selectTab}>
          <Tabs.List aria-label="Editor mode">
            <Tabs.Tab id="visual">Visual</Tabs.Tab>
            <Tabs.Tab id="json">JSON</Tabs.Tab>
          </Tabs.List>
          <Tabs.Panel id="visual" class="pt-4">
            {() => {
              version();
              return untrack(() => (
                <div class="flex flex-col gap-4">
                  <Pick variant={FIELD} label="Card type" items={CARD_TYPES.map((t) => ({ value: t.value, label: t.label }))} value={type} />
                  <p class="-mt-2 text-xs text-muted">{CARD_TYPES.find((t) => t.value === type())?.hint}</p>
                  <TextField variant={FIELD} label={type() === "heading" ? "Title" : "Title (optional)"} value={title} />
                  {() => {
                    const t = type();
                    return untrack(() => form(t));
                  }}
                </div>
              ));
            }}
          </Tabs.Panel>
          <Tabs.Panel id="json" class="pt-4">
            {() => <JsonPane mode={json} label="Card JSON" class="min-h-[18rem]" status='Add "visibility": [ … ] here to show the card only sometimes.' />}
          </Tabs.Panel>
        </Tabs>
        <div class="mt-4 flex flex-wrap items-center gap-2 rounded-xl bg-surface-secondary px-3 py-2.5">
          <Icon icon={Eye} size={14} class="shrink-0 text-muted" />
          <p class="min-w-0 flex-1 text-sm">
            <span class={hasVisibility(card()) ? "text-foreground" : "text-muted"}>{shownWhen()}</span>
          </p>
          <Button size="sm" variant="ghost" onPress={() => props.onAsk()}>
            <Icon icon={Sparkles} size={14} />
            Change with Alfred
          </Button>
        </div>
      </Modal.Body>
      <Modal.Footer>
        <Button slot="close" variant="secondary">
          Cancel
        </Button>
        <Button variant="primary" onPress={commit}>
          {initial ? "Apply" : "Add"}
        </Button>
      </Modal.Footer>
    </Modal.Content>
  );
}

/** Ordered entity list with an autocomplete input. */
function EntityPicker(props: { value: () => string[]; onChange: (ids: string[]) => void; numericOnly?: boolean; label?: string }) {
  return (
    <div class="flex flex-col gap-2">
      <span class="text-sm font-medium">{props.label ?? "Entities"}</span>
      <EntityField
        multiple
        reorder
        strict
        emptyText="No entities yet."
        placeholder="Type to search, e.g. light.kitchen"
        filter={(id) => !props.numericOnly || Number.isFinite(Number(entity(id)()?.state)) || id.startsWith("sensor.")}
        value={props.value}
        onChange={(v) => props.onChange(Array.isArray(v) ? v : [])}
      />
    </div>
  );
}
