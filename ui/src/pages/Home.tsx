// i18n: strict
// Home: the house fills the screen (House3D, or the SVG HouseScene on low-end devices / reduced motion, each its own
// chunk), one calm summary line on top (tap = details), the floor / view switch, a Claude-style composer at the bottom
// centre with answers in a sheet over the house. Tapping a room / device / the summary opens a small glass card (a
// bottom sheet on phones). No plan yet = the first-run welcome. Live data = websocket entity deltas.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, lazyComponent, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Dropdown } from "@rivetjs/ui/dropdown";
import { Label } from "@rivetjs/ui/label";
import { Segment } from "@rivetjs/ui/segment";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { BellRing, Box, ChevronDown, ChevronRight, ClipboardCheck, DoorOpen, FileUp, Flame, House, LayoutGrid, Lightbulb, Map as MapIcon, Plus, ShieldCheck, Sparkles, User, Workflow } from "lucide";
import { fmtPower, heating, watchHeating } from "../api/heating.ts";
import { house, houseError, loadHouse, type HouseResponse } from "../api/house.ts";
import { callService, chatAllowed, entityName, isAdmin } from "../api/store.ts";
import { ideas, refreshIdeas } from "../lib/ideas.ts";
import { openAddDevice } from "../lib/addDevice.ts";
import { energyHasContent, homeViews } from "../lib/nav.ts";
import { refreshRepairs, repairs } from "../lib/repairs.ts";
import { IdeasCard } from "../components/home/IdeasCard.tsx";
import { BriefCard } from "../components/home/BriefCard.tsx";
import { CheckCard } from "../components/home/CheckCard.tsx";
import { check, refreshCheck } from "../lib/allClear.ts";
import { brief, refreshBrief } from "../lib/brief.ts";
import { InterviewCard } from "../components/home/Interview.tsx";
import { HouseEditMenu } from "../components/house/HouseEdit.tsx";
import { HeatingMatch } from "../components/house/HeatingMatch.tsx";
import { NextStepCard } from "../components/home/NextStep.tsx";
import { journey, refreshJourney } from "../lib/journey.ts";
import { cardStep } from "../lib/journeySteps.ts";
import { interview, interviewClosed, interviewFloor, loadInterview, restartInterview } from "../api/interview.ts";
import { DeviceCard, DeviceRow, GlassCard, RoomCard } from "../components/home/Cards.tsx";
import { Composer } from "../components/home/Composer.tsx";
import { alertCount, alerts, lightsOn, openings, summaryParts } from "../components/home/metrics.ts";
import { openInbox, unreadMessages } from "../lib/inbox.ts";
import { roomLiveMap, type RoomLive } from "../components/house/live.ts";
import type { ViewMode } from "../components/house/geom.ts";
import { webglTier } from "../components/house/tier.ts";
import { Empty, lazyOptions, LoadError } from "../components/common.tsx";
import { chunkLoaded } from "../lib/chunks.ts";
import { activeId, ask, loadConversations, openConversation, sheetOpen } from "../lib/chat.ts";
import { navigate, route } from "../router.ts";
import { Tip } from "../components/Tip.tsx";
import { formatNumber, money } from "../lib/format.ts";
import { hubText, t } from "../lib/i18n.ts";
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

type MetricId = "summary" | "heating" | "lights" | "openings" | "alerts" | "ideas" | "brief" | "check";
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
  onHubEvent("house_updated", () => {
    void loadHouse();
    void refreshJourney();
  });
  // Setup journey: the one next step (docs/journey.md); finishing it elsewhere shows on the next read.
  poll(10 * 60_000, () => void refreshJourney(), { immediate: true });
  onHubEvent("core_config_updated", () => void refreshJourney());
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
  // `#/?chat=<id>` (sidebar recents) opens that conversation in the sheet; `#/?room=<id>` (sidebar rooms) its card;
  // `#/?check=1` (a house check notification) the house check.
  clientEffect(() => {
    const q = route().query;
    const id = q.get("chat");
    if (id && id !== untrack(activeId)) void openConversation(id);
    else if (id) sheetOpen.set(true);
    const room = q.get("room");
    if (room) {
      card.set({ kind: "room", id: room });
      navigate("/", { replace: true });
    } else if (q.get("check")) {
      card.set({ kind: "metric", id: "check" });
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
  // Read in the browser only (isSecureContext): the card is client-side anyway.
  const secure = signal(false);
  clientEffect(() => {
    secure.set(window.isSecureContext);
  });
  const nextStep = computed(() =>
    card() || sheetOpen() || interviewing() || importing() ? null : cardStep(journey(), { secure: secure(), noPlan: view() === "none" }),
  );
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
            ) : s === "none" && isAdmin() ? (
              <div class="home-firstrun">
                <FirstRun />
              </div>
            ) : s === "none" ? (
              // Members can't import or draw the house: tell them who can.
              <div class="home-firstrun">
                <Empty icon={House} title={t("home.house.not_set_up")} description={t("home.house.not_set_up_hint")} />
              </div>
            ) : s === "error" ? (
              <div class="self-center">
                <LoadError message={houseError() || t("home.house.load_failed")} onRetry={() => void loadHouse()} />
              </div>
            ) : (
              <Skeleton class="m-auto h-2/3 w-2/3 rounded-[2rem] opacity-60" />
            ),
          );
        }}
      </div>

      <div class="home-top">
        <SummaryLine card={card} occupied={() => occupied()} />
      </div>

      <Show when={view() === "plan" || view() === "none"}>
        <HomeTools />
      </Show>
      <Show when={view() === "plan"}>
        <div class="home-notice">
          <HeatingMatch glass />
        </div>
      </Show>

      <div class="home-overlay">
        <Show when={!!card() && card()!.kind !== "room"}>
          <div class="home-card-slot">
            {() => {
              const c = card();
              return c ? untrack(() => <CardFor c={c} card={card} live={live} />) : null;
            }}
          </div>
        </Show>
        {() => {
          const step = nextStep();
          return step
            ? untrack(() => (
                <div class="home-next-slot">
                  <NextStepCard step={step} />
                </div>
              ))
            : null;
        }}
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

