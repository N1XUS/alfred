// Home: the house fills the screen (House3D, or the SVG HouseScene on low-end devices / reduced motion, each its own
// chunk), one calm summary line on top (tap = details), the floor / view switch, a Claude-style composer at the bottom
// centre with answers in a sheet over the house. Tapping a room / device / the summary opens a small glass card (a
// bottom sheet on phones). No plan yet = the first-run welcome. Live data = websocket entity deltas.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, lazyComponent, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Segment } from "@rivetjs/ui/segment";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { BellRing, Box, ChevronDown, ChevronRight, DoorOpen, FileUp, Flame, House, Lightbulb, Map as MapIcon, ShieldCheck, Sparkles, User, Workflow } from "lucide";
import { fmtPower, heating, watchHeating } from "../api/heating.ts";
import { house, houseError, loadHouse, type HouseResponse } from "../api/house.ts";
import { callService, chatAllowed, entityName, isAdmin } from "../api/store.ts";
import { ideas, refreshIdeas } from "../lib/ideas.ts";
import { refreshRepairs, repairs } from "../lib/repairs.ts";
import { IdeasCard } from "../components/home/IdeasCard.tsx";
import { BriefCard } from "../components/home/BriefCard.tsx";
import { brief, refreshBrief } from "../lib/brief.ts";
import { InterviewCard } from "../components/home/Interview.tsx";
import { interview, interviewClosed, interviewFloor, loadInterview, restartInterview } from "../api/interview.ts";
import { DeviceCard, DeviceRow, GlassCard, RoomCard } from "../components/home/Cards.tsx";
import { Composer } from "../components/home/Composer.tsx";
import { alertCount, alerts, lightsOn, openings, summaryParts } from "../components/home/metrics.ts";
import { openInbox, unreadMessages } from "../lib/inbox.ts";
import { roomLiveMap, type RoomLive } from "../components/house/live.ts";
import type { ViewMode } from "../components/house/geom.ts";
import { webglTier } from "../components/house/tier.ts";
import { lazyOptions } from "../components/common.tsx";
import { chunkLoaded } from "../lib/chunks.ts";
import { activeId, ask, loadConversations, openConversation, sheetOpen } from "../lib/chat.ts";
import { navigate, route } from "../router.ts";
import { Tip } from "../components/Tip.tsx";
import { money } from "../lib/format.ts";
import { onHubEvent, poll } from "../components/live.tsx";

// The renderer (and anything heavy it pulls in) is its own chunk: the summary + composer paint first.
const HouseScene = lazyComponent(
  () => import("../components/house/HouseScene.tsx"),
  (m) => chunkLoaded(m).HouseScene,
  lazyOptions(() => <Skeleton class="h-full w-full rounded-[2rem] opacity-60" />, "the house"),
);
// three.js renderer (3D mode): its own chunk, fetched only on the home route.
const House3D = lazyComponent(
  () => import("../components/house/House3D.tsx"),
  (m) => chunkLoaded(m).House3D,
  lazyOptions(() => <Skeleton class="h-full w-full rounded-[2rem] opacity-60" />, "the 3D house"),
);
const FirstRun = lazyComponent(
  () => import("../components/house/HouseImport.tsx"),
  (m) => chunkLoaded(m).FirstRun,
  lazyOptions(() => null, "the welcome"),
);
const AnswerSheet = lazyComponent(
  () => import("../components/home/AnswerSheet.tsx"),
  (m) => chunkLoaded(m).AnswerSheet,
  lazyOptions(() => null, "the answer"),
);

type MetricId = "summary" | "heating" | "lights" | "openings" | "alerts" | "ideas" | "brief";
type CardState = { kind: "room"; id: string } | { kind: "device"; id: string } | { kind: "metric"; id: MetricId } | null;
type CardSignal = ReturnType<typeof signal<CardState>>;

