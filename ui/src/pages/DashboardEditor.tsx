// Dashboard edit mode: title, views (add / rename / reorder / remove) and cards per view
// (add / configure / reorder / remove). Unknown fields on the dashboard, views and cards are kept.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Input } from "@rivetjs/ui/input";
import { Label } from "@rivetjs/ui/label";
import { Modal } from "@rivetjs/ui/modal";
import { Pick } from "../components/Pick.tsx";
import { SuggestInput } from "../components/SuggestInput.tsx";
import { TextArea } from "@rivetjs/ui/textarea";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Pencil, Plus, Save, Trash2, X } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { areas, entityName } from "../api/store.ts";
import type { Dashboard, DashboardCard, DashboardCardType, StatPeriod } from "../api/types.ts";
import { entity, entityIds } from "../api/ws.ts";
import { FIELD, Panel } from "../components/common.tsx";
import { getWidget } from "../widgets/registry.ts";
import type { WidgetChoice } from "../widgets/types.ts";
import { WidgetPicker } from "../widgets/WidgetPicker.tsx";
import { Tip } from "../components/Tip.tsx";

type View = Dashboard["views"][number];

export const CARD_TYPES: {
  value: DashboardCardType;
  label: string;
  hint: string;
}[] = [
  {
    value: "tile",
    label: "Tiles",
    hint: "Entity tiles with quick controls (each entity's default widget).",
  },
  {
    value: "widget",
    label: "Widget",
    hint: "One entity shown with a widget of your choice: gauge, dial, color wheel, graph …",
  },
  { value: "entities", label: "Entities", hint: "A group of entities." },
  { value: "area", label: "Area", hint: "Every visible entity in one area." },
  {
    value: "sensor_graph",
    label: "Sensor graph",
    hint: "Last 24 hours of sensor history.",
  },
  {
    value: "statistics",
    label: "Statistics",
    hint: "Long-term statistics (min / max / mean or change) over a period.",
  },
  { value: "energy", label: "Energy", hint: "Today's energy summary." },
  { value: "markdown", label: "Text", hint: "Markdown text." },
];
const PERIODS: { value: StatPeriod; label: string }[] = [
  { value: "hour", label: "Hourly (last 2 days)" },
  { value: "day", label: "Daily (last 30 days)" },
  { value: "week", label: "Weekly (last 6 months)" },
  { value: "month", label: "Monthly (last year)" },
];

export function cardTypeLabel(t: string): string {
  return CARD_TYPES.find((c) => c.value === t)?.label ?? t;
}

function cardSummary(c: DashboardCard): string {
  switch (c.type) {
    case "markdown":
      return (c.content ?? "").split("\n")[0].slice(0, 80) || "Empty text";
    case "area":
      return areas().find((a) => a.id === (c.area_id ?? c.entities?.[0]))?.name ?? (c.area_id || "No area chosen");
    case "energy":
      return "Today's energy";
    case "widget":
      return c.entity ? `${entityName(c.entity)} · ${getWidget(c.widget)?.label ?? "Default"}${c.size ? ` · ${c.size}` : ""}` : "No entity chosen";
    default: {
      const ids = c.entities ?? [];
      if (!ids.length) return "No entities";
      const names = ids.slice(0, 3).map((id) => entityName(id));
      return names.join(", ") + (ids.length > 3 ? ` +${ids.length - 3}` : "") + (c.type === "statistics" && c.period ? ` · ${c.period}` : "");
    }
  }
}

const move = <T,>(l: T[], i: number, j: number): T[] => {
  if (j < 0 || j >= l.length) return l;
  const out = [...l];
  [out[i], out[j]] = [out[j], out[i]];
  return out;
};

