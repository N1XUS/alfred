// i18n: strict
// Overview dashboard: a stored dashboard when one exists, otherwise auto-generated tiles grouped by area.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, lazyComponent, ref, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Markdown } from "@rivetjs/ui/markdown";
import { Segment } from "@rivetjs/ui/segment";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { Braces, Pencil, Shapes, SlidersHorizontal, Workflow } from "lucide";
import { api } from "../api/client.ts";
import { areaById, areas, attempt, config, displayName, isAdmin, domainOf, entityAreaId, entityName, registryById } from "../api/store.ts";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import type { Dashboard, DashboardCard, DashboardSection, DashboardView } from "../api/types.ts";
import { entity, entityIds, entitiesLoaded } from "../api/ws.ts";
import { Empty, lazyOptions, Loading } from "../components/common.tsx";
import { chunkLoaded } from "../lib/chunks.ts";
import { EntityTile } from "../components/EntityTile.tsx";
import { HistoryChart } from "../components/HistoryChart.tsx";
import { wallClock } from "../lib/calendar.ts";
import { formatNumber, houseTimeZone, isActive, now } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { areaIcon, domainIcon, type IconData } from "../lib/icons.ts";
import { isInternalDashboard } from "../widgets/prefs.ts";
import { BadgeRow, dashboardContext, Gate, shownIds, viewportWidth } from "../components/dashboard/EntityChip.tsx";
import { HeadingCard } from "../components/dashboard/HeadingCard.tsx";
import { dashboardViews, isVisible, normalizeCard } from "../lib/visibility.ts";
import { cardRows, cardSpan, isStack, sectionSpan, sectionWidth, viewColumns, viewType } from "../lib/sections.ts";

const DashboardEditor = lazyComponent(
  () => import("./DashboardEditor.tsx"),
  (m) => chunkLoaded(m).DashboardEditor,
  lazyOptions(() => <Loading label={t("dashboards.overview.loading_editor")} />, "the dashboard editor"),
);
const RawConfigModal = lazyComponent(
  () => import("../components/dashboard/RawConfigModal.tsx"),
  (m) => chunkLoaded(m).RawConfigModal,
  lazyOptions(() => null, "the raw config editor"),
);
const EnergyCard = lazyComponent(
  () => import("../components/DashboardCards.tsx"),
  (m) => chunkLoaded(m).EnergyCard,
  lazyOptions(() => <Skeleton class="col-span-full h-28 rounded-2xl" />, "this card"),
);
const StatisticsCard = lazyComponent(
  () => import("../components/DashboardCards.tsx"),
  (m) => chunkLoaded(m).StatisticsCard,
  lazyOptions(() => <Skeleton class="col-span-full h-48 rounded-2xl" />, "this card"),
);
const ActivityCard = lazyComponent(
  () => import("../components/DashboardCards.tsx"),
  (m) => chunkLoaded(m).ActivityCard,
  lazyOptions(() => <Skeleton class="col-span-full h-48 rounded-2xl" />, "this card"),
);
const MapCard = lazyComponent(
  () => import("../components/DashboardCards.tsx"),
  (m) => chunkLoaded(m).MapCard,
  lazyOptions(() => <Skeleton class="col-span-full h-80 rounded-2xl" />, "this card"),
);
const KpiCard = lazyComponent(
  () => import("../components/DashboardCards.tsx"),
  (m) => chunkLoaded(m).KpiCard,
  lazyOptions(() => <Skeleton class="col-span-2 h-[8.5rem] rounded-2xl" />, "this card"),
);
const CustomCard = lazyComponent(
  () => import("../components/dashboard/CustomCard.tsx"),
  (m) => chunkLoaded(m).CustomCard,
  lazyOptions(() => <Skeleton class="col-span-full h-28 rounded-2xl" />, "this card"),
);
/** HA-style cards (docs/dashboard-cards.md), one chunk. */
const haCard = (name: "HistoryGraphCard" | "LogbookCard" | "GlanceCard" | "MediaControlCard" | "IframeCard", h: string) =>
  lazyComponent(
    () => import("../components/dashboard/HaCards.tsx"),
    (m) => chunkLoaded(m)[name],
    lazyOptions(() => <Skeleton class={`col-span-full ${h} rounded-2xl`} />, "this card"),
  );
