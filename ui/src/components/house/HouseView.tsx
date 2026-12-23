// i18n: strict
// House view: the floor plan as a live 2.5D model (or a top-down plan) with felt temperatures, heating, open windows,
// devices and the boiler. Tap a room for its heating card + house facts; drag a dot to move a device; place new ones.
// No plan yet: the heating room cards plus a prompt to upload / describe the house (HouseImport.tsx).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, lazyComponent, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { Segment } from "@rivetjs/ui/segment";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { Box, Building2, Droplet, Flame, Info, Layers, Map as MapIcon, MapPinPlus, X } from "lucide";
import { fmtPower, fmtTemp, watchHeating } from "../../api/heating.ts";
import { house, houseError, loadHouse, type Compass, type DRoom, type HouseResponse } from "../../api/house.ts";
import { callService, entityName, isAdmin } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { HeatingRoomCard } from "../heating/RoomCard.tsx";
import { HeatingTiles } from "../heating/Tiles.tsx";
import { EntityField } from "../EntityField.tsx";
import { HouseScene, heatSourceKw, type CompassPlace } from "./HouseScene.tsx";
import { HousePrompt } from "./HouseImport.tsx";
import { HouseEditMenu } from "./HouseEdit.tsx";
import { HeatingMatch } from "./HeatingMatch.tsx";
import { tempColor, type ViewMode } from "./geom.ts";
import { resolvedTheme } from "../../lib/theme.ts";
import { roomLiveMap, zoneForArea, type RoomLive } from "./live.ts";
import { chunkLoaded } from "../../lib/chunks.ts";
import { lazyOptions, LoadError } from "../common.tsx";
import { webglTier } from "./tier.ts";
import { Tip } from "../Tip.tsx";
import { onHubEvent } from "../live.tsx";
import { t } from "../../lib/i18n.ts";

// three.js lives in its own chunk, fetched only when the 3D view is shown
const House3D = lazyComponent(
  () => import("./House3D.tsx"),
  (m) => chunkLoaded(m).House3D,
  lazyOptions(() => <Skeleton class="h-[min(68vh,640px)] min-h-[340px] w-full rounded-2xl" />, "the 3D view"),
);

/** `tiles={false}` when the page already shows the heating room tiles (no-plan fallback shows only the prompt). */
export function HouseView(props: { tiles?: boolean; onDevice?: (entityId: string) => void; compass?: CompassPlace }) {
  clientEffect(() => {
    void loadHouse();
  });
  clientEffect(() => watchHeating());
  // live reload after edits (re-subscribes whenever the socket reconnects)
  onHubEvent("house_updated", () => void loadHouse());

  const view = computed(() => {
    const h = house();
    if (!h) return houseError() ? "error" : "loading";
    return h.plan && h.derived ? "plan" : "none";
  });
  return (
    <section class="flex flex-col gap-4" aria-label={t("home.house.label")}>
      {() => {
        // re-mount only when the kind of view changes, so floor / view / dialogs survive reloads after edits
        const s = view();
        return untrack(() =>
          s === "loading" ? (
            <Skeleton class="h-72 w-full rounded-3xl" />
          ) : s === "plan" ? (
            <HouseModel onDevice={props.onDevice} compass={props.compass} />
          ) : s === "none" ? (
            <NoPlan tiles={props.tiles !== false} />
          ) : (
            <LoadError message={houseError() || t("home.house.load_failed")} onRetry={() => void loadHouse()} />
          ),
        );
      }}
    </section>
  );
}

function NoPlan(props: { tiles: boolean }) {
  return (
    <>
      <HousePrompt />
      {props.tiles && <HeatingTiles />}
    </>
  );
}