export function DashboardEditor(props: { dashboard: Dashboard; onSaved: (d: Dashboard) => void; onCancel: () => void }) {
  const draft = signal<Dashboard>(structuredClone(untrack(() => props.dashboard)));
  const title = signal(untrack(draft).title);
  const viewIndex = signal(0);
  const saving = signal(false);
  const cardOpen = signal(false);
  /** Index of the card being edited in the current view; -1 = new card. */
  const cardIndex = signal(-1);
  const viewOpen = signal(false);
  const viewTitle = signal("");
  /** Unique ids for views / cards so list rows keep their identity across reorders. */
  let seq = 0;
  const viewKeys = signal<number[]>(untrack(draft).views.map(() => ++seq));
  const cardKeys = signal<number[][]>(untrack(draft).views.map((v) => v.cards.map(() => ++seq)));

  const view = computed<View | undefined>(() => draft().views[viewIndex()]);
  const setViews = (views: View[]) => draft.set({ ...draft(), views });
  const setCards = (cards: DashboardCard[]) => setViews(draft().views.map((v, i) => (i === viewIndex() ? { ...v, cards } : v)));

  const addView = () => {
    setViews([...draft().views, { title: `View ${draft().views.length + 1}`, cards: [] }]);
    viewKeys.set([...viewKeys(), ++seq]);
    cardKeys.set([...cardKeys(), []]);
    viewIndex.set(draft().views.length - 1);
  };
  const moveView = (d: number) => {
    const i = viewIndex();
    const j = i + d;
    if (j < 0 || j >= draft().views.length) return;
    setViews(move(draft().views, i, j));
    viewKeys.set(move(viewKeys(), i, j));
    cardKeys.set(move(cardKeys(), i, j));
    viewIndex.set(j);
  };
  const removeView = () => {
    if (draft().views.length <= 1) {
      toast.warning("A dashboard needs at least one view");
      return;
    }
    const i = viewIndex();
    setViews(draft().views.filter((_, k) => k !== i));
    viewKeys.set(viewKeys().filter((_, k) => k !== i));
    cardKeys.set(cardKeys().filter((_, k) => k !== i));
    viewIndex.set(Math.max(0, i - 1));
  };
  const renameView = () => {
    viewTitle.set(view()?.title ?? "");
    viewOpen.set(true);
  };

  const keysOfView = () => cardKeys()[viewIndex()] ?? [];
  const setKeysOfView = (k: number[]) => cardKeys.set(cardKeys().map((x, i) => (i === viewIndex() ? k : x)));
  const moveCard = (i: number, d: number) => {
    const cards = view()?.cards ?? [];
    if (i + d < 0 || i + d >= cards.length) return;
    setCards(move(cards, i, i + d));
    setKeysOfView(move(keysOfView(), i, i + d));
  };
  const removeCard = (i: number) => {
    setCards((view()?.cards ?? []).filter((_, k) => k !== i));
    setKeysOfView(keysOfView().filter((_, k) => k !== i));
  };
  const openCard = (i: number) => {
    cardIndex.set(i);
    cardOpen.set(true);
  };
  const commitCard = (c: DashboardCard) => {
    const cards = view()?.cards ?? [];
    if (cardIndex() < 0) {
      setCards([...cards, c]);
      setKeysOfView([...keysOfView(), ++seq]);
    } else setCards(cards.map((x, k) => (k === cardIndex() ? c : x)));
    cardOpen.set(false);
  };

  const save = async () => {
    const d = { ...draft(), title: title() };
    if (!d.title.trim()) {
      toast.danger("Give the dashboard a title");
      return;
    }
    saving.set(true);
    try {
      const saved = await api.saveDashboard({ ...d, title: d.title.trim() });
      toast.success("Dashboard saved");
      props.onSaved(saved);
    } catch (err) {
      toast.danger("Could not save the dashboard", {
        description: errorMessage(err),
      });
    } finally {
      saving.set(false);
    }
  };

  const rows = computed(() =>
    (view()?.cards ?? []).map((card, i) => ({
      key: keysOfView()[i] ?? -i - 1,
      card,
      i,
    })),
  );

  return (
    <div class="flex flex-col gap-4">
      <Panel class="flex flex-col gap-4">
        <div class="flex flex-wrap items-end gap-3">
          <TextField variant={FIELD} class="min-w-[12rem] flex-1" label="Dashboard title" value={title} />
          <div class="flex gap-2">
            <Button variant="secondary" onPress={() => props.onCancel()}>
              Cancel
            </Button>
            <Button variant="primary" isPending={saving()} onPress={save}>
              <Icon icon={Save} size={16} />
              Save
            </Button>
          </div>
        </div>
        <div class="flex flex-col gap-2">
          <span class="text-sm font-medium">Views</span>
          <div class="flex flex-wrap items-center gap-1.5">
            <For each={draft().views.map((v, i) => ({ v, i, key: viewKeys()[i] }))} by={(x) => x.key}>
              {(x) => (
                <Button size="sm" variant={viewIndex() === x().i ? "primary" : "secondary"} onPress={() => viewIndex.set(x().i)}>
                  {x().v.title || "Untitled"}
                </Button>
              )}
            </For>
            <Button size="sm" variant="ghost" onPress={addView}>
              <Icon icon={Plus} size={14} />
              Add view
            </Button>
          </div>
          <div class="flex flex-wrap gap-1">
            <Button size="sm" variant="ghost" onPress={renameView}>
              <Icon icon={Pencil} size={14} />
              Rename
            </Button>
            <Button size="sm" variant="ghost" isDisabled={viewIndex() === 0} onPress={() => moveView(-1)}>
              <Icon icon={ArrowLeft} size={14} />
              Move left
            </Button>
            <Button size="sm" variant="ghost" isDisabled={viewIndex() >= draft().views.length - 1} onPress={() => moveView(1)}>
              <Icon icon={ArrowRight} size={14} />
              Move right
            </Button>
            <Button size="sm" variant="ghost" class="text-danger" isDisabled={draft().views.length <= 1} onPress={removeView}>
              <Icon icon={Trash2} size={14} />
              Remove view
            </Button>
          </div>
        </div>
      </Panel>

      <div class="flex flex-col gap-2">
        {() =>
          !rows().length ? (
            <p class="rounded-2xl border border-dashed border-separator py-10 text-center text-sm text-muted">This view has no cards yet.</p>
          ) : null
        }
        <For each={rows()} by={(r) => r.key}>
          {(r) => (
            <div class="flex items-center gap-3 rounded-2xl border border-separator bg-surface p-3 shadow-xs">
              <span class="flex size-7 shrink-0 items-center justify-center rounded-full bg-surface-secondary text-xs font-medium text-muted">{r().i + 1}</span>
              <button type="button" class="min-w-0 flex-1 text-left" onClick={() => openCard(r().i)}>
                <p class="truncate text-sm font-medium">
                  {r().card.title || cardTypeLabel(r().card.type)}
                  {r().card.title ? <span class="ml-2 text-xs font-normal text-muted">{cardTypeLabel(r().card.type)}</span> : null}
                </p>
                <p class="truncate text-xs text-muted">{cardSummary(r().card)}</p>
              </button>
              <div class="flex shrink-0 items-center">
                <Tip label="Move card up">
                  <Button size="sm" variant="ghost" isIconOnly aria-label="Move card up" isDisabled={r().i === 0} onPress={() => moveCard(r().i, -1)}>
                    <Icon icon={ArrowUp} size={14} />
                  </Button>
                </Tip>
                <Tip label="Move card down">
                  <Button
                    size="sm"
                    variant="ghost"
                    isIconOnly
                    aria-label="Move card down"
                    isDisabled={r().i >= rows().length - 1}
                    onPress={() => moveCard(r().i, 1)}
                  >
                    <Icon icon={ArrowDown} size={14} />
                  </Button>
                </Tip>
                <Tip label="Edit card">
                  <Button size="sm" variant="ghost" isIconOnly aria-label="Edit card" onPress={() => openCard(r().i)}>
                    <Icon icon={Pencil} size={14} />
                  </Button>
                </Tip>
                <Tip label="Remove card">
                  <Button size="sm" variant="ghost" isIconOnly aria-label="Remove card" onPress={() => removeCard(r().i)}>
                    <Icon icon={Trash2} size={14} />
                  </Button>
                </Tip>
              </div>
            </div>
          )}
        </For>
        <div>
          <Button variant="secondary" onPress={() => openCard(-1)}>
            <Icon icon={Plus} size={16} />
            Add card
          </Button>
        </div>
      </div>

      {() =>
        cardOpen()
          ? untrack(() => <CardModal open={cardOpen} card={cardIndex() >= 0 ? (view()?.cards[cardIndex()] ?? null) : null} onCommit={commitCard} />)
          : null
      }

      <Modal.Content isOpen={viewOpen} size="sm">
        <Modal.Header>
          <Modal.Heading>Rename view</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <TextField variant={FIELD} label="View title" value={viewTitle} autoFocus />
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary">
            Cancel
          </Button>
          <Button
            variant="primary"
            onPress={() => {
              const t = viewTitle().trim();
              if (!t) return;
              setViews(draft().views.map((v, i) => (i === viewIndex() ? { ...v, title: t } : v)));
              viewOpen.set(false);
            }}
          >
            Rename
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

function CardModal(props: { open: ReturnType<typeof signal<boolean>>; card: DashboardCard | null; onCommit: (c: DashboardCard) => void }) {
  const initial = untrack(() => props.card);
  const card = signal<DashboardCard>(initial ? structuredClone(initial) : { type: "tile", entities: [] });
  const type = signal<string>(untrack(card).type);
  const title = signal(String(untrack(card).title ?? ""));
  const areaId = signal(String(untrack(card).area_id ?? untrack(card).entities?.[0] ?? ""));
  const period = signal<string>(String(untrack(card).period ?? "day"));
  const widgetEntity = signal(String(untrack(card).entity ?? ""));
  const widgetChoice = signal<WidgetChoice | null>(null);
  const patch = (p: Partial<DashboardCard>) => card.set({ ...card(), ...p });

  const usesEntities = computed(() => ["tile", "entities", "sensor_graph", "statistics"].includes(type()));
  const commit = () => {
    const c: DashboardCard = {
      ...card(),
      type: type() as DashboardCardType,
      title: title().trim() || undefined,
    };
    if (!c.title) delete c.title;
    if (c.type === "area") {
      c.area_id = areaId() || undefined;
      // Older dashboards kept the area id in `entities`.
      if (c.area_id && c.entities?.length === 1 && c.entities[0] === c.area_id) delete c.entities;
    } else if (c.area_id === undefined) delete c.area_id;
    if (c.type === "statistics") c.period = period() as StatPeriod;
    if (c.type === "widget") {
      if (!widgetEntity() || !entityIds().includes(widgetEntity())) {
        toast.warning("Choose an entity");
        return;
      }
      c.entity = widgetEntity();
      const w = widgetChoice();
      if (w) {
        c.widget = w.widget;
        c.size = w.size;
        c.options = w.options;
      }
      delete c.entities;
    } else {
      delete c.entity;
      delete c.widget;
      delete c.size;
      delete c.options;
    }
    if (!usesEntities() && Array.isArray(c.entities) && !c.entities.length) delete c.entities;
    if (usesEntities() && !(c.entities ?? []).length) {
      toast.warning("Add at least one entity");
      return;
    }
    if (c.type === "area" && !c.area_id) {
      toast.warning("Choose an area");
      return;
    }
    props.onCommit(c);
  };

  return (
    <Modal.Content isOpen={props.open} size={type() === "widget" ? "lg" : "md"} scroll="inside">
      <Modal.Header>
        <Modal.Heading>{initial ? "Edit card" : "Add card"}</Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        <div class="flex flex-col gap-4">
          <Pick variant={FIELD} label="Card type" items={CARD_TYPES.map((t) => ({ value: t.value, label: t.label }))} value={type} />
          <p class="-mt-2 text-xs text-muted">{CARD_TYPES.find((t) => t.value === type())?.hint}</p>
          <TextField variant={FIELD} label="Title (optional)" value={title} />
          {() => {
            const t = type();
            return untrack(() => {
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
              if (t === "area")
                return (
                  <Pick
                    variant={FIELD}
                    label="Area"
                    items={[{ value: "", label: "Choose an area…" }, ...areas().map((a) => ({ value: a.id, label: a.name }))]}
                    value={areaId}
                  />
                );
              if (t === "energy") return <p class="text-sm text-muted">Shows today's grid consumption, solar and cost from the Energy settings.</p>;
              if (t === "widget")
                return (
                  <div class="flex flex-col gap-4">
                    <SuggestInput
                      label="Entity"
                      options={entityIds().map((id) => ({ id, label: entityName(id) }))}
                      placeholder="Type to search, e.g. climate.living_room"
                      value={widgetEntity()}
                      onChange={(v) => widgetEntity.set(v)}
                    />
                    {() => {
                      const id = widgetEntity();
                      if (!entityIds().includes(id)) return <p class="text-xs text-muted">Pick an entity to see its widgets.</p>;
                      return untrack(() => (
                        <WidgetPicker
                          entityId={id}
                          idPrefix={`card-${id}`}
                          initial={
                            card().entity === id && card().widget
                              ? {
                                  widget: card().widget!,
                                  size: card().size,
                                  options: card().options,
                                }
                              : null
                          }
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
            });
          }}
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

/** Ordered entity list with an autocomplete input (datalist of entity ids). */
function EntityPicker(props: { value: () => string[]; onChange: (ids: string[]) => void; numericOnly?: boolean }) {
  const text = signal("");
  const listId = `dash-entities-${props.numericOnly ? "num" : "all"}`;
  const options = computed(() =>
    entityIds().filter((id) => !props.value().includes(id) && (!props.numericOnly || Number.isFinite(Number(entity(id)()?.state)) || id.startsWith("sensor."))),
  );
  const add = (raw: string) => {
    const id = raw.trim();
    if (!id || props.value().includes(id)) return;
    if (!entityIds().includes(id)) {
      toast.warning(`Unknown entity ${id}`);
      return;
    }
    props.onChange([...props.value(), id]);
    text.set("");
  };
  return (
    <div class="flex flex-col gap-2">
      <span class="text-sm font-medium">Entities</span>
      {() =>
        props.value().length ? (
          <ul class="flex flex-col divide-y divide-separator rounded-xl border border-separator">
            {props.value().map((id, i) => (
              <li class="flex items-center gap-2 px-3 py-1.5">
                <div class="min-w-0 flex-1">
                  <p class="truncate text-sm">{entityName(id)}</p>
                  <p class="truncate font-mono text-[11px] text-muted">{id}</p>
                </div>
                <Tip label="Move up">
                  <Button
                    size="sm"
                    variant="ghost"
                    isIconOnly
                    aria-label={`Move ${id} up`}
                    isDisabled={i === 0}
                    onPress={() => props.onChange(move(props.value(), i, i - 1))}
                  >
                    <Icon icon={ArrowUp} size={12} />
                  </Button>
                </Tip>
                <Tip label="Remove">
                  <Button
                    size="sm"
                    variant="ghost"
                    isIconOnly
                    aria-label={`Remove ${id}`}
                    onPress={() => props.onChange(props.value().filter((x) => x !== id))}
                  >
                    <Icon icon={X} size={12} />
                  </Button>
                </Tip>
              </li>
            ))}
          </ul>
        ) : (
          <p class="text-xs text-muted">No entities yet.</p>
        )
      }
      <form
        class="flex gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          add(text());
        }}
      >
        <SuggestInput
          aria-label="Add entity"
          class="flex-1"
          options={options().map((id) => ({ id, label: entityName(id) }))}
          placeholder="Type to search, e.g. light.kitchen"
          value={text()}
          onChange={(v) => text.set(v)}
          onPick={(id) => add(id)}
        />
        <Button type="submit" variant="secondary">
          <Icon icon={Plus} size={14} />
          Add
        </Button>
      </form>
    </div>
  );
}