const HA_CARDS: Record<string, ReturnType<typeof haCard>> = {
  "history-graph": haCard("HistoryGraphCard", "h-48"),
  logbook: haCard("LogbookCard", "h-48"),
  glance: haCard("GlanceCard", "h-28"),
  "media-control": haCard("MediaControlCard", "h-48"),
  iframe: haCard("IframeCard", "h-64"),
};
const PictureElementsCard = lazyComponent(
  () => import("../components/dashboard/PictureElementsCard.tsx"),
  (m) => chunkLoaded(m).PictureElementsCard,
  lazyOptions(() => <Skeleton class="col-span-full h-64 rounded-2xl" />, "this card"),
);

const DOMAIN_ORDER = [
  "light",
  "switch",
  "fan",
  "cover",
  "climate",
  "lock",
  "alarm_control_panel",
  "valve",
  "media_player",
  "camera",
  "timer",
  "todo",
  "input_boolean",
  "select",
  "input_select",
  "number",
  "input_number",
  "button",
  "sensor",
  "binary_sensor",
  "weather",
];
const OVERVIEW_EXCLUDED = new Set(["sun", "person", "device_tracker", "zone", "update", "persistent_notification"]);
const AUTOMATION_DOMAINS = new Set(["automation", "script", "scene"]);
/** Domains with their own group when not in an area; label `dashboards.overview.group.<domain>`. */
const DOMAIN_GROUPS = new Set([
  "light",
  "switch",
  "fan",
  "cover",
  "climate",
  "lock",
  "media_player",
  "sensor",
  "binary_sensor",
  "camera",
  "weather",
  "alarm_control_panel",
  "valve",
  "timer",
  "todo",
  "schedule",
]);

interface Group {
  id: string;
  title: string;
  icon: IconData;
  entities: string[];
}

function domainRank(id: string): number {
  const i = DOMAIN_ORDER.indexOf(domainOf(id));
  return i < 0 ? DOMAIN_ORDER.length : i;
}

/** Visible entity ids per area id (registry / areas / id list only, no entity state): shared by every area card. */
const idsByArea = computed(() => {
  const reg = registryById();
  const m = new Map<string, string[]>();
  for (const id of entityIds()) {
    if (reg.get(id)?.hidden) continue;
    const a = entityAreaId(id);
    if (!a) continue;
    const list = m.get(a);
    if (list) list.push(id);
    else m.set(a, [id]);
  }
  return m;
});

// Grouping and sort read the registry, areas and the id list; names fall back to the friendly name untracked, so a
// state change does not regroup the dashboard.
const groups = computed<Group[]>(() => {
  const reg = registryById();
  const names = new Map<string, string>();
  const nameOf = (id: string) => {
    let n = names.get(id);
    if (n === undefined) names.set(id, (n = untrack(() => entityName(id))));
    return n;
  };
  const byArea = new Map<string, string[]>();
  const unassigned = new Map<string, string[]>();
  const auto: string[] = [];
  for (const id of entityIds()) {
    const e = reg.get(id);
    if (e?.hidden || e?.disabled) continue;
    const domain = domainOf(id);
    if (OVERVIEW_EXCLUDED.has(domain)) continue;
    if (AUTOMATION_DOMAINS.has(domain)) {
      auto.push(id);
      continue;
    }
    const area = entityAreaId(id);
    if (area && areaById().has(area)) {
      if (!byArea.has(area)) byArea.set(area, []);
      byArea.get(area)!.push(id);
    } else {
      const key = DOMAIN_GROUPS.has(domain) ? domain : "other";
      if (!unassigned.has(key)) unassigned.set(key, []);
      unassigned.get(key)!.push(id);
    }
  }
  const sortIds = (ids: string[]) => ids.sort((a, b) => domainRank(a) - domainRank(b) || nameOf(a).localeCompare(nameOf(b)));
  const out: Group[] = [];
  const sortedAreas = [...areas()].sort((a, b) => String(a.floor ?? "").localeCompare(String(b.floor ?? "")) || a.name.localeCompare(b.name));
  for (const a of sortedAreas) {
    const ids = byArea.get(a.id);
    if (ids?.length)
      out.push({
        id: `area:${a.id}`,
        title: a.name,
        icon: areaIcon(a.icon, a.name),
        entities: sortIds(ids),
      });
  }
  const unassignedKeys = [...unassigned.keys()].sort((a, b) => DOMAIN_ORDER.indexOf(a) - DOMAIN_ORDER.indexOf(b));
  for (const k of unassignedKeys) {
    out.push({
      id: `domain:${k}`,
      title: t(`dashboards.overview.group.${k}`),
      icon: k === "other" ? Shapes : domainIcon(k),
      entities: sortIds(unassigned.get(k)!),
    });
  }
  if (auto.length)
    out.push({
      id: "automations",
      title: t("dashboards.overview.group.automations"),
      icon: Workflow,
      entities: sortIds(auto),
    });
  return out;
});

