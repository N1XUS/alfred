// i18n: strict
// Map panel (docs/map.md): home, zones and people / device trackers with GPS, live; a list of everyone with where they
// are and when they were last seen. No street map unless an admin turned it on (Settings › Zones).
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { MapPinned, Settings2, Smartphone, User } from "lucide";
import { config, isAdmin } from "../api/store.ts";
import { allStates } from "../api/ws.ts";
import { PageHeader } from "../components/common.tsx";
import { openEntity } from "../components/entityDialog.ts";
import { LiveMap, whereText } from "../components/map/LiveMap.tsx";
import { distanceLabel } from "../components/map/MapView.tsx";
import { relativeTime } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { peopleOf } from "../lib/mapItems.ts";
import { href } from "../router.ts";

/** Host part of a tile URL template (shown in the privacy note). */
export function tileHost(url: string): string {
  const m = /^https?:\/\/([^/{}]+)/.exec(url);
  return m ? m[1] : url;
}

export function MapPage() {
  const people = computed(() => peopleOf(allStates().filter((s) => s.entity_id.startsWith("person.") || s.entity_id.startsWith("device_tracker."))));
  return (
    <div>
      <PageHeader
        title={t("shell.nav.map")}
        subtitle={t("map.subtitle")}
        actions={
          isAdmin() ? (
            <a href={href("/settings/zones")} class="inline-flex items-center gap-1.5 text-sm text-accent hover:underline">
              <Icon icon={Settings2} size={15} />
              {t("map.edit_zones")}
            </a>
          ) : undefined
        }
      />
      <div class="grid gap-4 lg:grid-cols-[minmax(0,1fr)_18rem]">
        <LiveMap class="h-[60vh] min-h-[360px]" />
        <section aria-labelledby="map-people" class="rounded-2xl border border-separator bg-surface p-3 shadow-xs">
          <h2 id="map-people" class="mb-2 px-1 text-sm font-semibold">
            {t("map.people")}
          </h2>
          {!people().length && <p class="px-1 py-3 text-sm text-muted">{t("map.no_people")}</p>}
          <ul class="flex flex-col">
            <For each={people()} by={(p) => p.entityId}>
              {(p) => (
                <li>
                  <button
                    type="button"
                    class="flex w-full items-center gap-3 rounded-xl px-2 py-2 text-start outline-none hover:bg-surface-secondary focus-visible:ring-2 focus-visible:ring-focus"
                    onClick={() => openEntity(p().entityId)}
                  >
                    <span class="grid size-8 shrink-0 place-items-center rounded-full bg-accent-soft text-accent">
                      <Icon icon={p().kind === "person" ? User : Smartphone} size={15} />
                    </span>
                    <span class="min-w-0 flex-1">
                      <span class="block truncate text-sm font-medium">{p().name}</span>
                      <span class="block truncate text-xs text-muted">
                        {whereText(p())}
                        {p().accuracy ? ` · ${t("map.accuracy", { distance: distanceLabel(Math.round(p().accuracy!), "m") })}` : ""}
                        {p().lat === null ? ` · ${t("map.no_gps")}` : ""}
                      </span>
                    </span>
                    <span class="shrink-0 text-xs tabular-nums text-muted" title={t("map.last_seen")}>
                      {relativeTime(p().lastUpdated)}
                    </span>
                  </button>
                </li>
              )}
            </For>
          </ul>
          <p class="mt-3 flex items-start gap-1.5 px-1 text-xs text-muted">
            <Icon icon={MapPinned} size={13} class="mt-0.5 shrink-0" />
            {config()?.map_tiles?.enabled ? t("map.tiles_note", { host: tileHost(config()!.map_tiles!.url) }) : t("map.private_note")}
          </p>
        </section>
      </div>
    </div>
  );
}
