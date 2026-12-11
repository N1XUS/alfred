// i18n: strict
// Dashboard edit mode: title, views (add / rename / reorder / remove, badges, layout) and cards per view
// (add / configure / reorder / remove). Sections views (docs/dashboards.md): sections (add / reorder / remove / width),
// cards per section with a width (of 12 columns) and "move to section". Unknown fields are kept.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Modal } from "@rivetjs/ui/modal";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Eye, Pencil, Plus, Save, Trash2 } from "lucide";
import { api } from "../api/client.ts";
import { attempt, isAdmin } from "../api/store.ts";
import type { Dashboard, DashboardCard, DashboardSection, DashboardView, ViewType } from "../api/types.ts";
import { FIELD, Panel } from "../components/common.tsx";
import { CardModal, cardSummary, cardTypeLabel, visibilityText } from "../components/dashboard/CardModal.tsx";
import { EntityField } from "../components/EntityField.tsx";
import { Tip } from "../components/Tip.tsx";
import { draft as chatDraft } from "../lib/chat.ts";
import { t, tOr } from "../lib/i18n.ts";
import { badgeIds, badgesFromIds, dashboardViews, hasVisibility, normalizeCard } from "../lib/visibility.ts";
import { COLUMN_CHOICES, columnsChoice, DEFAULT_MAX_COLUMNS, move, moveCardToSection, newSection, setCardColumns, setViewType, viewType } from "../lib/sections.ts";
import { Pick } from "../components/Pick.tsx";
import { confirm } from "../components/confirm.tsx";
import { navigate } from "../router.ts";

type View = DashboardView;

/** Where a card lives in the current view: `section` -1 = the view's own `cards`. */
interface CardAt {
  section: number;
  index: number;
}

/** Width choices of a card in a section (label keys `dashboards.editor.width.<n>`). */
const widthItems = () => [
  { value: "", label: t("dashboards.editor.width.default") },
  ...COLUMN_CHOICES.map((n) => ({ value: String(n), label: t(`dashboards.editor.width.${n}`) })),
];

