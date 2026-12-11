// i18n: strict
// Home Assistant style dashboard cards (docs/dashboard-cards.md): history-graph, logbook, glance, media-control and
// iframe (picture-elements lives in PictureElementsCard.tsx). Config keys follow HA; parsing and the URL / sandbox
// rules are pure helpers in haCards.ts. Loaded on demand by the Overview.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { ArrowRight, Globe, History } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { callService, entityAreaId, entityName, registryById } from "../../api/store.ts";
import type { DashboardCard, LogbookEntry } from "../../api/types.ts";
import { entity } from "../../api/ws.ts";
import { formatState, isActive, relativeTime } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";
import { entityIcon } from "../../lib/icons.ts";
import { href } from "../../router.ts";
import { EntityTile } from "../EntityTile.tsx";
import { toggle } from "../controls.tsx";
import { openEntity } from "../entityDialog.ts";
import { HistoryChart } from "../HistoryChart.tsx";
import { shownIds } from "./EntityChip.tsx";
import {
  aspectPercent,
  entityRows,
  glanceLayout,
  hoursToShow,
  iframeSandbox,
  iframeUrl,
  inLogbookScope,
  logbookScope,
  maxItems,
  splitHistoryEntities,
  tapAction,
  type EntityRow,
  type TapAction,
} from "./haCards.ts";

const CARD = "col-span-full rounded-2xl border border-separator bg-surface p-4 shadow-xs";

/** Run a card tap action on `entityId` (perform-action calls the service with its own data / target). */
export function runTap(action: TapAction, entityId: string | undefined): void {
  if (action.action === "none") return;
  if (action.action === "perform-action") return void callService(action.domain, action.service, action.data);
  if (!entityId) return;
  if (action.action === "toggle") toggle(entity(entityId)());
  else openEntity(entityId);
}

// ---------------------------------------------------------------- history-graph

/** Numeric entities as line charts, the others as state timelines, over `hours_to_show` (default 24 h). */
export function HistoryGraphCard(props: { card: DashboardCard }) {
  const hours = () => hoursToShow(props.card.hours_to_show);
  const ids = computed(() => shownIds(entityRows(props.card.entities).map((r) => r.entity)));
  // A string key: the charts are rebuilt only when the split changes, not on every state update.
  const key = computed(() => JSON.stringify(splitHistoryEntities(ids(), (id) => entity(id)())));
  return (
    <Show when={ids().length > 0}>
      <div class={`${CARD} flex flex-col gap-4`}>
        {props.card.title && <h3 class="font-semibold">{props.card.title}</h3>}
        {() => {
          const split = JSON.parse(key()) as { numeric: string[]; timeline: string[] };
          return untrack(() => (
            <>
              {split.numeric.map((id) => (
                <div>
                  <p class="mb-1 text-sm text-muted">{entityName(id)}</p>
                  <HistoryChart entityId={id} hours={hours()} unit={entity(id)()?.attributes.unit_of_measurement} height={140} />
                </div>
              ))}
              {split.timeline.length > 0 && (
                <div class="flex flex-col gap-2">
                  {split.timeline.map((id) => (
                    <div>
                      <p class="mb-1 text-sm text-muted">{entityName(id)}</p>
                      <HistoryChart entityId={id} hours={hours()} height={48} />
                    </div>
                  ))}
                </div>
              )}
            </>
          ));
        }}
      </div>
    </Show>
  );
}

// ---------------------------------------------------------------- logbook