function HouseModel(props: { onDevice?: (entityId: string) => void; compass?: CompassPlace }) {
  const data = computed(() => house() as HouseResponse);
  const floors = computed(() => [...(data().plan?.floors ?? [])].sort((a, b) => a.level - b.level));
  const floorKey = signal<string | number | null>(untrack(floors)[0]?.id ?? null);
  const modeKey = signal<string | number | null>("iso");
  const mode = computed((): ViewMode => (modeKey() === "plan" ? "plan" : "iso"));
  const tier = signal<"3d" | "svg" | null>(null);
  clientEffect(() => {
    tier.set(webglTier());
  });
  const use3d = computed(() => mode() === "iso" && tier() === "3d");
  // "all" = whole house (3D only; the SVG view shows the top floor with the ones below as ghosts)
  const floorId = computed(() => {
    const k = floorKey();
    if (k === "all") return floors().at(-1)?.id ?? "";
    return floors().some((f) => f.id === k) ? String(k) : (floors()[0]?.id ?? "");
  });
  const floor3d = computed(() => (floorKey() === "all" ? null : floorId()));
  const live = roomLiveMap(data);
  const kw = computed(() => heatSourceKw(data(), live()));
  const roomId = signal<string | null>(null);
  const sheetOpen = signal(false);
  const placeOpen = signal(false);
  const pick = signal<string | undefined>(undefined);
  const placing = signal<string | null>(null);

  const cardOpen = signal(false);
  const openRoom = (id: string) => {
    roomId.set(id);
    if (use3d()) cardOpen.set(true);
    else sheetOpen.set(true);
  };
  const place = async (fid: string, x: number, y: number) => {
    const id = placing();
    if (!id) return;
    placing.set(null);
    if (await callService("house", "place_device", { entity_id: id, floor_id: fid, x, y })) await loadHouse();
  };
  const move = async (id: string, fid: string, x: number, y: number) => {
    await callService("house", "move_device", { entity_id: id, floor_id: fid, x, y });
    await loadHouse();
  };

  return (
    <>
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div class="flex min-w-0 items-center gap-2">
          <h2 class="text-lg font-semibold tracking-tight text-foreground">{t("home.house.title")}</h2>
          <span class="hidden text-sm text-muted sm:inline">
            {t("home.house.stats", { area: Math.round(data().derived?.totals.area_m2 ?? 0), n: floors().length })}
          </span>
          <Show when={kw() !== null && kw()! > 0}>
            <span
              class="inline-flex min-w-0 items-center gap-1 rounded-full bg-orange-500/12 px-2 py-0.5 text-xs font-medium text-orange-600 dark:text-orange-400"
              title={`${data().plan?.heat_source?.name ?? t("home.heating.title")} · ${fmtPower(kw()! * 1000)}`}
            >
              <Icon icon={Flame} size={12} class="shrink-0 animate-pulse motion-reduce:animate-none" />
              <span class="min-w-0 max-w-[40vw] truncate sm:max-w-none">{data().plan?.heat_source?.name ?? t("home.heating.title")}</span>
              <span class="shrink-0 whitespace-nowrap">{`· ${fmtPower(kw()! * 1000)}`}</span>
            </span>
          </Show>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <Show when={floors().length > 1}>
            <Segment aria-label={t("home.house.floor")} size="sm" selectedKey={floorKey}>
              {untrack(floors).map((f) => (
                <Segment.Item id={f.id}>
                  <Icon icon={Layers} size={14} class="hidden sm:inline" />
                  {f.name}
                </Segment.Item>
              ))}
              <Segment.Item id="all" aria-label={t("home.house.whole")}>
                <Icon icon={Building2} size={14} />
                <span class="hidden sm:inline">{t("home.house.all")}</span>
              </Segment.Item>
            </Segment>
          </Show>
          <Segment aria-label={t("home.house.view")} size="sm" selectedKey={modeKey}>
            <Segment.Item id="iso" aria-label={t("home.house.view_3d")}>
              <Icon icon={Box} size={14} />
              <span class="hidden sm:inline">{t("home.house.short_3d")}</span>
            </Segment.Item>
            <Segment.Item id="plan" aria-label={t("home.house.floor_plan")}>
              <Icon icon={MapIcon} size={14} />
              <span class="hidden sm:inline">{t("home.house.plan")}</span>
            </Segment.Item>
          </Segment>
        </div>
      </div>

      <HeatingMatch />
      <div class="relative overflow-hidden rounded-3xl border border-separator bg-[radial-gradient(120%_80%_at_50%_0%,var(--color-surface),var(--color-surface-secondary))] p-2 shadow-sm sm:p-4">
        {/* Placing and moving devices edit the plan (house.* services): admins only. */}
        <Show when={isAdmin() && !placing()}>
          <div class="absolute start-3 top-3 z-10 flex gap-2 sm:start-5 sm:top-5">
            <Tip label={t("home.house.place")}>
              <Button size="sm" variant="secondary" isIconOnly aria-label={t("home.house.place")} class="shadow-sm" onPress={() => placeOpen.set(true)}>
                <Icon icon={MapPinPlus} size={16} />
              </Button>
            </Tip>
            <HouseEditMenu />
          </div>
        </Show>
        <Show when={!!placing()}>
          <div class="absolute inset-x-0 top-3 z-10 mx-auto flex w-fit items-center gap-2 rounded-full border border-separator bg-surface/80 py-1 ps-3 pe-1 text-sm shadow-md backdrop-blur-md">
            <Icon icon={MapPinPlus} size={15} class="text-accent" />
            {t("home.house.tap_where", { name: entityName(placing() ?? "") })}
            <Tip label={t("home.house.cancel_placing")}>
              <Button size="sm" variant="tertiary" isIconOnly aria-label={t("home.house.cancel_placing")} onPress={() => placing.set(null)}>
                <Icon icon={X} size={14} />
              </Button>
            </Tip>
          </div>
        </Show>
        {() =>
          use3d()
            ? untrack(() => (
                <House3D
                  data={data()}
                  floorId={floor3d()}
                  live={live()}
                  placing={placing()}
                  onRoom={openRoom}
                  onPlace={isAdmin() ? (fid: string, x: number, y: number) => void place(fid, x, y) : undefined}
                  onMove={isAdmin() ? (id: string, fid: string, x: number, y: number) => move(id, fid, x, y) : undefined}
                  onDevice={props.onDevice}
                  compass={props.compass}
                  pageScroll
                />
              ))
            : untrack(() => (
                <HouseScene
                  data={data()}
                  floorId={floorId()}
                  mode={mode()}
                  live={live()}
                  placing={placing()}
                  onRoom={openRoom}
                  onPlace={isAdmin() ? (fid, x, y) => void place(fid, x, y) : undefined}
                  onMove={isAdmin() ? (id, fid, x, y) => move(id, fid, x, y) : undefined}
                  onDevice={props.onDevice}
                  compass={props.compass}
                  class="mx-auto max-h-[var(--hv-max-h)] max-w-5xl [--hv-max-h:70vh]"
                />
              ))
        }
        <Show when={use3d() && cardOpen() && !!roomId()}>
          <FloatingRoom
            roomId={roomId()!}
            live={live()}
            onClose={() => cardOpen.set(false)}
            onMore={() => {
              cardOpen.set(false);
              sheetOpen.set(true);
            }}
          />
        </Show>
        <Legend />
      </div>

      <Modal.Content isOpen={sheetOpen} size="sm" placement="center">
        <Modal.Body class="flex flex-col items-stretch gap-3 p-2">
          {() => {
            const r = data().derived?.rooms.find((x) => x.id === roomId());
            return r ? untrack(() => <RoomDetail room={r} live={() => live().get(r.id)} onClose={() => sheetOpen.set(false)} />) : null;
          }}
        </Modal.Body>
      </Modal.Content>

      <Show when={isAdmin()}>
        <Modal.Content isOpen={placeOpen} size="sm">
          <Modal.Header>{t("home.house.place")}</Modal.Header>
          <Modal.Body>
            <p class="mb-3 text-sm text-muted">{t("home.house.place_hint")}</p>
            <EntityField id="house-place-entity" value={() => pick()} onChange={(v) => pick.set(typeof v === "string" ? v : undefined)} />
          </Modal.Body>
          <Modal.Footer>
            <Button slot="close" variant="tertiary">
              {t("common.action.cancel")}
            </Button>
            <Button
              isDisabled={!pick()}
              onPress={() => {
                placing.set(pick() ?? null);
                placeOpen.set(false);
              }}
            >
              {t("home.house.choose_spot")}
            </Button>
          </Modal.Footer>
        </Modal.Content>
      </Show>
    </>
  );
}

