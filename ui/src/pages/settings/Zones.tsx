// i18n: strict
// Settings › Zones (admin; docs/map.md): add a zone by clicking the map, drag a zone to move it, drag its edge handle
// (or arrow keys) to change the radius, edit name / icon / passive; the home radius; the optional street map.
// "Find place" (new zone + edit): paste coordinates / a map link, or search an address (opt-in, `geocoding`).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Switch } from "@rivetjs/ui/switch";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { House, MapPin, MousePointerClick, Pencil, Plus, Search, Trash2, X } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { attempt, config } from "../../api/store.ts";
import type { Geocoding, MapTiles, ZoneCfg } from "../../api/types.ts";
import { allStates } from "../../api/ws.ts";
import { FIELD, FormDialog, Loaded, useLoad } from "../../components/common.tsx";
import { confirm } from "../../components/confirm.tsx";
import { PlaceFinder, type FoundPlace } from "../../components/map/PlaceFinder.tsx";
import { distanceLabel, MapView, type CircleChange, type MapCircle, type MapMarker } from "../../components/map/MapView.tsx";
import { Tip } from "../../components/Tip.tsx";
import { t } from "../../lib/i18n.ts";
import { clampRadius, roundCoord, type LatLon } from "../../lib/mapGeo.ts";
import { formatLatLon } from "../../lib/placeInput.ts";
import { initials, peopleOf } from "../../lib/mapItems.ts";

const HOME = "__home";
const OSM = "https://tile.openstreetmap.org/{z}/{x}/{y}.png";
const OSM_CREDIT = "© OpenStreetMap contributors";
const NOMINATIM = "https://nominatim.openstreetmap.org";

/** Zone fields the hub takes (no id / entity id). */
function body(z: ZoneCfg): Omit<ZoneCfg, "id"> {
  return { name: z.name, latitude: z.latitude, longitude: z.longitude, radius: z.radius, icon: z.icon ?? null, passive: z.passive };
}