/** The auto layout as a stored dashboard: one area card per area, tile cards for the rest. */
function seedDashboard(): Dashboard {
  const cards: DashboardCard[] = groups().map((g) =>
    g.id.startsWith("area:") ? { type: "area", title: g.title, area_id: g.id.slice(5) } : { type: "tile", title: g.title, entities: [...g.entities] },
  );
  return {
    id: "default",
    title: t("dashboards.overview.home"),
    icon: "house",
    views: [{ title: t("dashboards.overview.home"), cards }],
  };
}

const summary = computed(() => {
  let lightsOn = 0;
  let open = 0;
  let power = 0;
  let hasPower = false;
  const temps: number[] = [];
  for (const id of entityIds()) {
    const st = entity(id)();
    if (!st) continue;
    const d = domainOf(id);
    const dc = st.attributes.device_class;
    if (d === "light" && st.state === "on") lightsOn++;
    if ((d === "binary_sensor" && (dc === "door" || dc === "window" || dc === "garage_door") && st.state === "on") || (d === "cover" && st.state === "open"))
      open++;
    if (d === "sensor" && dc === "temperature" && Number.isFinite(Number(st.state))) temps.push(Number(st.state));
    if (d === "sensor" && dc === "power" && Number.isFinite(Number(st.state))) {
      power += Number(st.state);
      hasPower = true;
    }
  }
  return {
    lightsOn,
    open,
    temp: temps.length ? temps.reduce((a, b) => a + b, 0) / temps.length : null,
    power: hasPower ? power : null,
  };
});

/** The hour (0–23) on the house clock: a remote viewer in another zone is greeted for the house's time of day. */
const houseHour = () => Number(wallClock(now(), houseTimeZone()).slice(11, 13)) || 0;

/** Part of the day the hero is painted for. */
function phase(): "morning" | "day" | "evening" | "night" {
  const h = houseHour();
  return h < 5 || h >= 22 ? "night" : h < 11 ? "morning" : h < 17 ? "day" : "evening";
}

function greeting(): string {
  const h = houseHour();
  return t("dashboards.overview.greeting", { part: h < 5 ? "night" : h < 12 ? "morning" : h < 18 ? "afternoon" : "evening" });
}

/** The hero sentence: a catalog message whose `{lights}` / `{open}` parts render emphasized (no markup in messages). */
function SummaryLine(props: { lightsOn: number; open: number }) {
  const parts = (): Content[] => {
    const key = `dashboards.overview.summary.${props.lightsOn ? "lights" : "off"}_${props.open ? "open" : "closed"}`;
    const text = t(key, { lights: "\u0001", open: "\u0002" });
    return text
      .split(/([\u0001\u0002])/)
      .filter(Boolean)
      .map((p) =>
        p === "\u0001" ? (
          <span class="hero__strong font-medium">{t("dashboards.overview.summary.lights", { n: props.lightsOn })}</span>
        ) : p === "\u0002" ? (
          <span class="hero__strong font-medium">{t("dashboards.overview.summary.open", { n: props.open })}</span>
        ) : (
          p
        ),
      );
  };
  return <>{() => parts()}</>;
}