export function Home() {
  const card = signal<CardState>(null);
  clientEffect(() => {
    void loadHouse();
    void loadConversations();
  });
  clientEffect(() => watchHeating());
  // What Alfred did on its own (everyone sees it; undo is for admins)
  poll(2 * 60_000, () => void refreshBrief(), { immediate: true });
  poll(
    5 * 60_000,
    () => {
      void refreshRepairs();
      void refreshIdeas();
    },
    { immediate: true, when: isAdmin },
  );
  onHubEvent("house_updated", () => void loadHouse());
  // First-run interview (admins): shown in the composer's place while it runs, and its summary once it ends.
  const sawInterview = signal(false);
  clientEffect(() => {
    if (isAdmin()) void loadInterview().catch(() => {});
  });
  clientEffect(() => {
    if (interview()?.active) sawInterview.set(true);
  });
  const interviewing = computed(() => {
    const iv = interview();
    if (!iv || !isAdmin()) return false;
    return iv.active || (iv.status === "done" && sawInterview() && !interviewClosed());
  });
  // "I have a floor plan instead": the import screen; once a plan is saved the interview carries on from heating.
  const importing = signal(false);
  clientEffect(() => {
    if (!house()?.plan) return;
    importing.set(false);
    const iv = interview();
    if (iv?.active && iv.step === "floors" && !iv.house_from_interview) void restartInterview().catch(() => {});
  });
  // `#/?chat=<id>` (sidebar recents) opens that conversation in the sheet; `#/?room=<id>` (sidebar rooms) its card.
  clientEffect(() => {
    const q = route().query;
    const id = q.get("chat");
    if (id && id !== untrack(activeId)) void openConversation(id);
    else if (id) sheetOpen.set(true);
    const room = q.get("room");
    if (room) {
      card.set({ kind: "room", id: room });
      navigate("/", { replace: true });
    }
  });

  const hasPlan = computed(() => !!house()?.plan && !!house()?.derived);
  const view = computed(() => {
    const h = house();
    if (!h) return houseError() ? "error" : "loading";
    return h.plan && h.derived ? "plan" : "none";
  });
  const live = roomLiveMap(() => (hasPlan() ? house() : null));
  const occupied = computed(() => {
    let sensed = false;
    let n = 0;
    for (const l of live().values()) {
      if (l.occupied === null) continue;
      sensed = true;
      if (l.occupied) n++;
    }
    return sensed ? n : null;
  });

  return (
    <div
      class="home-stage"
      data-card={card() ? card()!.kind : undefined}
      data-empty={view() === "none" ? "" : undefined}
      document:onKeyDown={(e: Event) => {
        if ((e as KeyboardEvent).key !== "Escape") return;
        if (card()) card.set(null);
        else if (sheetOpen()) sheetOpen.set(false);
      }}
    >
      <div class="home-house">
        {() => {
          const s = view();
          const asking = interviewing() && !importing();
          return untrack(() =>
            s === "plan" ? (
              <HouseStage card={card} live={live} />
            ) : s === "none" && asking ? (
              <InterviewWelcome onImport={() => importing.set(true)} />
            ) : s === "none" ? (
              <div class="home-firstrun">
                <FirstRun />
              </div>
            ) : s === "error" ? (
              <p class="self-center text-center text-sm text-muted">The house plan could not be loaded.</p>
            ) : (
              <Skeleton class="m-auto h-2/3 w-2/3 rounded-[2rem] opacity-60" />
            ),
          );
        }}
      </div>

      <div class="home-top">
        <SummaryLine card={card} occupied={() => occupied()} />
      </div>

      <div class="home-overlay">
        <Show when={!!card() && card()!.kind !== "room"}>
          <div class="home-card-slot">
            {() => {
              const c = card();
              return c ? untrack(() => <CardFor c={c} card={card} live={live} />) : null;
            }}
          </div>
        </Show>
        <Show when={sheetOpen()}>
          <div class="home-sheet-slot">
            <AnswerSheet />
          </div>
        </Show>
        {() =>
          interviewing() && !importing()
            ? untrack(() => (
                <div class="home-composer-slot">
                  <InterviewCard />
                </div>
              ))
            : !chatAllowed()
              ? null
              : untrack(() => (
                  <div class="home-composer-slot">
                    <Composer suggestions={() => suggestions(view() === "none")} hideSuggestions={!!card()} />
                  </div>
                ))
        }
      </div>
    </div>
  );
}