/** Top start corner: the home's other views (Dashboard, Heating, Media, Calendar, Map; crumbs lead back here) and,
 * for admins, "Edit house" (once there is a plan) and the one "Add device" entry. */
function HomeTools() {
  const views = computed(() => homeViews(isAdmin(), !!energyHasContent()));
  return (
    <div class="home-tools">
      <Dropdown>
        <Button id="home-views" size="sm" variant="secondary" class="glass-chip home-tool rounded-full" aria-label={t("home.views.menu")}>
          <Icon icon={LayoutGrid} size={16} />
          <span class="max-sm:sr-only">{t("home.views.label")}</span>
        </Button>
        <Dropdown.Popover placement="bottom start">
          <Dropdown.Menu aria-label={t("home.views.menu")} onAction={(k: string | number) => navigate(String(k))}>
            {views().map((v) => (
              <Dropdown.Item id={v.href!.replace(/^#/, "")} textValue={v.label}>
                <Icon icon={v.icon} size={16} />
                <Label>{v.label}</Label>
              </Dropdown.Item>
            ))}
          </Dropdown.Menu>
        </Dropdown.Popover>
      </Dropdown>
      <HouseEditMenu glass />
      <Show when={isAdmin()}>
        <Tip label={t("shell.add_device.title")}>
          <Button id="home-add-device" isIconOnly size="sm" variant="secondary" class="glass-chip home-tool rounded-full" aria-label={t("shell.add_device.title")} onPress={() => openAddDevice()}>
            <Icon icon={Plus} size={16} />
          </Button>
        </Tip>
      </Show>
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
      <p class="text-lg font-medium text-foreground">{t("home.welcome.title")}</p>
      <p class="max-w-[22rem] text-center text-sm text-muted">{t("home.welcome.lead")}</p>
      <Button size="sm" variant="ghost" class="rounded-full text-muted" onPress={props.onImport}>
        <Icon icon={FileUp} size={14} />
        {t("home.welcome.have_plan")}
      </Button>
    </div>
  );
}

/** Composer suggestions that fit the home right now (setup prompts on a fresh hub). */
function suggestions(empty: boolean): string[] {
  if (empty) return [t("home.suggest.describe"), t("home.suggest.find_devices"), t("home.suggest.what_can")];
  const out: string[] = [];
  if (alertCount()) out.push(t("home.suggest.attention"));
  if (openings().length) out.push(t("home.suggest.windows_open"));
  if (lightsOn().length) out.push(t("home.suggest.lights_off"));
  if (heating()?.configured) out.push(t("home.suggest.heating_cost"));
  const room = house()?.derived?.rooms.find((r) => r.heated && /living/i.test(r.name)) ?? house()?.derived?.rooms.find((r) => r.heated);
  if (room) out.push(t("home.suggest.cosier", { room: room.name.toLowerCase() }));
  out.push(t("home.suggest.all_ok"));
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
                onPlace={isAdmin() ? () => {} : undefined}
                onMove={isAdmin() ? move : undefined}
              />
            </div>
          ) : (
            <div class="home-fit home-fit--svg">
              <HouseScene data={data()} floorId={floorId()} mode={m} live={props.live()} compass="bottom-right" class="home-svg" lod onRoom={onRoom} onDevice={onDevice} onMove={isAdmin() ? move : undefined} />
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
                <Segment aria-label={t("home.house.floor")} size="sm" selectedKey={floorKey} class="glass-chip home-floors">
                  {fl.map((f) => (
                    <Segment.Item id={f.id}>{f.name}</Segment.Item>
                  ))}
                </Segment>
              ))
            : null;
        }}
        <Tip label={mode() === "iso" ? t("home.house.show_plan") : t("home.house.show_3d")}>
          <Button
            isIconOnly
            size="sm"
            variant="secondary"
            class="glass-chip home-view-toggle rounded-full"
            aria-label={mode() === "iso" ? t("home.house.show_plan") : t("home.house.show_3d")}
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
        aria-label={t("home.summary.aria", {
          parts: parts()
            .map((p) => p.text)
            .join(", "),
        })}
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
  if (c.id === "check") return <CheckCard onClose={close} />;
  if (c.id === "lights")
    return (
      <ListCard
        title={t("home.lights.title")}
        subtitle={() => t("home.lights.subtitle", { n: lightsOn().length })}
        ids={() => lightsOn()}
        empty={t("home.lights.empty")}
        onDevice={(id) => props.card.set({ kind: "device", id })}
        onClose={close}
        action={() =>
          lightsOn().length > 1 ? (
            <Button size="sm" variant="secondary" class="rounded-full" onPress={() => void callService("light", "turn_off", { entity_id: lightsOn() })}>
              {t("home.lights.all_off")}
            </Button>
          ) : null
        }
      />
    );
  if (c.id === "openings")
    return (
      <ListCard
        title={t("home.openings.title")}
        subtitle={() => t("home.openings.subtitle", { n: openings().length })}
        ids={() => openings()}
        empty={t("home.openings.empty")}
        onDevice={(id) => props.card.set({ kind: "device", id })}
        onClose={close}
      />
    );
  return (
    <ListCard
      title={t("home.alerts.title")}
      subtitle={() => t("home.alerts.active", { n: alertCount() })}
      ids={() => alerts()}
      empty={unreadMessages().length ? t("home.alerts.empty_inbox") : t("home.alerts.empty")}
      onDevice={(id) => props.card.set({ kind: "device", id })}
      onClose={close}
      action={() => (
        <div class="flex flex-wrap gap-2">
          {unreadMessages().length > 0 && (
            <Button size="sm" variant="secondary" class="rounded-full" onPress={() => openInbox()}>
              {t("home.alerts.messages", { n: unreadMessages().length })}
            </Button>
          )}
          <Button size="sm" variant="secondary" class="rounded-full" onPress={() => void ask(t("home.alerts.ask_prompt"))}>
            {t("home.ask_alfred")}
          </Button>
        </div>
      )}
    />
  );
}