/** Room / group heading: the name large, with what matters at a glance (temperature, how many things are on). */
function GroupHeading(props: { title: string; icon: IconData; ids: string[] }) {
  const glance = computed(() => {
    let temp: number | null = null;
    let on = 0;
    for (const id of props.ids) {
      const st = entity(id)();
      if (!st) continue;
      const d = domainOf(id);
      if (temp === null && d === "sensor" && st.attributes.device_class === "temperature" && Number.isFinite(Number(st.state))) temp = Number(st.state);
      if (temp === null && d === "climate" && Number.isFinite(Number(st.attributes.current_temperature))) temp = Number(st.attributes.current_temperature);
      if ((d === "light" || d === "switch" || d === "fan" || d === "media_player") && isActive(st)) on++;
    }
    return { temp, on };
  });
  return (
    <div class="mb-3.5 flex items-baseline justify-between gap-3 px-0.5">
      <h2 class="font-display flex min-w-0 items-center gap-2.5 text-[1.375rem] font-semibold tracking-[-0.025em] text-foreground">
        <Icon icon={props.icon} size={20} class="shrink-0 text-muted" />
        <span class="truncate">{props.title}</span>
      </h2>
      <p class="flex shrink-0 items-baseline gap-3 text-sm text-muted">
        {glance().on > 0 && <span class="font-medium text-warning-soft-foreground">{t("dashboards.overview.on_count", { n: glance().on })}</span>}
        {glance().temp !== null && <span class="font-display text-lg font-medium tabular-nums text-foreground">{t("dashboards.controls.degrees", { temp: formatNumber(glance().temp!) })}</span>}
      </p>
    </div>
  );
}

/** A big, light-weight numeral with a small label above: the hero's at-a-glance readings. */
function HeroStat(props: { label: string; value: string; unit: string }) {
  return (
    <div>
      <p class="hero__muted text-xs font-medium uppercase tracking-[0.1em]">{props.label}</p>
      <p class="font-display mt-1 whitespace-nowrap text-6xl font-light tabular-nums tracking-[-0.05em] @5xl:text-7xl">
        {props.value}
        <span class="hero__muted ms-0.5 align-top text-2xl font-normal @5xl:text-3xl">{props.unit}</span>
      </p>
    </div>
  );
}

/** Entity grid; widgets span 1 or 2 columns (and 2 rows when large), packed densely. */
const GRID_CLASS = "grid grid-flow-row-dense grid-cols-2 gap-3 @xl:gap-4 @xl:grid-cols-3 @3xl:grid-cols-4 @6xl:grid-cols-5";

function TileGrid(props: { ids: string[] }) {
  return (
    <div class={GRID_CLASS}>
      <For each={props.ids} by={(id) => id}>
        {(id) => <EntityTile entityId={id()} />}
      </For>
    </div>
  );
}

/** Consecutive `widget` / `kpi` cards share one grid; each keeps its own visibility. */
function WidgetCardGrid(props: { cards: DashboardCard[] }) {
  return (
    <div class={GRID_CLASS}>
      {props.cards.map((c) => (
        <Gate when={c.visibility}>
          <GriddedCard card={c} />
        </Gate>
      ))}
    </div>
  );
}

/** One `widget` / `kpi` card (no visibility gate). */
function GriddedCard(props: { card: DashboardCard }) {
  const c = props.card;
  return c.type === "kpi" ? (
    <>{() => (shownIds([c.entity ?? c.entities?.[0] ?? ""]).length ? <KpiCard card={c} /> : null)}</>
  ) : c.entity ? (
    <>{() => (shownIds([c.entity!]).length ? <EntityTile entityId={c.entity!} widget={c.widget} size={c.size} options={c.options} /> : null)}</>
  ) : (
    <div class="rounded-2xl border border-dashed border-separator p-4 text-sm text-muted">{t("dashboards.overview.widget_no_entity")}</div>
  );
}