/** Before the first rooms are named: where the house will appear, and the floor-plan alternative. */
function InterviewWelcome(props: { onImport: () => void }) {
  return (
    <div class="home-interview-welcome">
      <span class="home-interview-welcome__mark" aria-hidden="true">
        <Icon icon={House} size={40} strokeWidth={1.25} />
      </span>
      <p class="text-lg font-medium text-foreground">Welcome home</p>
      <p class="max-w-[22rem] text-center text-sm text-muted">A few quick questions and Alfred sketches your house here, puts your devices in their rooms and starts running things for you.</p>
      <Button size="sm" variant="ghost" class="rounded-full text-muted" onPress={props.onImport}>
        <Icon icon={FileUp} size={14} />
        I have a floor plan instead
      </Button>
    </div>
  );
}

/** Composer suggestions that fit the home right now (setup prompts on a fresh hub). */
function suggestions(empty: boolean): string[] {
  if (empty) return ["How do I describe my home?", "Find devices on my network", "What can Alfred do?"];
  const out: string[] = [];
  if (alertCount()) out.push("What needs my attention?");
  if (openings().length) out.push("Which windows are open?");
  if (lightsOn().length) out.push("Turn off all lights");
  if (heating()?.configured) out.push("How much did heating cost today?");
  const room = house()?.derived?.rooms.find((r) => r.heated && /living/i.test(r.name)) ?? house()?.derived?.rooms.find((r) => r.heated);
  if (room) out.push(`Make the ${room.name.toLowerCase()} cosier`);
  out.push("Is everything OK at home?");
  return out.slice(0, 4);
}

// ---------- house ----------

function HouseStage(props: { card: CardSignal; live: () => Map<string, RoomLive> }) {
  const data = computed(() => house() as HouseResponse);
  const floors = computed(() => [...(data().plan?.floors ?? [])].sort((a, b) => a.level - b.level));
  const floorKey = signal<string | number | null>(untrack(floors)[0]?.id ?? null);
  const floorId = computed(() => {
    const k = floorKey();
    return floors().some((f) => f.id === k) ? String(k) : (floors()[0]?.id ?? "");
  });
  const modeKey = signal<"iso" | "plan">("iso");
  const mode = computed((): ViewMode => modeKey());
  const tier = signal<"3d" | "svg" | null>(null);
  clientEffect(() => {
    tier.set(webglTier());
  });
  const roomOf = (id: string) => data().derived?.rooms.find((r) => r.id === id);
  const selectedRoom = computed(() => {
    const c = props.card();
    return c?.kind === "room" ? c.id : null;
  });
  // a room opened from elsewhere (sidebar) brings its floor; a floor switch closes the card of a room not on it
  // the setup interview asking about a floor shows that floor
  clientEffect(() => {
    const level = interviewFloor();
    const f = level == null ? undefined : floors().find((x) => x.level === level);
    if (f) floorKey.set(f.id);
  });
  clientEffect(() => {
    const id = selectedRoom();
    const r = id ? roomOf(id) : undefined;
    if (r && r.floor_id !== untrack(floorId)) floorKey.set(r.floor_id);
  });
  clientEffect(() => {
    const f = floorId();
    const c = untrack(props.card);
    if (c?.kind === "room" && roomOf(c.id)?.floor_id !== f) props.card.set(null);
  });
  const move = async (id: string, fid: string, x: number, y: number) => {
    await callService("house", "move_device", { entity_id: id, floor_id: fid, x, y });
    await loadHouse();
  };
  const onRoom = (id: string) => props.card.set({ kind: "room", id });
  const onDevice = (id: string) => props.card.set({ kind: "device", id });

  return (
    <>
      {() => {
        const m = mode();
        const t = tier();
        if (!t) return null;
        return untrack(() =>
          m === "iso" && t === "3d" ? (
            <div class="home-fit home-fit--3d">
              <House3D
                data={data()}
                floorId={floorId()}
                live={props.live()}
                selectedRoom={selectedRoom()}
                placing={null}
                compass="bottom-right"
                class="home-3d"
                onRoom={onRoom}
                onDevice={onDevice}
                onPlace={() => {}}
                onMove={move}
              />
            </div>
          ) : (
            <div class="home-fit home-fit--svg">
              <HouseScene data={data()} floorId={floorId()} mode={m} live={props.live()} compass="bottom-right" class="home-svg" lod onRoom={onRoom} onDevice={onDevice} onMove={move} />
            </div>
          ),
        );
      }}
      <div class="home-switches">
        {() => {
          // re-created when floors come and go (the setup interview adds them live)
          const fl = floors();
          return fl.length > 1
            ? untrack(() => (
                <Segment aria-label="Floor" size="sm" selectedKey={floorKey} class="glass-chip home-floors">
                  {fl.map((f) => (
                    <Segment.Item id={f.id}>{f.name}</Segment.Item>
                  ))}
                </Segment>
              ))
            : null;
        }}
        <Tip label={mode() === "iso" ? "Show floor plan" : "Show 3D house"}>
          <Button
            isIconOnly
            size="sm"
            variant="secondary"
            class="glass-chip home-view-toggle rounded-full"
            aria-label={mode() === "iso" ? "Show floor plan" : "Show 3D house"}
            onPress={() => modeKey.set(mode() === "iso" ? "plan" : "iso")}
          >
            {() => {
              const icon = mode() === "iso" ? MapIcon : Box;
              return untrack(() => <Icon icon={icon} size={16} />);
            }}
          </Button>
        </Tip>
      </div>
      <RoomCardHost card={props.card} live={props.live} />
    </>
  );
}