const hubIssues = () => repairs()?.issues.filter((i) => i.severity !== "info") ?? [];
const hubTone = () => (hubIssues().some((i) => i.severity === "error") ? "danger" : hubIssues().length ? "warn" : undefined);
const hubValue = () => t("home.summary.hub_value", { n: hubIssues().length });

/** The summary line, expanded: heating in words + numbers, then one row per area of the home. */
function SummaryCard(props: { card: CardSignal; live: () => Map<string, RoomLive>; onClose: () => void }) {
  const h = () => heating();
  clientEffect(() => void refreshCheck().catch(() => {}));
  const occupiedRooms = computed(() =>
    (house()?.derived?.rooms ?? []).filter((r) => props.live().get(r.id)?.occupied).map((r) => ({ id: r.id, name: r.name })),
  );
  const row = (icon: typeof Flame, label: string, value: () => string, id: MetricId, tone?: () => string | undefined) => (
    <li>
      <Button variant="ghost" size="sm" class="home-row -mx-2 w-[calc(100%+1rem)]" onPress={() => props.card.set({ kind: "metric", id })}>
        <Icon icon={icon} size={16} class="home-row__icon" data-tone={tone?.()} />
        <span class="flex-1 text-start">{label}</span>
        <span class="tabular-nums text-muted">{value()}</span>
        <Icon icon={ChevronRight} size={14} class="text-muted rtl:-scale-x-100" />
      </Button>
    </li>
  );
  return (
    <GlassCard label={t("home.summary.title")} title={t("home.summary.title")} onClose={props.onClose}>
      <Show when={!!h()?.configured}>
        <section class="pb-2" aria-label={t("home.heating.title")}>
          <p class="text-sm leading-snug text-foreground">{hubText(h()!, "headline")}</p>
          <dl class="mt-2 grid grid-cols-4 gap-2 text-xs">
            <div>
              <dt class="text-muted">{t("home.heating.now")}</dt>
              <dd class="font-medium tabular-nums text-foreground">{fmtPower(h()!.power_w, h()!.power_measured)}</dd>
            </div>
            <div>
              <dt class="text-muted">{t("common.time.today")}</dt>
              <dd class="font-medium tabular-nums text-foreground">{formatNumber(h()!.today.kwh, 1)} kWh</dd>
            </div>
            <div>
              <dt class="text-muted">{t("home.heating.cost")}</dt>
              <dd class="font-medium tabular-nums text-foreground">{money(h()!.today.cost, h()!.price.unit)}</dd>
            </div>
            <div>
              <dt class="text-muted">{t("home.heating.saved")}</dt>
              <dd class="font-medium tabular-nums text-success">{money(h()!.today.saved, h()!.price.unit)}</dd>
            </div>
          </dl>
        </section>
      </Show>
      <ul class="flex flex-col border-t border-separator/60 pt-1">
        <Show when={!!h()?.configured}>{row(Flame, t("home.heating.title"), () => fmtPower(h()!.power_w, h()!.power_measured), "heating", () => (h()!.power_w > 50 ? "heat" : undefined))}</Show>
        {row(Lightbulb, t("home.lights.title"), () => t("home.lights.subtitle", { n: lightsOn().length }), "lights", () => (lightsOn().length ? "warn" : undefined))}
        {row(DoorOpen, t("home.openings.title"), () => t("home.openings.subtitle", { n: openings().length }), "openings", () => (openings().length ? "warn" : undefined))}
        <Show when={!!check()}>
          {row(
            ClipboardCheck,
            t("home.check.title"),
            () => (check()!.all_clear ? t("home.check.ok") : t("home.check.count", { n: check()!.findings.length })),
            "check",
            () => (check()!.all_clear ? undefined : "warn"),
          )}
        </Show>
        <Show when={alertCount() > 0}>{row(BellRing, t("home.alerts.title"), () => `${alertCount()}`, "alerts", () => (alerts().length ? "danger" : "warn"))}</Show>
        <Show when={(brief()?.total ?? 0) > 0 || (brief()?.attention.length ?? 0) > 0}>
          {row(
            Workflow,
            t("home.brief.title"),
            () => {
              const b = brief()!;
              return b.attention.length ? t("home.brief.questions", { n: b.attention.length }) : b.new ? t("home.common.new_count", { n: b.new }) : t("home.brief.today_count", { n: b.total });
            },
            "brief",
            () => (brief()?.attention.length ? "warn" : undefined),
          )}
        </Show>
        <Show when={isAdmin() && ideas().length > 0}>{row(Sparkles, t("home.ideas.title"), () => t("home.common.new_count", { n: ideas().length }), "ideas")}</Show>
        <Show when={isAdmin() && repairs() !== null}>
          <li>
            <Button variant="ghost" size="sm" class="home-row -mx-2 w-[calc(100%+1rem)]" onPress={() => navigate("/settings/system")}>
              <Icon icon={ShieldCheck} size={16} class="home-row__icon" data-tone={hubTone()} />
              <span class="flex-1 text-start">{t("home.summary.hub")}</span>
              <span class="tabular-nums text-muted">{hubValue()}</span>
              <Icon icon={ChevronRight} size={14} class="text-muted rtl:-scale-x-100" />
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
      {props.ids().length > 8 && <p class="pt-1 text-xs text-muted">{t("home.list.more", { n: props.ids().length - 8, name: entityName(props.ids()[8]!) })}</p>}
      {props.action && <div class="pt-2">{props.action() as never}</div>}
    </GlassCard>
  );
}

