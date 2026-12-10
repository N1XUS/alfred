// i18n: strict
// Dashboard building blocks shared by the Overview and the heading card: the visibility gate (live conditions, see
// lib/visibility.ts), the entity chip (icon + name + state, tap → entity dialog) and the badges row.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { For, Show } from "@rivetjs/runtime/dom";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { Chip } from "@rivetjs/ui/chip";
import { entityName, isAdmin, registryById, role, user } from "../../api/store.ts";
import { entity, entitiesLoaded } from "../../api/ws.ts";
import { formatState, isActive } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";
import { entityIcon } from "../../lib/icons.ts";
import { isVisible, normalizeBadge, visibleIds, type Badge, type VisibilityContext } from "../../lib/visibility.ts";
import { openEntity } from "../entityDialog.ts";

/** Viewport width (CSS px) for `screen` conditions; 0 until the Overview measures it. */
export const viewportWidth = signal(0);

/** Live context for visibility conditions: entity states from the socket (already scoped by the hub), the signed-in user. */
export const dashboardContext: VisibilityContext = {
  state: (id) => entity(id)()?.state,
  userId: () => user()?.id ?? null,
  role: () => (user() ? role() : null),
  media: (q) => {
    if (!viewportWidth()) return undefined;
    const mm = (globalThis as { matchMedia?: (q: string) => { matches: boolean } }).matchMedia;
    return mm ? mm(q).matches : undefined;
  },
};

/** Ids a card shows to the signed-in user (admins also see missing ones; others only what the hub sent). */
export function shownIds(ids: readonly string[]): string[] {
  if (!entitiesLoaded()) return [...ids];
  return visibleIds(ids, (id) => entity(id)() !== undefined, isAdmin());
}

/** Renders its children while every condition in `when` holds (no conditions = always). */
export function Gate(props: { when: unknown; children: Content }) {
  const shown = computed(() => isVisible(props.when, dashboardContext));
  return <Show when={shown()}>{props.children}</Show>;
}

/** One entity as a pill: icon, name, state. Tap opens the entity dialog. */
export function EntityChip(props: { badge: Badge }) {
  const st = () => entity(props.badge.entity)();
  const name = () => props.badge.name || entityName(props.badge.entity, st());
  return (
    <button
      type="button"
      class="shrink-0 rounded-full outline-none focus-visible:ring-2 focus-visible:ring-focus"
      aria-label={t("dashboards.chip.aria", { name: name(), state: formatState(st()) })}
      onClick={() => openEntity(props.badge.entity)}
    >
      <Chip size="lg" variant="soft" color={isActive(st()) ? "accent" : "default"} class="gap-1.5 hover:brightness-95">
        <Icon icon={entityIcon(props.badge.entity, st(), props.badge.icon ?? registryById().get(props.badge.entity)?.icon)} size={14} />
        <span class="max-w-[10rem] truncate text-muted">{name()}</span>
        <span class="font-medium tabular-nums">{formatState(st())}</span>
      </Chip>
    </button>
  );
}

/** A row of entity chips; badges hidden by their own conditions or outside the user's scope drop out. */
export function BadgeRow(props: { badges: unknown; class?: string }) {
  const items = computed(() => {
    const all = (Array.isArray(props.badges) ? props.badges : []).map(normalizeBadge).filter((b): b is Badge => !!b);
    const allowed = new Set(shownIds(all.map((b) => b.entity)));
    return all.filter((b) => allowed.has(b.entity) && isVisible(b.visibility, dashboardContext));
  });
  return (
    <Show when={items().length > 0}>
      <div class={`flex flex-wrap items-center gap-2 ${props.class ?? ""}`} role="list" aria-label={t("dashboards.chip.badges")}>
        <For each={items()} by={(b) => b.entity}>
          {(b) => (
            <div role="listitem">
              <EntityChip badge={b()} />
            </div>
          )}
        </For>
      </div>
    </Show>
  );
}