/** Glass room card floating over the 3D canvas (above the room labels). */
function FloatingRoom(props: { roomId: string; live: Map<string, RoomLive>; onClose: () => void; onMore: () => void }) {
  const room = computed(() => house()?.derived?.rooms.find((r) => r.id === props.roomId) ?? null);
  const zone = computed(() => zoneForArea(room()?.area_id ?? null));
  return (
    <div class="absolute inset-x-2 bottom-2 z-30 flex flex-col gap-2 sm:inset-x-auto sm:bottom-auto sm:end-4 sm:top-4 sm:w-80">
      {() => {
        const z = zone();
        const r = room();
        return untrack(() =>
          z ? (
            <HeatingRoomCard zoneId={z.id} onClose={props.onClose} class="max-w-none shadow-xl" />
          ) : r ? (
            <div class="flex items-start justify-between rounded-3xl border border-separator bg-surface/75 p-4 shadow-xl backdrop-blur-xl">
              <div>
                <p class="mb-1 font-semibold tracking-tight text-foreground">{r.name}</p>
                <p class="text-4xl font-light leading-none tracking-tighter tabular-nums text-foreground">
                  {props.live.get(r.id)?.felt == null ? <span class="text-xl text-muted">{t("home.house.no_sensor")}</span> : fmtTemp(props.live.get(r.id)!.felt)}
                </p>
              </div>
              <Tip label={t("common.action.close")}>
                <Button size="sm" variant="tertiary" isIconOnly aria-label={t("common.action.close")} onPress={props.onClose}>
                  <Icon icon={X} size={14} />
                </Button>
              </Tip>
            </div>
          ) : null,
        );
      }}
      <Button size="sm" variant="secondary" class="self-end rounded-full shadow-md" onPress={props.onMore}>
        <Icon icon={Info} size={14} />
        {t("home.house.room_details")}
      </Button>
    </div>
  );
}