/** `compact`: just the zones (map + list), without the street-map and address-search settings (setup sheet). */
export function ZonesSection(props: { compact?: boolean } = {}) {
  const zones = signal<ZoneCfg[]>([]);
  const homeRadius = signal(100);
  const placing = signal(false);
  const selected = signal<string | null>(null);

  // Edit dialog: `editing` null + `draftAt` set = a new zone.
  const open = signal(false);
  const editing = signal<ZoneCfg | null>(null);
  const editingHome = signal(false);
  const draftAt = signal<LatLon | null>(null);
  const name = signal("");
  const icon = signal("");
  const radius = signal("100");
  const passive = signal(false);
  const saving = signal(false);
  /** Editing an existing zone: a new location picked with Find place (saved with the dialog). */
  const moveTo = signal<LatLon | null>(null);
  /** Map view target after Find place. */
  const focus = signal<{ lat: number; lon: number; zoom: number; seq: number } | null>(null);

  // Street map.
  const tilesOn = signal(false);
  const tileUrl = signal(OSM);
  const tileCredit = signal(OSM_CREDIT);
  const savingTiles = signal(false);

  // Address search.
  const geoOn = signal(false);
  const geoUrl = signal(NOMINATIM);
  const geoLocal = signal(false);
  const savingGeo = signal(false);

  // Loading and load errors show in place of the map (not an empty zone list).
  const loader = useLoad(() => api.zones(), { onLoad: (v) => zones.set(v) });
  const load = () => loader.reload();
  clientEffect(() => {
    const c = config();
    if (!c) return;
    homeRadius.set(c.home_radius ?? 100);
    const mt = c.map_tiles;
    untrack(() => {
      tilesOn.set(!!mt?.enabled);
      tileUrl.set(mt?.url || OSM);
      tileCredit.set(mt?.attribution || OSM_CREDIT);
      geoOn.set(!!c.geocoding?.enabled);
      geoUrl.set(c.geocoding?.url || NOMINATIM);
      geoLocal.set(!!c.geocoding?.allow_local);
    });
  });

  const origin = computed<LatLon>(() => ({ lat: config()?.latitude ?? 0, lon: config()?.longitude ?? 0 }));
  const circles = computed<MapCircle[]>(() => [
    { id: HOME, lat: origin().lat, lon: origin().lon, radius: homeRadius(), label: config()?.location_name || t("map.home"), tone: "home", movable: false, resizable: true },
    ...zones().map((z) => ({ id: z.id, lat: z.latitude, lon: z.longitude, radius: z.radius, label: z.name, tone: z.passive ? ("passive" as const) : ("zone" as const), movable: true, resizable: true })),
  ]);
  const markers = computed<MapMarker[]>(() =>
    peopleOf(allStates().filter((s) => s.entity_id.startsWith("person.") || s.entity_id.startsWith("device_tracker.")))
      .filter((p) => p.lat !== null)
      .map((p) => ({ id: p.entityId, lat: p.lat!, lon: p.lon!, label: p.name, initials: initials(p.name), tone: p.kind, accuracy: p.accuracy ?? undefined })),
  );

  const saveHomeRadius = async (r: number) => {
    const before = untrack(homeRadius);
    homeRadius.set(r);
    try {
      config.set(await api.patchConfig({ home_radius: r }));
    } catch (e) {
      homeRadius.set(before);
      toast.danger(t("map.zones.save_failed", { error: errorMessage(e) }));
    }
  };

  /** Drag / keyboard move or resize: shown at once, saved, put back if the hub refuses. */
  const change = async (id: string, next: CircleChange) => {
    if (id === HOME) return saveHomeRadius(clampRadius(next.radius));
    const before = untrack(zones);
    const cur = before.find((z) => z.id === id);
    if (!cur) return;
    const p = roundCoord({ lat: next.lat, lon: next.lon });
    const updated: ZoneCfg = { ...cur, latitude: p.lat, longitude: p.lon, radius: clampRadius(next.radius) };
    zones.set(before.map((z) => (z.id === id ? updated : z)));
    try {
      await api.updateZone(id, body(updated));
    } catch (e) {
      zones.set(before);
      toast.danger(t("map.zones.save_failed", { error: errorMessage(e) }));
    }
  };

  const edit = (id: string) => {
    selected.set(id);
    draftAt.set(null);
    moveTo.set(null);
    if (id === HOME) {
      editing.set(null);
      editingHome.set(true);
      name.set(untrack(config)?.location_name || t("map.home"));
      radius.set(String(untrack(homeRadius)));
    } else {
      const z = untrack(zones).find((x) => x.id === id);
      if (!z) return;
      editingHome.set(false);
      editing.set(z);
      name.set(z.name);
      icon.set(z.icon ?? "");
      radius.set(String(z.radius));
      passive.set(z.passive);
    }
    open.set(true);
  };

  const place = (p: LatLon) => {
    placing.set(false);
    editing.set(null);
    editingHome.set(false);
    draftAt.set(roundCoord(p));
    moveTo.set(null);
    name.set("");
    icon.set("");
    radius.set("100");
    passive.set(false);
    open.set(true);
  };

  /** Find place picked a point: it becomes the zone's center (saved with the dialog) and the map moves there. */
  const found = (p: FoundPlace) => {
    const at = roundCoord({ lat: p.lat, lon: p.lon });
    if (untrack(editing)) moveTo.set(at);
    else draftAt.set(at);
    if (p.name && !untrack(name).trim()) name.set(p.name);
    focus.set({ lat: at.lat, lon: at.lon, zoom: p.zoom, seq: (untrack(focus)?.seq ?? 0) + 1 });
  };
  /** The dialog's zone center (shown under Find place). */
  const centerOf = (): LatLon | null => {
    const z = editing();
    if (z) return moveTo() ?? { lat: z.latitude, lon: z.longitude };
    return draftAt();
  };

  const save = async () => {
    const r = Number(radius());
    if (!Number.isFinite(r) || r < 1 || r > 100_000) return void toast.danger(t("map.zones.radius_invalid"));
    if (editingHome()) {
      saving.set(true);
      await saveHomeRadius(Math.round(r));
      saving.set(false);
      open.set(false);
      return;
    }
    if (!name().trim()) return void toast.danger(t("map.zones.name_required"));
    const z = editing();
    const at = draftAt();
    const next = {
      name: name().trim(),
      icon: icon().trim() || null,
      radius: Math.round(r),
      passive: passive(),
      latitude: z ? (moveTo()?.lat ?? z.latitude) : (at?.lat ?? 0),
      longitude: z ? (moveTo()?.lon ?? z.longitude) : (at?.lon ?? 0),
    };
    saving.set(true);
    const ok = await attempt(
      () => (z ? api.updateZone(z.id, next) : api.createZone(next)),
      t("map.zones.save_failed_short"),
      z ? t("map.zones.updated") : t("map.zones.created"),
    );
    saving.set(false);
    if (!ok) return;
    open.set(false);
    draftAt.set(null);
    moveTo.set(null);
    await load();
  };

  const remove = async (z: ZoneCfg) => {
    const yes = await confirm({ title: t("map.zones.delete_q", { name: z.name }), body: t("map.zones.delete_body"), danger: true });
    if (!yes) return;
    const ok = await attempt(() => api.deleteZone(z.id), t("map.zones.delete_failed"), t("map.zones.deleted"));
    if (ok) {
      if (untrack(selected) === z.id) selected.set(null);
      await load();
    }
  };

  const saveTiles = async () => {
    const tiles: MapTiles = { enabled: tilesOn(), url: tileUrl().trim(), attribution: tileCredit().trim() };
    if (tiles.enabled && (!tiles.url.startsWith("https://") || !["{z}", "{x}", "{y}"].every((p) => tiles.url.includes(p))))
      return void toast.danger(t("map.tiles.url_invalid"));
    savingTiles.set(true);
    try {
      config.set(await api.patchConfig({ map_tiles: tiles }));
      toast.success(t("map.tiles.saved"));
    } catch (e) {
      toast.danger(t("map.zones.save_failed", { error: errorMessage(e) }));
    }
    savingTiles.set(false);
  };

  const saveGeo = async () => {
    const geocoding: Geocoding = { enabled: geoOn(), url: geoUrl().trim() || NOMINATIM, allow_local: geoLocal() };
    if (!/^https?:\/\/[^\s/?#]+/i.test(geocoding.url)) return void toast.danger(t("map.geocode.url_invalid"));
    savingGeo.set(true);
    try {
      config.set(await api.patchConfig({ geocoding }));
      toast.success(t("map.geocode.saved"));
    } catch (e) {
      toast.danger(t("map.zones.save_failed", { error: errorMessage(e) }));
    }
    savingGeo.set(false);
  };

  return (
    <div class="flex flex-col gap-6">
      <Loaded of={loader} keepData>
        {() => (
          <section class="flex flex-col gap-3">
            <div class="flex flex-wrap items-center justify-between gap-2">
              <p class="text-sm text-muted">{t("map.zones.intro")}</p>
              <Button variant={placing() ? "secondary" : "primary"} size="sm" onPress={() => placing.set(!untrack(placing))}>
                <Icon icon={placing() ? X : Plus} size={14} />
                {placing() ? t("map.zones.cancel_place") : t("map.zones.add")}
              </Button>
            </div>
            {placing() && (
              <Alert status="default" role="status" class="items-center">
                <Alert.Indicator>
                  <Icon icon={MousePointerClick} size={16} />
                </Alert.Indicator>
                <Alert.Content class="flex-1">
                  <Alert.Description>{t("map.zones.place_hint")}</Alert.Description>
                </Alert.Content>
                <Button size="sm" variant="ghost" onPress={() => place(untrack(origin))}>
                  <Icon icon={Search} size={14} />
                  {t("map.find.instead")}
                </Button>
              </Alert>
            )}
            <MapView
              origin={origin()}
              circles={circles()}
              markers={markers()}
              tiles={config()?.map_tiles}
              imperial={config()?.unit_system === "imperial"}
              label={t("map.zones.map_aria")}
              class="h-[420px]"
              edit
              placing={placing()}
              selected={selected()}
              focus={focus()}
              onPlace={place}
              onChangeCircle={(id, next) => void change(id, next)}
              onSelectCircle={edit}
            />
            <p class="text-xs text-muted">{t("map.zones.drag_hint")}</p>
            <ul class="grid gap-2 xl:grid-cols-2">
              <li class="flex items-center gap-3 rounded-2xl border border-separator bg-surface p-3 shadow-xs">
                <span class="grid size-9 shrink-0 place-items-center rounded-xl bg-accent-soft text-accent">
                  <Icon icon={House} size={18} />
                </span>
                <span class="min-w-0 flex-1">
                  <span class="block truncate font-medium">{config()?.location_name || t("map.home")}</span>
                  <span class="block truncate text-xs text-muted">{t("map.zones.radius_is", { radius: distanceLabel(homeRadius(), "m") })}</span>
                </span>
                <Tip label={t("map.zones.edit")}>
                  <Button isIconOnly size="sm" variant="ghost" aria-label={t("map.zones.edit_named", { name: config()?.location_name || t("map.home") })} onPress={() => edit(HOME)}>
                    <Icon icon={Pencil} size={14} />
                  </Button>
                </Tip>
              </li>
              <For each={zones()} by={(z) => z.id}>
                {(z) => (
                  <li class={["flex items-center gap-3 rounded-2xl border bg-surface p-3 shadow-xs", selected() === z().id ? "border-focus" : "border-separator"]}>
                    <span class="grid size-9 shrink-0 place-items-center rounded-xl bg-warning/15 text-warning">
                      <Icon icon={MapPin} size={18} />
                    </span>
                    <span class="min-w-0 flex-1">
                      <span class="flex min-w-0 items-center gap-2">
                        <span class="min-w-0 truncate font-medium">{z().name}</span>
                        {z().passive && (
                          <Chip size="sm" variant="soft" class="shrink-0">
                            {t("map.zones.passive")}
                          </Chip>
                        )}
                      </span>
                      <span class="block truncate text-xs text-muted">{t("map.zones.radius_is", { radius: distanceLabel(z().radius, "m") })}</span>
                    </span>
                    <Tip label={t("map.zones.edit")}>
                      <Button isIconOnly size="sm" variant="ghost" aria-label={t("map.zones.edit_named", { name: z().name })} onPress={() => edit(z().id)}>
                        <Icon icon={Pencil} size={14} />
                      </Button>
                    </Tip>
                    <Tip label={t("map.zones.delete")}>
                      <Button isIconOnly size="sm" variant="ghost" aria-label={t("map.zones.delete_named", { name: z().name })} onPress={() => void remove(z())}>
                        <Icon icon={Trash2} size={14} />
                      </Button>
                    </Tip>
                  </li>
                )}
              </For>
            </ul>
          </section>
        )}
      </Loaded>

      {!props.compact && (
        <>
          <section id="settings-street-map" class="flex flex-col gap-3 rounded-2xl border border-separator bg-surface p-4 shadow-xs">
            <h3 class="font-semibold">{t("map.tiles.title")}</h3>
            <Switch isSelected={tilesOn} label={t("map.tiles.show")} />
            <Alert status={tilesOn() ? "warning" : "default"}>
              <Alert.Content>
                <Alert.Description>{t("map.tiles.privacy")}</Alert.Description>
              </Alert.Content>
            </Alert>
            {tilesOn() && (
              <>
                <TextField variant={FIELD} label={t("map.tiles.url")} value={tileUrl} description={t("map.tiles.url_hint")} />
                <TextField variant={FIELD} label={t("map.tiles.attribution")} value={tileCredit} description={t("map.tiles.attribution_hint")} />
          </>
        )}
        <div>
          <Button variant="primary" size="sm" isPending={savingTiles()} onPress={() => void saveTiles()}>
            {t("map.tiles.save")}
          </Button>
        </div>
      </section>

      <section id="settings-address-search" class="flex flex-col gap-3 rounded-2xl border border-separator bg-surface p-4 shadow-xs">
        <h3 class="font-semibold">{t("map.geocode.title")}</h3>
        <Switch isSelected={geoOn} label={t("map.geocode.enable")} />
        <Alert status={geoOn() ? "warning" : "default"}>
          <Alert.Content>
            <Alert.Description>{t("map.geocode.privacy")}</Alert.Description>
          </Alert.Content>
        </Alert>
        {geoOn() && <TextField variant={FIELD} label={t("map.geocode.url")} value={geoUrl} description={t("map.geocode.url_hint")} />}
        {geoOn() && (
          <div class="flex flex-col gap-1">
            <Switch isSelected={geoLocal} label={t("map.geocode.allow_local")} />
            <p class="text-xs text-muted">{t("map.geocode.allow_local_hint")}</p>
          </div>
        )}
        <div>
          <Button variant="primary" size="sm" isPending={savingGeo()} onPress={() => void saveGeo()}>
            {t("map.geocode.save")}
          </Button>
        </div>
      </section>
        </>
      )}

      <FormDialog
        open={open}
        title={editingHome() ? t("map.zones.edit_home") : editing() ? t("map.zones.edit") : t("map.zones.new")}
        size="sm"
        pending={saving()}
        onSave={() => void save()}
      >
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {!editingHome() && (
            <>
              <PlaceFinder searchOn={!!config()?.geocoding?.enabled} onFound={found} onOpenSettings={() => open.set(false)} />
              {centerOf() && (
                <p class="-mt-2 text-xs text-muted">
                  {t("map.zones.center_at", { at: formatLatLon(centerOf()!.lat, centerOf()!.lon) })}
                </p>
              )}
            </>
          )}
          {!editingHome() && <TextField variant={FIELD} label={t("map.zones.name")} value={name} isRequired placeholder={t("map.zones.name_placeholder")} />}
          {editingHome() && <p class="text-sm text-muted">{t("map.zones.home_location_hint")}</p>}
          <TextField variant={FIELD} label={t("map.zones.radius")} value={radius} type="number" inputMode="numeric" description={t("map.zones.radius_hint")} />
          {!editingHome() && (
            <>
              <TextField
                variant={FIELD}
                label={t("map.zones.icon")}
                value={icon}
                // i18n-ignore
                placeholder="briefcase"
                description={t("map.zones.icon_hint")}
              />
              <Switch isSelected={passive} label={t("map.zones.passive")} />
              <p class="-mt-2 text-xs text-muted">{t("map.zones.passive_hint")}</p>
            </>
          )}
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>
    </div>
  );
}