/** Any card on its own (sections, panels, stacks): behind its visibility conditions. */
function SingleCard(props: { card: DashboardCard }) {
  const c = normalizeCard(props.card);
  return (
    <Gate when={c.visibility}>
      {GRIDDED.has(c.type) ? <GriddedCard card={c} /> : isStack(c.type) ? <StackCard card={c} /> : <CardBody card={c} />}
    </Gate>
  );
}

/** `vertical-stack` / `horizontal-stack` / `grid`: the cards they hold (HA semantics; side by side collapses on narrow screens). */
function StackCard(props: { card: DashboardCard }) {
  const c = props.card;
  const cards = Array.isArray(c.cards) ? c.cards : [];
  const cols = Math.min(12, Math.max(1, Math.round(Number(c.columns) || 3)));
  const box =
    c.type === "horizontal-stack"
      ? "flex flex-col gap-3 @xl:flex-row @xl:[&>*]:min-w-0 @xl:[&>*]:flex-1"
      : c.type === "grid"
        ? "grid gap-3"
        : "flex flex-col gap-3";
  return (
    <div class="col-span-full flex flex-col gap-2">
      {c.title && <h3 class="text-sm font-semibold uppercase tracking-wide text-muted">{c.title}</h3>}
      <div class={box} style={c.type === "grid" ? { "grid-template-columns": `repeat(${cols}, minmax(0, 1fr))` } : {}}>
        {cards.map((child) => (
          <div class={c.type === "grid" && c.square !== false ? "@container aspect-square min-w-0 overflow-hidden" : "@container min-w-0"}>
            <SingleCard card={child} />
          </div>
        ))}
      </div>
    </div>
  );
}

/** `panel` view: the first card, full width. */
function PanelView(props: { cards: DashboardCard[] }) {
  const first = props.cards[0];
  return first ? (
    <SingleCard card={first} />
  ) : (
    <p class="rounded-2xl border border-dashed border-separator py-10 text-center text-sm text-muted">{t("dashboards.editor.no_cards")}</p>
  );
}

/**
 * `sections` view: sections side by side (as many as fit, at most `max_columns`), each a 12-column grid where cards
 * take `grid_options.columns`; narrow sections widen small cards.
 */
function SectionsView(props: { view: DashboardView }) {
  const box = ref<HTMLDivElement>();
  const width = signal(0);
  clientEffect(() => {
    const el = box();
    if (!el) return;
    const ro = new ResizeObserver(() => width.set(el.clientWidth));
    ro.observe(el);
    width.set(el.clientWidth);
    return () => ro.disconnect();
  });
  const v = props.view;
  const sections = [
    // Cards stored on the view itself (older saves / HA) come first, as one section.
    ...(Array.isArray(v.cards) && v.cards.length ? [{ cards: v.cards } as DashboardSection] : []),
    ...(Array.isArray(v.sections) ? v.sections : []),
  ];
  const cols = computed(() => viewColumns(width(), v.max_columns));
  return (
    <div ref={box} class="grid items-start gap-4" style={{ "grid-template-columns": `repeat(${cols()}, minmax(0, 1fr))` }}>
      {sections.map((s) => (
        <Gate when={s.visibility}>
          <section class="grid grid-cols-12 content-start gap-3" style:grid-column={`span ${sectionSpan(s, cols())}`}>
            {(Array.isArray(s.cards) ? s.cards : []).map((c) => {
              const rows = cardRows(c);
              return (
                <div
                  class="@container min-w-0 [&>*]:h-full"
                  style:grid-column={`span ${cardSpan(c, sectionWidth(width(), cols(), sectionSpan(s, cols())))}`}
                  style={rows ? { "grid-row": `span ${rows}`, "min-height": `${rows * 3.5}rem` } : {}}
                >
                  <SingleCard card={c} />
                </div>
              );
            })}
          </section>
        </Gate>
      ))}
    </div>
  );
}

const GRIDDED = new Set(["widget", "kpi"]);