/** Logbook rows for `entities` / `target` (all when unset) over `hours_to_show`; tap a row → entity dialog. */
export function LogbookCard(props: { card: DashboardCard }) {
  const hours = () => hoursToShow(props.card.hours_to_show, 24, 168);
  const limit = () => maxItems(props.card.max_items);
  const scope = computed(() => logbookScope(props.card));
  const log = signal<LogbookEntry[] | null>(null);
  const error = signal("");
  clientEffect(() => {
    const back = hours();
    const load = () =>
      api
        .logbook(new Date(Date.now() - back * 3600_000).toISOString())
        .then((rows) => {
          log.set(Array.isArray(rows) ? rows : []);
          error.set("");
        })
        .catch((err) => error.set(errorMessage(err)));
    void load();
    const id = setInterval(() => void load(), 60_000);
    return () => clearInterval(id);
  });
  const rows = computed(() =>
    (log() ?? [])
      .filter((e) => inLogbookScope(scope(), e.entity_id, e.entity_id ? entityAreaId(e.entity_id) : null, e.entity_id ? registryById().get(e.entity_id)?.device_id : null))
      .sort((a, b) => Date.parse(b.when) - Date.parse(a.when))
      .slice(0, limit())
      .map((e, i) => ({ ...e, key: `${i}:${e.when}:${e.entity_id ?? ""}` })),
  );
  return (
    <div class={CARD}>
      <div class="mb-2 flex items-center justify-between gap-2">
        <h3 class="flex items-center gap-2 font-semibold">
          <Icon icon={History} size={16} class="text-muted" />
          {props.card.title || t("dashboards.ha_card.logbook_title")}
        </h3>
        <a href={href("/logbook")} class="inline-flex items-center gap-1 text-xs text-accent hover:underline">
          {t("dashboards.card.logbook")}
          <Icon icon={ArrowRight} size={12} class="rtl:-scale-x-100" />
        </a>
      </div>
      {() =>
        error() && !log() ? (
          <p class="text-sm text-muted">{t("dashboards.card.activity_unavailable", { error: error() })}</p>
        ) : !log() ? (
          <div class="flex flex-col gap-2">
            <Skeleton class="h-9 rounded-xl" />
            <Skeleton class="h-9 rounded-xl" />
          </div>
        ) : !rows().length ? (
          <p class="py-3 text-sm text-muted">{t("dashboards.card.activity_empty", { hours: hours() })}</p>
        ) : null
      }
      <ul class="-mx-2 flex flex-col">
        <For each={rows()} by={(r) => r.key}>
          {(r) => (
            <li>
              <button
                type="button"
                class="flex w-full items-start gap-3 rounded-xl px-2 py-2 text-start outline-none hover:bg-surface-secondary focus-visible:ring-2 focus-visible:ring-focus disabled:cursor-default disabled:hover:bg-transparent"
                disabled={!r().entity_id}
                onClick={() => {
                  const id = r().entity_id;
                  if (id) openEntity(id);
                }}
              >
                <span class="mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-full bg-surface-secondary text-muted">
                  <Icon icon={r().entity_id ? entityIcon(r().entity_id!, entity(r().entity_id!)()) : History} size={14} />
                </span>
                <span class="min-w-0 flex-1">
                  <span class="block truncate text-sm font-medium">{r().name}</span>
                  {r().message && <span class="line-clamp-2 block text-xs text-muted">{r().message}</span>}
                </span>
                <span class="shrink-0 pt-0.5 text-xs tabular-nums text-muted">{relativeTime(r().when)}</span>
              </button>
            </li>
          )}
        </For>
      </ul>
    </div>
  );
}

// ---------------------------------------------------------------- glance

function GlanceItem(props: { row: EntityRow; showName: boolean; showIcon: boolean; showState: boolean; cardTap: unknown }) {
  const st = () => entity(props.row.entity)();
  const name = () => props.row.name || entityName(props.row.entity, st());
  const action = () => tapAction(props.row.tap_action ?? props.cardTap);
  return (
    <button
      type="button"
      class="flex min-w-0 flex-col items-center gap-1 rounded-xl px-1 py-2 text-center outline-none hover:bg-surface-secondary focus-visible:ring-2 focus-visible:ring-focus disabled:cursor-default disabled:hover:bg-transparent"
      aria-label={t("dashboards.chip.aria", { name: name(), state: formatState(st()) })}
      disabled={action().action === "none"}
      onClick={() => runTap(action(), props.row.entity)}
    >
      {props.showName && <span class="w-full truncate text-xs text-muted">{name()}</span>}
      {props.showIcon && (
        <Icon
          icon={entityIcon(props.row.entity, st(), props.row.icon ?? registryById().get(props.row.entity)?.icon)}
          size={22}
          class={isActive(st()) ? "text-accent" : "text-muted"}
        />
      )}
      {props.showState && <span class="w-full truncate text-sm font-medium tabular-nums">{formatState(st())}</span>}
    </button>
  );
}

