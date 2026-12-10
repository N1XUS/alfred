// i18n: strict
// Dashboard edit mode: title, views (add / rename / reorder / remove, badges) and cards per view
// (add / configure / reorder / remove). Unknown fields on the dashboard, views and cards are kept.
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
import type { Dashboard, DashboardCard, DashboardView } from "../api/types.ts";
import { FIELD, Panel } from "../components/common.tsx";
import { CardModal, cardSummary, cardTypeLabel, visibilityText } from "../components/dashboard/CardModal.tsx";
import { EntityField } from "../components/EntityField.tsx";
import { Tip } from "../components/Tip.tsx";
import { draft as chatDraft } from "../lib/chat.ts";
import { t } from "../lib/i18n.ts";
import { badgeIds, badgesFromIds, dashboardViews, hasVisibility, normalizeCard } from "../lib/visibility.ts";
import { navigate } from "../router.ts";

type View = DashboardView;

const move = <T,>(l: T[], i: number, j: number): T[] => {
  if (j < 0 || j >= l.length) return l;
  const out = [...l];
  [out[i], out[j]] = [out[j], out[i]];
  return out;
};

export function DashboardEditor(props: { dashboard: Dashboard; onSaved: (d: Dashboard) => void; onCancel: () => void }) {
  const original = untrack(() => props.dashboard);
  // A dashboard saved with top-level `cards` (older AI saves) is edited, and saved back, as views; HA `conditional`
  // cards as their inner card + `visibility`.
  const start: Dashboard = {
    ...structuredClone(original),
    views: structuredClone(dashboardViews(original)).map((v) => ({ ...v, cards: (Array.isArray(v.cards) ? v.cards : []).map(normalizeCard) })),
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
  /** Index of the card being edited in the current view; -1 = new card. */
  const cardIndex = signal(-1);
  const viewOpen = signal(false);
  const viewTitle = signal("");
  /** Unique ids for views / cards so list rows keep their identity across reorders. */
  let seq = 0;
  const viewKeys = signal<number[]>(start.views.map(() => ++seq));
  const cardKeys = signal<number[][]>(start.views.map((v) => (v.cards ?? []).map(() => ++seq)));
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
  const setCards = (cards: DashboardCard[]) => setView({ cards });

  const addView = () => {
    setViews([...draft().views, { title: t("dashboards.editor.new_view", { n: draft().views.length + 1 }), cards: [] }]);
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
      toast.warning(t("dashboards.editor.one_view_needed"));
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
  const setBadges = (ids: string[]) => {
    const badges = badgesFromIds(ids, view()?.badges);
    const v: View = { ...view()!, badges };
    if (!badges.length) delete v.badges;
    setViews(draft().views.map((x, i) => (i === viewIndex() ? v : x)));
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

  /** "Change with Alfred": the chat edits the saved dashboard, so it needs no unsaved edits here. */
  const askAlfred = () => {
    const i = cardIndex();
    if (i < 0 || dirty()) {
      toast.warning(t("dashboards.editor.save_first"), { description: t("dashboards.editor.save_first_body") });
      return;
    }
    const c = view()?.cards[i];
    if (!c) return;
    const type = cardTypeLabel(c.type).toLowerCase();
    const what = c.title ? t("dashboards.editor.ask_card_titled", { title: c.title, type }) : t("dashboards.editor.ask_card", { type });
    // Ends with a space: the user finishes the sentence in the composer.
    const prompt = `${t("dashboards.editor.ask_prompt", { dashboard: start.title, id: start.id, view: view()?.title ?? "", n: i + 1, what })} `;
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

      <div class="flex flex-col gap-2">
        {() =>
          !rows().length ? (
            <p class="rounded-2xl border border-dashed border-separator py-10 text-center text-sm text-muted">{t("dashboards.editor.no_cards")}</p>
          ) : null
        }
        <For each={rows()} by={(r) => r.key}>
          {(r) => (
            <div class="flex items-center gap-3 rounded-2xl border border-separator bg-surface p-3 shadow-xs">
              <span class="flex size-7 shrink-0 items-center justify-center rounded-full bg-surface-secondary text-xs font-medium text-muted">{r().i + 1}</span>
              <button type="button" class="min-w-0 flex-1 text-start" onClick={() => openCard(r().i)}>
                <p class="flex min-w-0 items-center gap-2 text-sm font-medium">
                  <span class="truncate">{r().card.title || cardTypeLabel(r().card.type)}</span>
                  {r().card.title ? <span class="shrink-0 text-xs font-normal text-muted">{cardTypeLabel(r().card.type)}</span> : null}
                  {hasVisibility(r().card) ? (
                    <Chip size="sm" variant="soft" color="accent" class="shrink-0" title={visibilityText(r().card.visibility, userName)}>
                      <Icon icon={Eye} size={11} />
                      {t("dashboards.editor.conditional")}
                    </Chip>
                  ) : null}
                </p>
                <p class="truncate text-xs text-muted">{cardSummary(r().card)}</p>
              </button>
              <div class="flex shrink-0 items-center">
                <Tip label={t("dashboards.editor.card_up")}>
                  <Button size="sm" variant="ghost" isIconOnly aria-label={t("dashboards.editor.card_up")} isDisabled={r().i === 0} onPress={() => moveCard(r().i, -1)}>
                    <Icon icon={ArrowUp} size={14} />
                  </Button>
                </Tip>
                <Tip label={t("dashboards.editor.card_down")}>
                  <Button
                    size="sm"
                    variant="ghost"
                    isIconOnly
                    aria-label={t("dashboards.editor.card_down")}
                    isDisabled={r().i >= rows().length - 1}
                    onPress={() => moveCard(r().i, 1)}
                  >
                    <Icon icon={ArrowDown} size={14} />
                  </Button>
                </Tip>
                <Tip label={t("dashboards.editor.card_edit")}>
                  <Button size="sm" variant="ghost" isIconOnly aria-label={t("dashboards.editor.card_edit")} onPress={() => openCard(r().i)}>
                    <Icon icon={Pencil} size={14} />
                  </Button>
                </Tip>
                <Tip label={t("dashboards.editor.card_remove")}>
                  <Button size="sm" variant="ghost" isIconOnly aria-label={t("dashboards.editor.card_remove")} onPress={() => removeCard(r().i)}>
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
            {t("dashboards.editor.add_card")}
          </Button>
        </div>
      </div>

      {() =>
        cardOpen()
          ? untrack(() => (
              <CardModal
                open={cardOpen}
                card={cardIndex() >= 0 ? (view()?.cards[cardIndex()] ?? null) : null}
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