/** Room cards need the live map of the stage: rendered here, positioned into the overlay slot by CSS. */
function RoomCardHost(props: { card: CardSignal; live: () => Map<string, RoomLive> }) {
  const roomId = computed(() => {
    const c = props.card();
    return c?.kind === "room" ? c.id : null;
  });
  return (
    <>
      {() => {
        const id = roomId();
        const r = id ? house()?.derived?.rooms.find((x) => x.id === id) : undefined;
        return r
          ? untrack(() => (
              <div class="home-card-slot home-card-slot--room">
                <RoomCard room={r} live={() => props.live().get(r.id)} onDevice={(eid) => props.card.set({ kind: "device", id: eid })} onClose={() => props.card.set(null)} />
              </div>
            ))
          : null;
      }}
    </>
  );
}

// ---------- summary ----------

/** The home in one calm line; tap for the details. Nothing at all when there is nothing honest to say. */
function SummaryLine(props: { card: CardSignal; occupied: () => number | null }) {
  const parts = computed(() => summaryParts(props.occupied()));
  const isOpen = () => {
    const c = props.card();
    return c?.kind === "metric" && c.id === "summary";
  };
  const tone = computed(() => parts()[0]?.tone);
  return (
    <Show when={parts().length > 0}>
      <Button
        size="sm"
        variant="secondary"
        class="glass-chip home-summary rounded-full"
        data-tone={tone()}
        aria-expanded={isOpen()}
        aria-label={`At home: ${parts()
          .map((p) => p.text)
          .join(", ")}. Show details`}
        onPress={() => props.card.set(isOpen() ? null : { kind: "metric", id: "summary" })}
      >
        <span class="home-summary__text">
          <For each={parts()} by={(p) => p.key}>
            {(p) => (
              <span class="home-summary__part" data-tone={p().tone}>
                {p().text}
              </span>
            )}
          </For>
        </span>
        <Icon icon={ChevronDown} size={14} class={["home-summary__chev shrink-0", isOpen() ? "is-open" : ""]} />
      </Button>
    </Show>
  );
}

// ---------- cards ----------

function CardFor(props: { c: NonNullable<CardState>; card: CardSignal; live: () => Map<string, RoomLive> }) {
  const close = () => props.card.set(null);
  const c = props.c;
  if (c.kind === "room") return null; // rendered by RoomCardHost (needs the stage's live map)
  if (c.kind === "device") return <DeviceCard entityId={c.id} onClose={close} />;
  if (c.id === "summary") return <SummaryCard card={props.card} live={props.live} onClose={close} />;
  if (c.id === "heating") return <HeatingCard onClose={close} />;
  if (c.id === "ideas") return <IdeasCard onClose={close} />;
  if (c.id === "brief") return <BriefCard onClose={close} />;
  if (c.id === "lights")
    return (
      <ListCard
        title="Lights"
        subtitle={() => (lightsOn().length ? `${lightsOn().length} on` : "All off")}
        ids={() => lightsOn()}
        empty="Every light is off."
        onDevice={(id) => props.card.set({ kind: "device", id })}
        onClose={close}
        action={() =>
          lightsOn().length > 1 ? (
            <Button size="sm" variant="secondary" class="rounded-full" onPress={() => void callService("light", "turn_off", { entity_id: lightsOn() })}>
              Turn all off
            </Button>
          ) : null
        }
      />
    );
  if (c.id === "openings")
    return (
      <ListCard
        title="Doors & windows"
        subtitle={() => (openings().length ? `${openings().length} open` : "All closed")}
        ids={() => openings()}
        empty="Everything is closed."
        onDevice={(id) => props.card.set({ kind: "device", id })}
        onClose={close}
      />
    );
  return (
    <ListCard
      title="Alerts"
      subtitle={() => `${alertCount()} active`}
      ids={() => alerts()}
      empty={unreadMessages().length ? "No alarms. Messages are in the inbox." : "Nothing needs attention."}
      onDevice={(id) => props.card.set({ kind: "device", id })}
      onClose={close}
      action={() => (
        <div class="flex flex-wrap gap-2">
          {unreadMessages().length > 0 && (
            <Button size="sm" variant="secondary" class="rounded-full" onPress={() => openInbox()}>
              {unreadMessages().length === 1 ? "1 message" : `${unreadMessages().length} messages`}
            </Button>
          )}
          <Button size="sm" variant="secondary" class="rounded-full" onPress={() => void ask("What needs my attention at home right now?")}>
            Ask Alfred
          </Button>
        </div>
      )}
    />
  );
}