function HeatingCard(props: { onClose: () => void }) {
  const h = () => heating();
  return (
    <GlassCard
      label={t("home.heating.title")}
      title={t("home.heating.title")}
      subtitle={h()?.configured ? t("home.heating.now_value", { power: fmtPower(h()!.power_w, h()!.power_measured) }) : ""}
      onClose={props.onClose}
    >
      <p class="py-1 text-sm leading-snug text-foreground">{h() ? hubText(h()!, "headline") : ""}</p>
      <dl class="grid grid-cols-3 gap-2 pt-2 text-xs">
        <div>
          <dt class="text-muted">{t("common.time.today")}</dt>
          <dd class="font-medium tabular-nums text-foreground">{formatNumber(h()?.today.kwh ?? 0, 1)} kWh</dd>
        </div>
        <div>
          <dt class="text-muted">{t("home.heating.cost")}</dt>
          <dd class="font-medium tabular-nums text-foreground">{money(h()?.today.cost ?? 0, h()?.price.unit)}</dd>
        </div>
        <div>
          <dt class="text-muted">{t("home.heating.saved")}</dt>
          <dd class="font-medium tabular-nums text-success">{money(h()?.today.saved ?? 0, h()?.price.unit)}</dd>
        </div>
      </dl>
      <Button size="sm" variant="ghost" class="-ms-2 mt-2" onPress={() => navigate("/heating")}>
        {t("home.heating.open")}
      </Button>
    </GlassCard>
  );
}
