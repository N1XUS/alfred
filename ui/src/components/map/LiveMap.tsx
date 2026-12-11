// i18n: strict
// Live map of home, zones and the people / trackers the user can see (Map page and `map` dashboard cards). States
// come from the WebSocket stream, already filtered by the hub to the user's role and scope.
import { computed } from "@rivetjs/reactivity";
import { allStates } from "../../api/ws.ts";
import { config } from "../../api/store.ts";
import { relativeTime } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";
import { initials, peopleOf, zonesOf, type PersonItem } from "../../lib/mapItems.ts";
import { openEntity } from "../entityDialog.ts";
import { MapView, type MapCircle, type MapMarker } from "./MapView.tsx";

/** Where someone is, in words: at home, away, or a zone's name. */
export function whereText(p: PersonItem): string {
  if (p.state === "home") return t("map.at_home");
  if (p.state === "not_home") return t("map.away");
  if (p.state === "unknown" || p.state === "unavailable") return t("map.unknown_place");
  return p.state;
}

export function LiveMap(props: { entities?: string[]; zones?: boolean; class?: string; label?: string }) {
  const states = computed(() => allStates().filter((s) => s.entity_id.startsWith("zone.") || s.entity_id.startsWith("person.") || s.entity_id.startsWith("device_tracker.")));
  const zones = computed(() => zonesOf(states()));
  const people = computed(() => peopleOf(states(), props.entities));
  const origin = computed(() => {
    const home = zones().find((z) => z.home);
    const c = config();
    return home ? { lat: home.lat, lon: home.lon } : { lat: c?.latitude ?? 0, lon: c?.longitude ?? 0 };
  });
  const circles = computed<MapCircle[]>(() =>
    props.zones === false
      ? []
      : zones().map((z) => ({ id: z.entityId, lat: z.lat, lon: z.lon, radius: z.radius, label: z.name, tone: z.home ? "home" : z.passive ? "passive" : "zone" })),
  );
  const markers = computed<MapMarker[]>(() =>
    people()
      .filter((p) => p.lat !== null && p.lon !== null)
      .map((p) => ({
        id: p.entityId,
        lat: p.lat!,
        lon: p.lon!,
        label: p.name,
        detail: t("map.marker_detail", { where: whereText(p), when: relativeTime(p.lastUpdated) }),
        accuracy: p.accuracy ?? undefined,
        initials: initials(p.name),
        tone: p.kind,
      })),
  );
  return (
    <MapView
      origin={origin()}
      circles={circles()}
      markers={markers()}
      tiles={config()?.map_tiles}
      imperial={config()?.unit_system === "imperial"}
      label={props.label ?? t("map.aria")}
      class={props.class}
      onSelectCircle={(id) => openEntity(id)}
      onSelectMarker={(id) => openEntity(id)}
    />
  );
}