const hubIssues = () => repairs()?.issues.filter((i) => i.severity !== "info") ?? [];
const hubTone = () => (hubIssues().some((i) => i.severity === "error") ? "danger" : hubIssues().length ? "warn" : undefined);
const hubValue = () => (hubIssues().length ? `${hubIssues().length} to fix` : "Healthy");

/** The summary line, expanded: heating in words + numbers, then one row per area of the home. */
function SummaryCard(props: { card: CardSignal; live: () => Map<string, RoomLive>; onClose: () => void }) {
  const h = () => heating();
  const occupiedRooms = computed(() =>
    (house()?.derived?.rooms ?? []).filter((r) => props.live().get(r.id)?.occupied).map((r) => ({ id: r.id, name: r.name })),
  );
  const row = (icon: typeof Flame, label: string, value: () => string, id: MetricId, tone?: () => string | undefined) => (
    <li>
      <Button variant="ghost" size="sm" class="home-row -mx-2 w-[calc(100%+1rem)]" onPress={() => props.card.set({ kind: "metric", id })}>
        <Icon icon={icon} size={16} class="home-row__icon" data-tone={tone?.()} />
        <span class="flex-1 text-left">{label}</span>
        <span class="tabular-nums text-muted">{value()}</span>
        <Icon icon={ChevronRight} size={14} class="text-muted" />
      </Button>
    </li>
  );
  return (
    <GlassCard label="At home now" title="At home now" onClose={props.onClose}>
      <Show when={!!h()?.configured}>
        <section class="pb-2" aria-label="Heating">
          <p class="text-sm leading-snug text-foreground">{h()!.headline}</p>
          <dl class="mt-2 grid grid-cols-4 gap-2 text-xs">
            <div>
              <dt class="text-muted">Now</dt>
              <dd class="font-medium tabular-nums text-foreground">{fmtPower(h()!.power_w, h()!.power_measured)}</dd>
            </div>
            <div>
              <dt class="text-muted">Today</dt>
              <dd class="font-medium tabular-nums text-foreground">{h()!.today.kwh.toFixed(1)} kWh</dd>
            </div>
            <div>
              <dt class="text-muted">Cost</dt>
              <dd class="font-medium tabular-nums text-foreground">{money(h()!.today.cost, h()!.price.unit)}</dd>
            </div>
            <div>
              <dt class="text-muted">Saved</dt>
              <dd class="font-medium tabular-nums text-success">{money(h()!.today.saved, h()!.price.unit)}</dd>
            </div>
          </dl>
        </section>
      </Show>
      <ul class="flex flex-col border-t border-separator/60 pt-1">
        <Show when={!!h()?.configured}>{row(Flame, "Heating", () => fmtPower(h()!.power_w, h()!.power_measured), "heating", () => (h()!.power_w > 50 ? "heat" : undefined))}</Show>
        {row(Lightbulb, "Lights", () => (lightsOn().length ? `${lightsOn().length} on` : "All off"), "lights", () => (lightsOn().length ? "warn" : undefined))}
        {row(DoorOpen, "Doors & windows", () => (openings().length ? `${openings().length} open` : "All closed"), "openings", () => (openings().length ? "warn" : undefined))}
        <Show when={alertCount() > 0}>{row(BellRing, "Alerts", () => `${alertCount()}`, "alerts", () => (alerts().length ? "danger" : "warn"))}</Show>
        <Show when={(brief()?.total ?? 0) > 0 || (brief()?.attention.length ?? 0) > 0}>
          {row(
            Workflow,
            "What Alfred did",
            () => {
              const b = brief()!;
              return b.attention.length ? (b.attention.length === 1 ? "1 question" : `${b.attention.length} questions`) : b.new ? `${b.new} new` : `${b.total} today`;
            },
            "brief",
            () => (brief()?.attention.length ? "warn" : undefined),
          )}
        </Show>
        <Show when={ideas().length > 0}>{row(Sparkles, "Ideas from Alfred", () => `${ideas().length} new`, "ideas")}</Show>
        <Show when={isAdmin() && repairs() !== null}>
          <li>
            <Button variant="ghost" size="sm" class="home-row -mx-2 w-[calc(100%+1rem)]" onPress={() => navigate("/settings/system")}>
              <Icon icon={ShieldCheck} size={16} class="home-row__icon" data-tone={hubTone()} />
              <span class="flex-1 text-left">Hub</span>
              <span class="tabular-nums text-muted">{hubValue()}</span>
              <Icon icon={ChevronRight} size={14} class="text-muted" />
            </Button>
          </li>
        </Show>
      </ul>
      <Show when={occupiedRooms().length > 0}>
        <div class="flex flex-wrap items-center gap-1.5 border-t border-separator/60 pt-2.5">
          <Icon icon={User} size={14} class="hv-occ" />
          <For each={occupiedRooms()} by={(r) => r.id}>
            {(r) => (
              <Button size="sm" variant="secondary" class="h-7 rounded-full px-2.5 text-xs" onPress={() => props.card.set({ kind: "room", id: r().id })}>
                {r().name}
              </Button>
            )}
          </For>
        </div>
      </Show>
    </GlassCard>
  );
}

