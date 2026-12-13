// i18n: strict
// "Find place" in the zone editor (docs/map.md): paste coordinates or a map link (parsed offline, always on), or
// search an address through the hub (opt-in `geocoding`; off → the field is disabled with a link to the setting).
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { ListBox } from "@rivetjs/ui/list-box";
import { SearchField } from "@rivetjs/ui/search-field";
import { Spinner } from "@rivetjs/ui/spinner";
import { TextField } from "@rivetjs/ui/textfield";
import { CircleAlert, CircleCheck, MapPin } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import type { GeoPlace } from "../../api/types.ts";
import { locale, t } from "../../lib/i18n.ts";
import { formatLatLon, parsePlace, type PlaceParse } from "../../lib/placeInput.ts";
import { FIELD } from "../common.tsx";

export interface FoundPlace {
  lat: number;
  lon: number;
  zoom: number;
  /** Short name of an address search result (prefills an empty zone name). */
  name?: string;
}

const MIN_QUERY = 3;
const DEBOUNCE_MS = 600;

/** Zoom that shows a result's bounding box roughly (street level when it has none). */
function zoomFor(p: GeoPlace): number {
  if (!p.bbox) return 16;
  const span = Math.max(Math.abs(p.bbox[2] - p.bbox[0]), Math.abs(p.bbox[3] - p.bbox[1]), 0.0005);
  return Math.max(4, Math.min(18, Math.round(Math.log2(360 / span)) - 1));
}

export function PlaceFinder(props: {
  /** Address search is on (core config `geocoding.enabled`). */
  searchOn: boolean;
  onFound: (p: FoundPlace) => void;
  /** Go to Settings › Zones › Address search (closes the dialog). */
  onOpenSettings: () => void;
}) {
  const paste = signal("");
  const parsed = signal<PlaceParse>({ kind: "none" });
  const query = signal("");
  const results = signal<GeoPlace[]>([]);
  const busy = signal(false);
  const error = signal("");
  const searched = signal("");
  let last = "";
  let ctl: AbortController | null = null;

  clientEffect(() => {
    const r = parsePlace(paste());
    parsed.set(r);
    if (r.kind === "point") {
      const key = `${r.lat},${r.lon},${r.zoom}`;
      if (key !== last) {
        last = key;
        untrack(() => props.onFound({ lat: r.lat, lon: r.lon, zoom: r.zoom }));
      }
    }
  });

  const run = async (raw: string) => {
    const q = raw.trim();
    if (!props.searchOn || q.length < MIN_QUERY || q === untrack(searched)) return;
    searched.set(q);
    ctl?.abort();
    const mine = new AbortController();
    ctl = mine;
    busy.set(true);
    error.set("");
    try {
      const r = await api.geocode(q, locale(), mine.signal);
      if (ctl !== mine) return;
      results.set(r.results);
    } catch (e) {
      if ((e as Error).name === "AbortError" || ctl !== mine) return;
      results.set([]);
      error.set(errorMessage(e));
      searched.set("");
    }
    busy.set(false);
  };

  // Search after a pause in typing (Enter searches at once).
  clientEffect(() => {
    const q = query();
    if (!props.searchOn || q.trim().length < MIN_QUERY) return;
    const id = setTimeout(() => void run(q), DEBOUNCE_MS);
    return () => clearTimeout(id);
  });

  const pick = (key: string | number) => {
    const p = untrack(results)[Number(key)];
    if (p) props.onFound({ lat: p.lat, lon: p.lon, zoom: zoomFor(p), name: p.name });
  };

  return (
    <div class="flex flex-col gap-3 rounded-xl border border-separator p-3">
      <TextField variant={FIELD} label={t("map.find.paste")} value={paste} placeholder={t("map.find.paste_placeholder")} description={t("map.find.paste_hint")} />
      {parsed().kind === "point" && (
        <p class="-mt-1 flex items-center gap-1.5 text-xs text-success" role="status">
          <Icon icon={CircleCheck} size={14} />
          {t("map.find.found", { at: formatLatLon((parsed() as { lat: number }).lat, (parsed() as { lon: number }).lon) })}
        </p>
      )}
      {parsed().kind !== "point" && parsed().kind !== "none" && (
        <p class="-mt-1 flex items-start gap-1.5 text-xs text-warning" role="status">
          <Icon icon={CircleAlert} size={14} class="mt-px shrink-0" />
          {parsed().kind === "short_link" ? t("map.find.short_link") : parsed().kind === "out_of_range" ? t("map.find.out_of_range") : t("map.find.no_coords")}
        </p>
      )}
      {parsed().kind === "none" && paste().trim() !== "" && (
        <p class="-mt-1 text-xs text-muted" role="status">
          {t("map.find.not_recognised")}
        </p>
      )}

      <SearchField
        variant={FIELD}
        label={t("map.find.search")}
        value={query}
        placeholder={t("map.find.search_placeholder")}
        isDisabled={!props.searchOn}
        description={props.searchOn ? t("map.find.search_hint") : undefined}
        onSubmit={(q: string) => {
          searched.set("");
          void run(q);
        }}
      />
      {!props.searchOn && (
        <p class="-mt-1 text-xs text-muted">
          {t("map.find.search_off")}{" "}
          <a
            href="#/settings/zones/address-search"
            class="text-accent underline underline-offset-2"
            onClick={() => props.onOpenSettings()}
          >
            {t("map.find.search_off_link")}
          </a>
        </p>
      )}
      {busy() && (
        <p class="flex items-center gap-2 text-xs text-muted" role="status">
          <Spinner size="sm" />
          {t("map.find.searching")}
        </p>
      )}
      {error() && (
        <p class="text-xs text-danger" role="alert">
          {error()}
        </p>
      )}
      {!busy() && !error() && searched() !== "" && results().length === 0 && (
        <p class="text-xs text-muted" role="status">
          {t("map.find.no_results")}
        </p>
      )}
      {results().length > 0 && (
        <ListBox aria-label={t("map.find.results")} items={results().map((r, i) => ({ ...r, id: i }))} onAction={pick} class="max-h-56 overflow-y-auto">
          {(r: GeoPlace & { id: number }) => (
            <ListBox.Item id={r.id} textValue={r.display_name || r.name}>
              <div class="flex min-w-0 items-start gap-2">
                <Icon icon={MapPin} size={14} class="mt-0.5 shrink-0 text-muted" />
                <div class="flex min-w-0 flex-col">
                  <span class="truncate font-medium">{r.name}</span>
                  {r.display_name && r.display_name !== r.name && <span class="truncate text-xs text-muted">{r.display_name}</span>}
                </div>
              </div>
            </ListBox.Item>
          )}
        </ListBox>
      )}
      {props.searchOn && <p class="text-xs text-muted">{t("map.find.osm_credit")}</p>}
    </div>
  );
}