/** Split a view's cards into runs: widget / KPI cards grouped, the others one by one. */
function cardRuns(cards: DashboardCard[]): { widgets?: DashboardCard[]; card?: DashboardCard }[] {
  const out: { widgets?: DashboardCard[]; card?: DashboardCard }[] = [];
  for (const c of cards) {
    if (GRIDDED.has(c.type)) {
      const last = out[out.length - 1];
      if (last?.widgets) last.widgets.push(c);
      else out.push({ widgets: [c] });
    } else out.push({ card: c });
  }
  return out;
}

function AutoDashboard() {
  return (
    <>
      {() =>
        !entitiesLoaded() ? (
          <div class={GRID_CLASS}>
            {[1, 2, 3, 4, 5, 6, 7, 8].map(() => (
              <Skeleton class="h-[8.5rem] rounded-2xl" />
            ))}
          </div>
        ) : groups().length === 0 ? (
          <Empty
            icon={Shapes}
            title={t("dashboards.overview.empty_title")}
            description={t("dashboards.overview.empty_body")}
            action={
              <a class="text-sm text-accent hover:underline" href="#/integrations">
                {t("dashboards.overview.browse_integrations")}
              </a>
            }
          />
        ) : null
      }
      <div class="flex flex-col gap-10">
        <For each={groups()} by={(g) => g.id}>
          {(g) => (
            <section aria-label={g().title}>
              <GroupHeading title={g().title} icon={g().icon} ids={g().entities} />
              <TileGrid ids={g().entities} />
            </section>
          )}
        </For>
      </div>
    </>
  );
}

/** A card behind its visibility conditions; cards listing entities show only those the user may see. */
function DashboardCardView(props: { card: DashboardCard }) {
  return (
    <Gate when={props.card.visibility}>
      <CardBody card={props.card} />
    </Gate>
  );
}

function CardBody(props: { card: DashboardCard }) {
  const c = props.card;
  if (isStack(c.type)) return <StackCard card={c} />;
  if (c.type === "heading") return <HeadingCard card={c} />;
  if (String(c.type).startsWith("custom:")) return <CustomCard card={c} />;
  if (c.type === "activity") return <ActivityCard card={c} />;
  if (c.type === "energy") return <EnergyCard card={c} />;
  if (c.type === "map") return <MapCard card={c} />;
  if (c.type === "picture-elements") return <PictureElementsCard card={c} />;
  const Ha = HA_CARDS[c.type];
  if (Ha) return <Ha card={c} />;
  if (c.type === "statistics" || c.type === "sensor_graph") {
    // Same card, entity list narrowed to what the user may see; hidden when nothing is left.
    const ids = computed(() => shownIds(c.entities ?? []));
    return (
      <>
        {() => {
          const list = ids();
          if (!list.length && (c.entities ?? []).length) return null;
          const card = { ...c, entities: list };
          return untrack(() => (c.type === "statistics" ? <StatisticsCard card={card} /> : <SensorGraphCard card={card} />));
        }}
      </>
    );
  }
  if (c.type === "markdown") {
    return (
      <div class="col-span-full rounded-2xl border border-separator bg-surface p-4">
        {c.title && <h3 class="mb-2 font-semibold">{c.title}</h3>}
        <Markdown content={c.content ?? ""} />
      </div>
    );
  }
  if (c.type !== "area" && c.type !== "tile" && c.type !== "entities") {
    return <div class="col-span-full rounded-2xl border border-dashed border-separator p-4 text-sm text-muted">{t("dashboards.overview.unsupported", { type: String(c.type) })}</div>;
  }
  // `area_id` is the current field; older dashboards listed area ids in `entities`.
  const areaIds = c.area_id ? [c.area_id] : (c.entities ?? []);
  const ids = computed(() =>
    c.type === "area"
      ? areaIds.flatMap((a) => idsByArea().get(a) ?? [])
      : shownIds(c.entities ?? []),
  );
  return (
    <Show when={ids().length > 0 || (isAdmin() && c.type !== "area")}>
      <div class="col-span-full">
        {c.title && <h3 class="mb-3 text-sm font-semibold uppercase tracking-wide text-muted">{c.title}</h3>}
        <TileGrid ids={ids()} />
      </div>
    </Show>
  );
}