function ListCard(props: {
  title: string;
  subtitle: () => string;
  ids: () => string[];
  empty: string;
  onDevice: (id: string) => void;
  onClose: () => void;
  action?: () => unknown;
}) {
  return (
    <GlassCard label={props.title} title={props.title} subtitle={props.subtitle()} onClose={props.onClose}>
      {() =>
        props.ids().length ? (
          <ul class="flex flex-col divide-y divide-separator/60">
            {props.ids().slice(0, 8).map((id) => (
              <DeviceRow entityId={id} onOpen={props.onDevice} />
            ))}
          </ul>
        ) : (
          <p class="py-3 text-sm text-muted">{props.empty}</p>
        )
      }
      {props.ids().length > 8 && <p class="pt-1 text-xs text-muted">+{props.ids().length - 8} more: {entityName(props.ids()[8]!)}…</p>}
      {props.action && <div class="pt-2">{props.action() as never}</div>}
    </GlassCard>
  );
}

function HeatingCard(props: { onClose: () => void }) {
  const h = () => heating();
  return (
    <GlassCard label="Heating" title="Heating" subtitle={h()?.configured ? fmtPower(h()!.power_w, h()!.power_measured) + " now" : ""} onClose={props.onClose}>
      <p class="py-1 text-sm leading-snug text-foreground">{h()?.headline ?? ""}</p>
      <dl class="grid grid-cols-3 gap-2 pt-2 text-xs">
        <div>
          <dt class="text-muted">Today</dt>
          <dd class="font-medium tabular-nums text-foreground">{(h()?.today.kwh ?? 0).toFixed(1)} kWh</dd>
        </div>
        <div>
          <dt class="text-muted">Cost</dt>
          <dd class="font-medium tabular-nums text-foreground">{money(h()?.today.cost ?? 0, h()?.price.unit)}</dd>
        </div>
        <div>
          <dt class="text-muted">Saved</dt>
          <dd class="font-medium tabular-nums text-success">{money(h()?.today.saved ?? 0, h()?.price.unit)}</dd>
        </div>
      </dl>
      <Button size="sm" variant="ghost" class="-ml-2 mt-2" onPress={() => navigate("/heating")}>
        Open heating
      </Button>
    </GlassCard>
  );
}