function Legend() {
  const stops = [16, 17.5, 19, 20.4, 21.4, 23, 24.5, 26];
  const gradient = computed(() => `linear-gradient(90deg, ${stops.map((t) => tempColor(t, resolvedTheme())).join(", ")})`);
  return (
    <div class="pointer-events-none absolute bottom-3 start-3 flex items-center gap-2 rounded-full border border-separator/60 bg-surface/60 px-2.5 py-1 text-[10px] text-muted shadow-sm backdrop-blur-md">
      <span class="tabular-nums">16°</span>
      <span class="h-1.5 w-20 rounded-full ring-1 ring-separator/50 rtl:-scale-x-100 sm:w-28" style={{ background: gradient() }} />
      <span class="tabular-nums">26°</span>
    </div>
  );
}

const COMPASS: Compass[] = ["N", "E", "S", "W"];

function RoomDetail(props: { room: DRoom; live: () => RoomLive | undefined; onClose: () => void }) {
  const r = props.room;
  const zone = computed(() => zoneForArea(r.area_id));
  const devices = computed(() => (house()?.derived?.placements ?? []).filter((p) => p.room_id === r.id));
  const walls = COMPASS.filter((c) => (r.exterior_wall_m[c] ?? 0) > 0);
  const wins = COMPASS.filter((c) => (r.window_m2[c] ?? 0) > 0);
  return (
    <div class="flex flex-col gap-4">
      {() => {
        const z = zone();
        return z ? (
          untrack(() => <HeatingRoomCard zoneId={z.id} class="max-w-none shadow-none" />)
        ) : (
          <div class="flex items-end justify-between rounded-3xl border border-separator bg-surface p-4">
            <div>
              <p class="mb-2 text-base font-semibold tracking-tight text-foreground">{r.name}</p>
              <p class="text-xs font-medium text-muted">{t("home.house.temperature")}</p>
              <p class="text-5xl font-light leading-none tracking-tighter tabular-nums text-foreground">
                {props.live()?.felt == null ? <span class="text-2xl text-muted">{t("home.house.no_sensor")}</span> : fmtTemp(props.live()!.felt)}
              </p>
            </div>
            {props.live()?.humidity != null && (
              <span class="flex items-center gap-1 text-sm text-muted">
                <Icon icon={Droplet} size={14} />
                {Math.round(props.live()!.humidity!)}%
              </span>
            )}
          </div>
        );
      }}
      <dl class="grid grid-cols-2 gap-2 text-sm">
        <Fact label={t("home.fact.area")} value={`${r.area_m2.toFixed(1)} m²`} />
        <Fact label={t("home.fact.volume")} value={t("home.fact.volume_value", { volume: r.volume_m3.toFixed(0), ceiling: r.ceiling_m.toFixed(1) })} />
        <Fact
          label={t("home.fact.walls")}
          value={walls.length ? walls.map((c) => `${t(`home.compass.${c}`)} ${r.exterior_wall_m[c].toFixed(1)} m`).join(" · ") : t("home.fact.interior")}
        />
        <Fact label={t("home.fact.windows")} value={wins.length ? wins.map((c) => `${t(`home.compass.${c}`)} ${r.window_m2[c].toFixed(1)} m²`).join(" · ") : t("home.fact.none")} />
        <Fact label={t("home.fact.heat_loss")} value={`${r.priors.ua_w_k.toFixed(0)} W/K`} />
        <Fact label={t("home.fact.heat_capacity")} value={`${Math.round(r.priors.heat_capacity_kj_k)} kJ/K`} />
        <Fact label={t("home.fact.emitters")} value={r.priors.emitter_w ? fmtPower(r.priors.emitter_w) : t("home.fact.none")} />
        <Fact label={t("home.fact.sun")} value={`${r.priors.solar_aperture_m2.toFixed(1)} m²`} />
      </dl>
      <Show when={devices().length > 0}>
        <div>
          <h4 class="mb-2 text-xs font-semibold uppercase tracking-wide text-muted">{t("home.house.devices_here")}</h4>
          <ul class="flex flex-col divide-y divide-separator/70 rounded-2xl border border-separator">
            <For each={devices()} by={(p) => p.entity_id}>
              {(p) => (
                <li class="flex items-center justify-between gap-2 px-3 py-2 text-sm">
                  <span class="truncate">{entityName(p().entity_id)}</span>
                  <span class="shrink-0 text-xs tabular-nums text-muted">
                    {entity(p().entity_id)()?.state ?? "–"} {String(entity(p().entity_id)()?.attributes.unit_of_measurement ?? "")}
                  </span>
                </li>
              )}
            </For>
          </ul>
        </div>
      </Show>
    </div>
  );
}

function Fact(props: { label: string; value: string }) {
  return (
    <div class="rounded-2xl border border-separator/70 bg-surface-secondary/40 px-3 py-2">
      <dt class="text-[11px] font-medium text-muted">{props.label}</dt>
      <dd class="font-medium tabular-nums text-foreground">{props.value}</dd>
    </div>
  );
}
