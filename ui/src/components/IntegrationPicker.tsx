// i18n: strict
// The integration catalogue as a searchable pick list ("Add integration"): the Integrations page's picker dialog and
// the "Add by brand" step of the Add device sheet. Name hits first (prefix, word, anywhere), description hits last.
import { Icon } from "@rivetjs/kit/icon";
import { computed, type Signal } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { SearchField } from "@rivetjs/ui/search-field";
import { ChevronRight, SearchX } from "lucide";
import type { Integration } from "../api/types.ts";
import { integrationIcon } from "../lib/domainIcon.ts";
import { t } from "../lib/i18n.ts";
import { Empty, FIELD_CLASS } from "./common.tsx";

/** Integrations matching `q`, best first (all of them, by name, for an empty query). */
export function rankIntegrations(list: Integration[], query: string, limit = Infinity): Integration[] {
  const q = query.trim().toLowerCase();
  const all = [...list].sort((a, b) => a.name.localeCompare(b.name));
  if (!q) return all.slice(0, limit);
  const rank = (i: Integration) => {
    const n = `${i.name} ${i.domain}`.toLowerCase();
    return n.startsWith(q) ? 0 : n.split(/[\s_-]+/).some((w) => w.startsWith(q)) ? 1 : n.includes(q) ? 2 : i.description.toLowerCase().includes(q) ? 3 : 9;
  };
  return all
    .map((i) => ({ i, r: rank(i) }))
    .filter((x) => x.r < 9)
    .sort((a, b) => a.r - b.r)
    .slice(0, limit)
    .map((x) => x.i);
}

export function IntegrationPicker(props: {
  integrations: () => Integration[];
  query: Signal<string>;
  onPick: (i: Integration) => void;
  autoFocus?: boolean;
  /** Rows shown at most (the sheet shows a short list; the dialog all of them). */
  limit?: number;
}) {
  const available = computed(() => rankIntegrations(props.integrations(), props.query(), props.limit));
  return (
    <div class="flex flex-col gap-3">
      <SearchField value={props.query} aria-label={t("devices.integrations.search_all")} class={FIELD_CLASS.searchField} autoFocus={props.autoFocus}>
        <SearchField.Group>
          <SearchField.SearchIcon />
          <SearchField.Input placeholder={t("devices.integrations.pick_placeholder")} />
          <SearchField.ClearButton />
        </SearchField.Group>
      </SearchField>
      {() =>
        !available().length ? (
          <Empty size="sm" icon={SearchX} title={t("devices.integrations.no_match_q", { q: props.query() })} />
        ) : (
          <ul class="-mx-2 flex flex-col">
            <For each={available()} by={(i) => i.domain}>
              {(i) => (
                <li>
                  <button
                    type="button"
                    class="flex w-full min-w-0 items-center gap-3 rounded-xl px-2 py-2.5 text-start transition-colors hover:bg-default focus-visible:bg-default focus-visible:outline-none"
                    onClick={() => props.onPick(i())}
                  >
                    <div class="flex size-9 shrink-0 items-center justify-center rounded-xl bg-default text-muted">
                      <Icon icon={integrationIcon(i().domain, i().kind === "plugin")} size={18} />
                    </div>
                    <div class="min-w-0 flex-1">
                      <p class="flex items-center gap-2 truncate text-sm font-medium text-foreground">
                        {i().name}
                        {i().entries.length > 0 && <span class="text-xs font-normal text-muted">· {t("devices.integrations.set_up_count", { n: i().entries.length })}</span>}
                      </p>
                      <p class="line-clamp-1 text-xs text-muted">{i().description}</p>
                    </div>
                    <Icon icon={ChevronRight} size={16} class="shrink-0 text-muted rtl:-scale-x-100" />
                  </button>
                </li>
              )}
            </For>
          </ul>
        )
      }
    </div>
  );
}