export function DashboardEditor(props: { dashboard: Dashboard; onSaved: (d: Dashboard) => void; onCancel: () => void }) {
  const original = untrack(() => props.dashboard);
  // A dashboard saved with top-level `cards` (older AI saves) is edited, and saved back, as views; HA `conditional`
  // cards as their inner card + `visibility`.
  const start: Dashboard = {
    ...structuredClone(original),
    views: structuredClone(dashboardViews(original)).map((v) => ({
      ...v,
      cards: (Array.isArray(v.cards) ? v.cards : []).map(normalizeCard),
      ...(Array.isArray(v.sections) ? { sections: v.sections.map((s) => ({ ...s, cards: (Array.isArray(s.cards) ? s.cards : []).map(normalizeCard) })) } : {}),
    })),
  };
  delete (start as { cards?: unknown }).cards;
  const draft = signal<Dashboard>(start);
  const title = signal(start.title);
  /** The saved dashboard as text: unsaved edits = any difference. */
  const savedKey = JSON.stringify(start);
  const dirty = () => title() !== start.title || JSON.stringify(draft()) !== savedKey;
  const viewIndex = signal(0);
  const saving = signal(false);
  const cardOpen = signal(false);
  /** The card being edited in the current view; index -1 = a new card for that section. */
  const cardAt = signal<CardAt>({ section: -1, index: -1 });
  const viewOpen = signal(false);
  const viewTitle = signal("");
  /** Unique ids for views so their buttons keep their identity across reorders. */
  let seq = 0;
  const viewKeys = signal<number[]>(start.views.map(() => ++seq));
  /** Row identity of cards / sections across reorders and moves: the object (a replaced one takes over its key). */
  const keys = new WeakMap<object, number>();
  const keyOf = (o: object): number => {
    let k = keys.get(o);
    if (k === undefined) keys.set(o, (k = ++seq));
    return k;
  };
  /** `next` replaces `prev` item by item (same length): replaced items keep their row. */
  const carryKeys = (prev: readonly object[], next: readonly object[]) => {
    if (prev.length !== next.length) return;
    next.forEach((o, i) => o !== prev[i] && keys.set(o, keyOf(prev[i])));
  };
  /** User names for "Shown when the viewer is …" (admins can list users). */
  const userNames = signal<Record<string, string>>({});
  clientEffect(() => {
    if (!isAdmin()) return;
    api
      .users()
      .then((us) => userNames.set(Object.fromEntries(us.map((u) => [u.id, u.name || u.username]))))
      .catch(() => {});
  });
  const userName = (id: string) => userNames()[id] ?? id;

  const view = computed<View | undefined>(() => draft().views[viewIndex()]);
  const setViews = (views: View[]) => draft.set({ ...draft(), views });
  const setView = (p: Partial<View>) => setViews(draft().views.map((v, i) => (i === viewIndex() ? { ...v, ...p } : v)));
  const sections = (): DashboardSection[] => (Array.isArray(view()?.sections) ? view()!.sections! : []);
  const setSections = (next: DashboardSection[]) => {
    carryKeys(sections(), next);
    setView({ sections: next });
  };
  const cardsAt = (section: number): DashboardCard[] =>
    section < 0 ? (Array.isArray(view()?.cards) ? view()!.cards : []) : (sections()[section]?.cards ?? []);
  const setCardsAt = (section: number, cards: DashboardCard[]) => {
    if (section < 0) setView({ cards });
    else setSections(sections().map((s, i) => (i === section ? { ...s, cards } : s)));
  };
  const layout = computed<ViewType>(() => viewType(view() ?? {}));
  const setLayout = (type: string) => {
    const v = view();
    if (!v || type === layout()) return;
    setViews(draft().views.map((x, i) => (i === viewIndex() ? setViewType(v, type as ViewType) : x)));
  };

  const addView = () => {
    setViews([...draft().views, { title: t("dashboards.editor.new_view", { n: draft().views.length + 1 }), cards: [] }]);
    viewKeys.set([...viewKeys(), ++seq]);
    viewIndex.set(draft().views.length - 1);
  };
  const moveView = (d: number) => {
    const i = viewIndex();
    const j = i + d;
    if (j < 0 || j >= draft().views.length) return;
    setViews(move(draft().views, i, d));
    viewKeys.set(move(viewKeys(), i, d));
    viewIndex.set(j);
  };
  const removeView = () => {
    if (draft().views.length <= 1) {
      toast.warning(t("dashboards.editor.one_view_needed"));
      return;
    }
    const i = viewIndex();
    setViews(draft().views.filter((_, k) => k !== i));
    viewKeys.set(viewKeys().filter((_, k) => k !== i));
    viewIndex.set(Math.max(0, i - 1));
  };
  const renameView = () => {
    viewTitle.set(view()?.title ?? "");
    viewOpen.set(true);
  };
  const setBadges = (ids: string[]) => {
    const badges = badgesFromIds(ids, view()?.badges);
    const v: View = { ...view()!, badges };
    if (!badges.length) delete v.badges;
    setViews(draft().views.map((x, i) => (i === viewIndex() ? v : x)));
  };

  const moveCard = (at: CardAt, d: number) => setCardsAt(at.section, move(cardsAt(at.section), at.index, d));
  const removeCard = (at: CardAt) => setCardsAt(at.section, cardsAt(at.section).filter((_, k) => k !== at.index));
  const resizeCard = (at: CardAt, choice: string) =>
    setCardsAt(
      at.section,
      cardsAt(at.section).map((c, k) => (k === at.index ? setCardColumns(c, choice ? Number(choice) : null) : c)),
    );
  const moveToSection = (at: CardAt, to: number) => setSections(moveCardToSection(sections(), at.section, at.index, to));
  const openCard = (at: CardAt) => {
    cardAt.set(at);
    cardOpen.set(true);
  };
  const commitCard = (c: DashboardCard) => {
    const { section, index } = cardAt();
    const cards = cardsAt(section);
    if (index < 0) setCardsAt(section, [...cards, c]);
    else {
      if (cards[index]) keys.set(c, keyOf(cards[index]));
      setCardsAt(
        section,
        cards.map((x, k) => (k === index ? c : x)),
      );
    }
    cardOpen.set(false);
  };

  const addSection = () => setSections([...sections(), newSection(t("dashboards.editor.new_section", { n: sections().length + 1 }))]);
  const moveSection = (i: number, d: number) => setSections(move(sections(), i, d));
  const removeSection = async (i: number) => {
    const n = sections()[i]?.cards?.length ?? 0;
    if (n && !(await confirm({ title: t("dashboards.editor.remove_section_title"), body: t("dashboards.editor.remove_section_body", { n }), confirmLabel: t("dashboards.editor.remove_section"), danger: true })))
      return;
    setSections(sections().filter((_, k) => k !== i));
  };
  const setSectionSpan = (i: number, v: string) =>
    setSections(
      sections().map((s, k) => {
        if (k !== i) return s;
        const out: DashboardSection = { ...s, column_span: Number(v) };
        if (Number(v) <= 1) delete out.column_span;
        return out;
      }),
    );
  const setMaxColumns = (v: string) => {
    const next: View = { ...view()!, max_columns: Number(v) };
    if (!v || Number(v) === DEFAULT_MAX_COLUMNS) delete next.max_columns;
    setViews(draft().views.map((x, i) => (i === viewIndex() ? next : x)));
  };
  /** A section's name in the editor: its first heading, else "Section n". */
  const sectionName = (s: DashboardSection, i: number): string => {
    const h = (s.cards ?? []).find((c) => c.type === "heading" && c.title);
    return h?.title || t("dashboards.editor.section_n", { n: i + 1 });
  };

  /** "Change with Alfred": the chat edits the saved dashboard, so it needs no unsaved edits here. */
  const askAlfred = () => {
    const { section, index: i } = cardAt();
    if (i < 0 || dirty()) {
      toast.warning(t("dashboards.editor.save_first"), { description: t("dashboards.editor.save_first_body") });
      return;
    }
    const c = cardsAt(section)[i];
    if (!c) return;
    // Card number in the view, counting sections in order.
    const n = (section < 0 ? 0 : cardsAt(-1).length + sections().slice(0, section).reduce((sum, s) => sum + (s.cards?.length ?? 0), 0)) + i + 1;
    const type = cardTypeLabel(c.type).toLowerCase();
    const what = c.title ? t("dashboards.editor.ask_card_titled", { title: c.title, type }) : t("dashboards.editor.ask_card", { type });
    // Ends with a space: the user finishes the sentence in the composer.
    const prompt = `${t("dashboards.editor.ask_prompt", { dashboard: start.title, id: start.id, view: view()?.title ?? "", n, what })} `;
    cardOpen.set(false);
    props.onCancel();
    // The home composer shows the shared chat draft; focus it once the home page is up.
    chatDraft.set(prompt);
    navigate("/");
    let tries = 0;
    const focus = () => {
      const el = document.getElementById("home-composer-input") as HTMLTextAreaElement | null;
      if (el) {
        el.focus();
        el.setSelectionRange(prompt.length, prompt.length);
      } else if (++tries < 40) setTimeout(focus, 50);
    };
    setTimeout(focus, 0);
  };

  const save = async () => {
    const d = { ...draft(), title: title() };
    if (!d.title.trim()) {
      toast.danger(t("dashboards.editor.title_needed"));
      return;
    }
    await attempt(
      async () => {
        const saved = await api.saveDashboard({ ...d, title: d.title.trim() });
        toast.success(t("dashboards.editor.saved"));
        props.onSaved(saved);
      },
      t("dashboards.editor.save_failed"),
      undefined,
      saving,
    );
  };

  const rowsAt = (section: number) => cardsAt(section).map((card, index) => ({ key: keyOf(card), card, at: { section, index } }));
  const sectionRows = computed(() => sections().map((s, i) => ({ key: keyOf(s), s, i })));

  /** One card list (the view's cards, or one section's) with its row actions and an "Add card" button. */
  const cardList = (section: () => number) => (
    <div class="flex flex-col gap-2">
      {() =>
        !cardsAt(section()).length ? (
          <p class="rounded-2xl border border-dashed border-separator py-6 text-center text-sm text-muted">
            {section() < 0 ? t("dashboards.editor.no_cards") : t("dashboards.editor.section_empty")}
          </p>
        ) : null
      }
      <For each={rowsAt(section())} by={(r) => r.key}>
        {(r) => (
          <CardRow
            card={r().card}
            index={r().at.index}
            count={cardsAt(r().at.section).length}
            inSections={r().at.section >= 0}
            section={r().at.section}
            sectionItems={sections().map((s, i) => ({ value: String(i), label: sectionName(s, i) }))}
            userName={userName}
            onOpen={() => openCard(r().at)}
            onMove={(d) => moveCard(r().at, d)}
            onRemove={() => removeCard(r().at)}
            onResize={(v) => resizeCard(r().at, v)}
            onMoveTo={(to) => moveToSection(r().at, to)}
          />
        )}
      </For>
      <div>
        <Button size="sm" variant="secondary" onPress={() => openCard({ section: section(), index: -1 })}>
          <Icon icon={Plus} size={14} />
          {t("dashboards.editor.add_card")}
        </Button>
      </div>
    </div>
  );

  return (
    <div class="flex flex-col gap-4">
      <Panel class="flex flex-col gap-4">
        <div class="flex flex-wrap items-end gap-3">
          <TextField variant={FIELD} class="min-w-[12rem] flex-1" label={t("dashboards.editor.title_label")} value={title} />
          <div class="flex gap-2">
            <Button variant="secondary" onPress={() => props.onCancel()}>
              {t("common.action.cancel")}
            </Button>
            <Button variant="primary" isPending={saving()} onPress={save}>
              <Icon icon={Save} size={16} />
              {t("common.action.save")}
            </Button>
          </div>
        </div>
        <div class="flex flex-col gap-2">
          <span class="text-sm font-medium">{t("dashboards.editor.views")}</span>
          <div class="flex flex-wrap items-center gap-1.5">
            <For each={draft().views.map((v, i) => ({ v, i, key: viewKeys()[i] }))} by={(x) => x.key}>
              {(x) => (
                <Button size="sm" variant={viewIndex() === x().i ? "primary" : "secondary"} onPress={() => viewIndex.set(x().i)}>
                  {x().v.title || t("dashboards.heading.untitled")}
                </Button>
              )}
            </For>
            <Button size="sm" variant="ghost" onPress={addView}>
              <Icon icon={Plus} size={14} />
              {t("dashboards.editor.add_view")}
            </Button>
          </div>
          <div class="flex flex-wrap gap-1">
            <Button size="sm" variant="ghost" onPress={renameView}>
              <Icon icon={Pencil} size={14} />
              {t("dashboards.editor.rename")}
            </Button>
            <Button size="sm" variant="ghost" isDisabled={viewIndex() === 0} onPress={() => moveView(-1)}>
              <Icon icon={ArrowLeft} size={14} class="rtl:-scale-x-100" />
              {t("dashboards.editor.view_earlier")}
            </Button>
            <Button size="sm" variant="ghost" isDisabled={viewIndex() >= draft().views.length - 1} onPress={() => moveView(1)}>
              <Icon icon={ArrowRight} size={14} class="rtl:-scale-x-100" />
              {t("dashboards.editor.view_later")}
            </Button>
            <Button size="sm" variant="ghost" class="text-danger" isDisabled={draft().views.length <= 1} onPress={removeView}>
              <Icon icon={Trash2} size={14} />
              {t("dashboards.editor.remove_view")}
            </Button>
          </div>
          {() =>
            hasVisibility(view() ?? {}) ? (
              <p class="flex items-center gap-1.5 text-xs text-muted">
                <Icon icon={Eye} size={12} class="shrink-0" />
                {t("dashboards.editor.this_view", { when: visibilityText(view()?.visibility, userName) })}
              </p>
            ) : null
          }
        </div>
        <div class="flex flex-col gap-2">
          <span class="text-sm font-medium">{t("dashboards.chip.badges")}</span>
          <p class="-mt-1 text-xs text-muted">{t("dashboards.editor.badges_hint")}</p>
          {() => {
            viewIndex();
            return untrack(() => (
              <EntityField
                multiple
                variant="chips"
                strict
                emptyText={t("dashboards.editor.no_badges")}
                placeholder={t("dashboards.editor.badges_placeholder")}
                value={() => badgeIds(view()?.badges)}
                onChange={(v) => setBadges(Array.isArray(v) ? v : [])}
              />
            ));
          }}
        </div>
      </Panel>

      <Panel class="flex flex-col gap-3">
        <div class="flex flex-wrap items-end gap-3">
          <Pick
            variant={FIELD}
            class="min-w-[12rem]"
            label={t("dashboards.editor.layout")}
            items={(["masonry", "sections", "panel"] as const).map((value) => ({ value, label: t(`dashboards.editor.layout_${value}`) }))}
            value={layout()}
            onChange={setLayout}
          />
          {() =>
            layout() === "sections" ? (
              <Pick
                variant={FIELD}
                class="min-w-[10rem]"
                label={t("dashboards.editor.max_columns")}
                items={[1, 2, 3, 4, 5, 6].map((n) => ({ value: String(n), label: t("dashboards.editor.columns_n", { n }) }))}
                value={String(view()?.max_columns ?? DEFAULT_MAX_COLUMNS)}
                onChange={setMaxColumns}
              />
            ) : null
          }
        </div>
        <p class="text-xs text-muted">{tOr(`dashboards.editor.layout_hint_${layout()}`, "")}</p>
      </Panel>

      {() =>
        layout() === "sections" ? (
          untrack(() => (
          <div class="flex flex-col gap-4">
            <For each={sectionRows()} by={(r) => r.key}>
              {(r) => (
                <section class="flex flex-col gap-3 rounded-2xl border border-separator bg-surface-secondary/40 p-3" aria-label={sectionName(r().s, r().i)}>
                  <div class="flex flex-wrap items-center gap-2">
                    <h3 class="min-w-0 flex-1 truncate text-sm font-semibold">{sectionName(r().s, r().i)}</h3>
                    <Pick
                      variant={FIELD}
                      class="shrink-0"
                      aria-label={t("dashboards.editor.section_width")}
                      items={[1, 2, 3, 4].map((n) => ({ value: String(n), label: t("dashboards.editor.section_span", { n }) }))}
                      value={String(r().s.column_span ?? 1)}
                      onChange={(v) => setSectionSpan(r().i, v)}
                    />
                    <div class="flex shrink-0 items-center">
                      <Tip label={t("dashboards.editor.section_up")}>
                        <Button size="sm" variant="ghost" isIconOnly aria-label={t("dashboards.editor.section_up")} isDisabled={r().i === 0} onPress={() => moveSection(r().i, -1)}>
                          <Icon icon={ArrowUp} size={14} />
                        </Button>
                      </Tip>
                      <Tip label={t("dashboards.editor.section_down")}>
                        <Button
                          size="sm"
                          variant="ghost"
                          isIconOnly
                          aria-label={t("dashboards.editor.section_down")}
                          isDisabled={r().i >= sections().length - 1}
                          onPress={() => moveSection(r().i, 1)}
                        >
                          <Icon icon={ArrowDown} size={14} />
                        </Button>
                      </Tip>
                      <Tip label={t("dashboards.editor.remove_section")}>
                        <Button size="sm" variant="ghost" isIconOnly aria-label={t("dashboards.editor.remove_section")} onPress={() => void removeSection(r().i)}>
                          <Icon icon={Trash2} size={14} />
                        </Button>
                      </Tip>
                    </div>
                  </div>
                  {cardList(() => r().i)}
                </section>
              )}
            </For>
            {() =>
              cardsAt(-1).length ? (
                <div class="flex flex-col gap-2">
                  <p class="text-xs text-muted">{t("dashboards.editor.loose_cards")}</p>
                  {untrack(() => cardList(() => -1))}
                </div>
              ) : null
            }
            <div>
              <Button variant="secondary" onPress={addSection}>
                <Icon icon={Plus} size={16} />
                {t("dashboards.editor.add_section")}
              </Button>
            </div>
          </div>
          ))
        ) : (
          untrack(() => cardList(() => -1))
        )
      }

      {() =>
        cardOpen()
          ? untrack(() => (
              <CardModal
                open={cardOpen}
                card={cardAt().index >= 0 ? (cardsAt(cardAt().section)[cardAt().index] ?? null) : null}
                onCommit={commitCard}
                onAsk={askAlfred}
                userName={userName}
              />
            ))
          : null
      }

      <Modal.Content isOpen={viewOpen} size="sm">
        <Modal.Header>
          <Modal.Heading>{t("dashboards.editor.rename_view")}</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          <TextField variant={FIELD} label={t("dashboards.editor.view_title")} value={viewTitle} autoFocus />
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary">
            {t("common.action.cancel")}
          </Button>
          <Button
            variant="primary"
            onPress={() => {
              const name = viewTitle().trim();
              if (!name) return;
              setView({ title: name });
              viewOpen.set(false);
            }}
          >
            {t("dashboards.editor.rename")}
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

/** One card in the editor: open, reorder, remove; in a sections view also its width and "move to section". */
function CardRow(props: {
  card: DashboardCard;
  index: number;
  count: number;
  inSections: boolean;
  section: number;
  sectionItems: { value: string; label: string }[];
  userName: (id: string) => string;
  onOpen: () => void;
  onMove: (d: number) => void;
  onRemove: () => void;
  onResize: (choice: string) => void;
  onMoveTo: (section: number) => void;
}) {
  return (
    <div class="flex flex-wrap items-center gap-3 rounded-2xl border border-separator bg-surface p-3 shadow-xs">
      <span class="flex size-7 shrink-0 items-center justify-center rounded-full bg-surface-secondary text-xs font-medium text-muted">{props.index + 1}</span>
      <button type="button" class="min-w-0 flex-1 text-start" onClick={() => props.onOpen()}>
        <p class="flex min-w-0 items-center gap-2 text-sm font-medium">
          <span class="truncate">{props.card.title || cardTypeLabel(props.card.type)}</span>
          {props.card.title ? <span class="shrink-0 text-xs font-normal text-muted">{cardTypeLabel(props.card.type)}</span> : null}
          {hasVisibility(props.card) ? (
            <Chip size="sm" variant="soft" color="accent" class="shrink-0" title={visibilityText(props.card.visibility, props.userName)}>
              <Icon icon={Eye} size={11} />
              {t("dashboards.editor.conditional")}
            </Chip>
          ) : null}
        </p>
        <p class="truncate text-xs text-muted">{cardSummary(props.card)}</p>
      </button>
      {props.inSections ? (
        <div class="flex shrink-0 flex-wrap items-center gap-2">
          <Pick variant={FIELD} class="shrink-0" aria-label={t("dashboards.editor.card_width")} items={widthItems()} value={columnsChoice(props.card)} onChange={(v) => props.onResize(v)} />
          {props.sectionItems.length > 1 ? (
            <Pick
              variant={FIELD}
              class="shrink-0"
              aria-label={t("dashboards.editor.move_to_section")}
              items={props.sectionItems}
              value={String(props.section)}
              onChange={(v) => props.onMoveTo(Number(v))}
            />
          ) : null}
        </div>
      ) : null}
      <div class="flex shrink-0 items-center">
        <Tip label={t("dashboards.editor.card_up")}>
          <Button size="sm" variant="ghost" isIconOnly aria-label={t("dashboards.editor.card_up")} isDisabled={props.index === 0} onPress={() => props.onMove(-1)}>
            <Icon icon={ArrowUp} size={14} />
          </Button>
        </Tip>
        <Tip label={t("dashboards.editor.card_down")}>
          <Button size="sm" variant="ghost" isIconOnly aria-label={t("dashboards.editor.card_down")} isDisabled={props.index >= props.count - 1} onPress={() => props.onMove(1)}>
            <Icon icon={ArrowDown} size={14} />
          </Button>
        </Tip>
        <Tip label={t("dashboards.editor.card_edit")}>
          <Button size="sm" variant="ghost" isIconOnly aria-label={t("dashboards.editor.card_edit")} onPress={() => props.onOpen()}>
            <Icon icon={Pencil} size={14} />
          </Button>
        </Tip>
        <Tip label={t("dashboards.editor.card_remove")}>
          <Button size="sm" variant="ghost" isIconOnly aria-label={t("dashboards.editor.card_remove")} onPress={() => props.onRemove()}>
            <Icon icon={Trash2} size={14} />
          </Button>
        </Tip>
      </div>
    </div>
  );
}