function SensorGraphCard(props: { card: DashboardCard }) {
  return (
    <div class="col-span-full flex flex-col gap-4 rounded-2xl border border-separator bg-surface p-4">
      {props.card.title && <h3 class="font-semibold">{props.card.title}</h3>}
      {(props.card.entities ?? []).map((id) => (
        <div>
          <p class="mb-1 text-sm text-muted">{entityName(id)}</p>
          <HistoryChart entityId={id} hours={24} unit={entity(id)()?.attributes.unit_of_measurement} height={140} />
        </div>
      ))}
    </div>
  );
}

function StoredDashboard(props: { dashboard: Dashboard }) {
  const view = signal<string | number | null>("0");
  /** Views this viewer may see now, with their index in the dashboard (the segment key). */
  const views = computed(() =>
    dashboardViews(props.dashboard)
      .map((v, i) => ({ v, key: String(i) }))
      .filter((x) => isVisible(x.v.visibility, dashboardContext)),
  );
  /** The chosen view, else the first visible one (the chosen one may have just been hidden). */
  const current = computed(() => views().find((x) => x.key === String(view() ?? "0")) ?? views()[0] ?? null);
  const key = computed(() => current()?.key ?? null);
  return (
    <div class="flex flex-col gap-6">
      {() =>
        views().length > 1 ? (
          <Segment aria-label={t("dashboards.overview.views")} selectedKey={view} class="self-start">
            {views().map((x) => (
              <Segment.Item id={x.key}>{x.v.title}</Segment.Item>
            ))}
          </Segment>
        ) : null
      }
      {() => {
        key();
        const v = untrack(current)?.v;
        return untrack(() =>
          v ? (
            <div class="flex flex-col gap-6">
              <BadgeRow badges={v.badges} />
              {viewType(v) === "sections" ? (
                <SectionsView view={v} />
              ) : viewType(v) === "panel" ? (
                <PanelView cards={Array.isArray(v.cards) ? v.cards : []} />
              ) : (
                cardRuns((Array.isArray(v.cards) ? v.cards : []).map(normalizeCard)).map((run) =>
                  run.widgets ? <WidgetCardGrid cards={run.widgets} /> : <DashboardCardView card={run.card!} />,
                )
              )}
            </div>
          ) : (
            <Empty icon={Shapes} title={t("dashboards.overview.no_view_title")} description={t("dashboards.overview.no_view_body")} />
          ),
        );
      }}
    </div>
  );
}