/** A compact grid of icon + name + state; tap = entity dialog (or the row's / card's `tap_action`). */
export function GlanceCard(props: { card: DashboardCard }) {
  const rows = computed(() => {
    const all = entityRows(props.card.entities);
    const allowed = new Set(shownIds(all.map((r) => r.entity)));
    return all.filter((r) => allowed.has(r.entity));
  });
  const layout = computed(() => glanceLayout(props.card, rows().length));
  return (
    <Show when={rows().length > 0}>
      <div class={CARD}>
        {props.card.title && <h3 class="mb-2 font-semibold">{props.card.title}</h3>}
        <div class="grid gap-1" style={{ "grid-template-columns": `repeat(${layout().columns}, minmax(0, 1fr))` }}>
          <For each={rows()} by={(r) => r.entity}>
            {(r) => (
              <GlanceItem row={r()} showName={layout().showName} showIcon={layout().showIcon} showState={layout().showState} cardTap={props.card.tap_action} />
            )}
          </For>
        </div>
      </div>
    </Show>
  );
}

// ---------------------------------------------------------------- media-control

/** One media player with the full media widget (artwork, title, transport, volume, source). */
export function MediaControlCard(props: { card: DashboardCard }) {
  const id = () => (typeof props.card.entity === "string" ? props.card.entity : "");
  return (
    <Show
      when={!!id() && shownIds([id()]).length > 0}
      fallback={!id() ? <div class="col-span-full rounded-2xl border border-dashed border-separator p-4 text-sm text-muted">{t("dashboards.overview.widget_no_entity")}</div> : null}
    >
      <div class="col-span-full grid grid-cols-2 gap-3 @xl:grid-cols-3 @xl:gap-4 @3xl:grid-cols-4">
        <EntityTile entityId={id()} widget="media_player.full" size="large" />
      </div>
    </Show>
  );
}

// ---------------------------------------------------------------- iframe

/**
 * A web page in a sandboxed frame (`url`, `aspect_ratio`). Only http(s) URLs or hub paths; never `allow-same-origin`
 * together with `allow-scripts` for Alfred's own origin; no referrer. Only admins can save dashboards.
 */
export function IframeCard(props: { card: DashboardCard }) {
  const url = () => iframeUrl(props.card.url);
  /** The page origin (browser only): the frame renders once it is known. */
  const origin = signal("");
  clientEffect(() => {
    origin.set(location.origin);
  });
  const title = () => props.card.title || t("dashboards.ha_card.iframe_title");
  return (
    <div class="col-span-full overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
      {props.card.title && <h3 class="px-4 pb-2 pt-3 font-semibold">{props.card.title}</h3>}
      {() =>
        !url() ? (
          <p class="flex items-center gap-2 p-4 text-sm text-muted">
            <Icon icon={Globe} size={16} />
            {t("dashboards.ha_card.iframe_bad_url")}
          </p>
        ) : (
          <div class="relative w-full" style={{ "padding-top": `${aspectPercent(props.card.aspect_ratio)}%` }}>
            {origin() ? (
              <iframe
                class="absolute inset-0 size-full border-0"
                src={url()!}
                title={title()}
                sandbox={iframeSandbox(url()!, origin())}
                referrerPolicy="no-referrer"
                loading="lazy"
              />
            ) : (
              <Skeleton class="absolute inset-0" />
            )}
          </div>
        )
      }
    </div>
  );
}