export function Overview() {
  const dashboards = signal<Dashboard[]>([]);
  const selected = signal<string | number | null>("auto");
  const editing = signal(false);
  const customizing = signal(false);
  /** Raw config (YAML) editor open for the current dashboard. */
  const rawOpen = signal(false);

  const current = computed(() => dashboards().find((x) => x.id === selected()) ?? null);
  const customize = async () => {
    const existing = dashboards().find((d) => d.id === "default");
    if (existing) {
      selected.set("default");
      editing.set(true);
      return;
    }
    await attempt(
      async () => {
        const saved = await api.saveDashboard(seedDashboard());
        dashboards.set([...dashboards().filter((d) => d.id !== saved.id), saved]);
        selected.set(saved.id);
        editing.set(true);
      },
      t("dashboards.overview.create_failed"),
      undefined,
      customizing,
    );
  };
  // Screen-size visibility conditions re-check on resize.
  clientEffect(() => {
    const measure = () => viewportWidth.set(window.innerWidth);
    measure();
    window.addEventListener("resize", measure);
    return () => window.removeEventListener("resize", measure);
  });
  clientEffect(() => {
    api
      .dashboards()
      .then((d) => dashboards.set(Array.isArray(d) ? d.filter((x) => !isInternalDashboard(x)) : []))
      .catch(() => dashboards.set([]));
  });

  return (
    <div class="@container">
      <header class="mb-8 flex flex-col gap-6">
        <div class="flex items-center justify-between gap-3">
          <p class="text-sm font-medium text-muted">{config()?.location_name ?? t("dashboards.overview.home")}</p>
          {() =>
            // Dashboards are saved by admins only: no edit / customize for anyone else (kiosk included).
            editing() || !isAdmin() ? null : (
              <div class="shrink-0">
                {current() ? (
                  <div class="flex items-center gap-1">
                    <Button size="sm" variant="ghost" onPress={() => rawOpen.set(true)}>
                      <Icon icon={Braces} size={14} />
                      {t("dashboards.raw.open")}
                    </Button>
                    <Button size="sm" variant="ghost" onPress={() => editing.set(true)}>
                      <Icon icon={Pencil} size={14} />
                      {t("dashboards.overview.edit")}
                    </Button>
                  </div>
                ) : entitiesLoaded() && groups().length > 0 ? (
                  <Button size="sm" variant="ghost" isPending={customizing()} onPress={() => void customize()}>
                    <Icon icon={SlidersHorizontal} size={14} />
                    {t("dashboards.overview.customize")}
                  </Button>
                ) : null}
              </div>
            )
          }
        </div>
        <div class="hero -mt-2 grid gap-7 @3xl:grid-cols-[minmax(0,1fr)_auto] @3xl:items-end" data-phase={phase()}>
          <div class="min-w-0">
            <h1 class="text-[2.75rem] font-semibold leading-[1.0] tracking-[-0.045em] @xl:text-6xl @5xl:text-7xl">
              {displayName() ? (
                <>
                  {t("dashboards.overview.greeting_line", { greeting: greeting() })}
                  <br />
                  <span class="hero__name" dir="auto">{t("dashboards.overview.greeting_name", { name: displayName().split(" ")[0] })}</span>
                </>
              ) : (
                t("dashboards.overview.greeting_alone", { greeting: greeting() })
              )}
            </h1>
            <p class="hero__muted mt-5 max-w-xl text-lg leading-snug @xl:text-xl">
              <SummaryLine lightsOn={summary().lightsOn} open={summary().open} />
            </p>
          </div>
          {(summary().temp !== null || summary().power !== null) && (
            <div class="flex gap-8 @3xl:gap-10">
              {summary().temp !== null && <HeroStat label={t("dashboards.overview.inside")} value={formatNumber(summary().temp!)} unit="°" />}
              {summary().power !== null && (
                <HeroStat
                  label={t("dashboards.overview.using_now")}
                  value={summary().power! >= 1000 ? formatNumber(summary().power! / 1000, 1) : formatNumber(summary().power!, 0)}
                  unit={summary().power! >= 1000 ? "kW" : "W"}
                />
              )}
            </div>
          )}
        </div>
        {() =>
          editing() || dashboards().length === 0 ? null : (
            <Segment aria-label={t("dashboards.overview.dashboard")} selectedKey={selected} class="self-start">
              <Segment.Item id="auto">{t("dashboards.overview.auto")}</Segment.Item>
              {dashboards().map((d) => (
                <Segment.Item id={d.id}>{d.title}</Segment.Item>
              ))}
            </Segment>
          )
        }
      </header>
      {() => {
        const d = current();
        if (!rawOpen() || !d || !isAdmin()) return null;
        return untrack(() => (
          <RawConfigModal
            dashboard={d}
            onClose={() => rawOpen.set(false)}
            onSaved={(saved) => {
              dashboards.set(dashboards().map((x) => (x.id === saved.id ? saved : x)));
              rawOpen.set(false);
            }}
          />
        ));
      }}
      {() => {
        const d = current();
        const edit = editing();
        return untrack(() =>
          d && edit ? (
            <DashboardEditor
              dashboard={d}
              onCancel={() => editing.set(false)}
              onSaved={(saved) => {
                dashboards.set(dashboards().map((x) => (x.id === saved.id ? saved : x)));
                editing.set(false);
              }}
            />
          ) : d ? (
            <StoredDashboard dashboard={d} />
          ) : (
            <AutoDashboard />
          ),
        );
      }}
    </div>
  );
}
