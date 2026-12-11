// i18n: strict
// Page switch for the hash router. A page is re-created when the route path changes (not on query changes).
import { computed, untrack } from "@rivetjs/reactivity";
import { clientEffect, ErrorBoundary, lazyComponent } from "@rivetjs/runtime/dom";
import { route } from "../router.ts";
import { LazyLoadError, lazyOptions, LoadError, Loading } from "../components/common.tsx";
import { chunkLoaded, isChunkLoadError } from "../lib/chunks.ts";
import { t } from "../lib/i18n.ts";

// Each page is its own chunk (dynamic import, resolved relative to the module, so base "./" keeps working).
// A failed chunk load usually means a new version was deployed: LazyLoadError reloads once to fetch the new chunk names.
const lazyOpts = lazyOptions(() => <Loading />);
const Home = lazyComponent(
  () => import("./Home.tsx"),
  (m) => chunkLoaded(m).Home,
  lazyOpts,
);
const Overview = lazyComponent(
  () => import("./Overview.tsx"),
  (m) => chunkLoaded(m).Overview,
  lazyOpts,
);
const Entities = lazyComponent(
  () => import("./Entities.tsx"),
  (m) => chunkLoaded(m).Entities,
  lazyOpts,
);
const Automations = lazyComponent(
  () => import("./Automations.tsx"),
  (m) => chunkLoaded(m).Automations,
  lazyOpts,
);
const Blueprints = lazyComponent(
  () => import("./Blueprints.tsx"),
  (m) => chunkLoaded(m).Blueprints,
  lazyOpts,
);
const AutomationEditor = lazyComponent(
  () => import("./AutomationEditor.tsx"),
  (m) => chunkLoaded(m).AutomationEditor,
  lazyOpts,
);
const Energy = lazyComponent(
  () => import("./Energy.tsx"),
  (m) => chunkLoaded(m).Energy,
  lazyOpts,
);
const ScriptsScenes = lazyComponent(
  () => import("./ScriptsScenes.tsx"),
  (m) => chunkLoaded(m).ScriptsScenes,
  lazyOpts,
);
const Assistant = lazyComponent(
  () => import("./Assistant.tsx"),
  (m) => chunkLoaded(m).Assistant,
  lazyOpts,
);
const Logbook = lazyComponent(
  () => import("./Logbook.tsx"),
  (m) => chunkLoaded(m).Logbook,
  lazyOpts,
);
const Integrations = lazyComponent(
  () => import("./Integrations.tsx"),
  (m) => chunkLoaded(m).Integrations,
  lazyOpts,
);
const Settings = lazyComponent(
  () => import("./Settings.tsx"),
  (m) => chunkLoaded(m).Settings,
  lazyOpts,
);
const Zigbee = lazyComponent(
  () => import("./Zigbee.tsx"),
  (m) => chunkLoaded(m).Zigbee,
  lazyOpts,
);
const Bluetooth = lazyComponent(
  () => import("./Bluetooth.tsx"),
  (m) => chunkLoaded(m).Bluetooth,
  lazyOpts,
);
const WifiSensing = lazyComponent(
  () => import("./WifiSensing.tsx"),
  (m) => chunkLoaded(m).WifiSensing,
  lazyOpts,
);
const ZwavePanel = lazyComponent(
  () => import("./ZwavePanel.tsx"),
  (m) => chunkLoaded(m).ZwavePanel,
  lazyOpts,
);
const MatterPanel = lazyComponent(
  () => import("./MatterPanel.tsx"),
  (m) => chunkLoaded(m).MatterPanel,
  lazyOpts,
);
const McpPage = lazyComponent(
  () => import("./Mcp.tsx"),
  (m) => chunkLoaded(m).McpPage,
  lazyOpts,
);
const Heating = lazyComponent(
  () => import("./Heating.tsx"),
  (m) => chunkLoaded(m).Heating,
  lazyOpts,
);
const Media = lazyComponent(
  () => import("./Media.tsx"),
  (m) => chunkLoaded(m).Media,
  lazyOpts,
);
const Developer = lazyComponent(
  () => import("./Developer.tsx"),
  (m) => chunkLoaded(m).Developer,
  lazyOpts,
);
const CalendarPage = lazyComponent(
  () => import("./Calendar.tsx"),
  (m) => chunkLoaded(m).Calendar,
  lazyOpts,
);
const MapPage = lazyComponent(
  () => import("./Map.tsx"),
  (m) => chunkLoaded(m).MapPage,
  lazyOpts,
);
const NotFound = lazyComponent(
  () => import("./NotFound.tsx"),
  (m) => chunkLoaded(m).NotFound,
  lazyOpts,
);

const path = computed(() => route().path);
/** What re-creates the page: the path, except that every `/assistant/<id>` shares one page (the assistant switches
 * conversations itself, so the URL can follow a new conversation without cutting off its reply stream). */
const mountKey = computed(() => {
  const p = path();
  return p === "/assistant" || p.startsWith("/assistant/") ? "/assistant" : p;
});

export interface Crumb {
  label: string;
  /** Hash route of a parent page; plain text without one. */
  href?: string;
}

export interface PageMeta {
  title: string;
  /** Where the page sits: its ancestors, shown in the top bar (never the page itself). */
  trail: Crumb[];
  /** The page renders its own heading (PageHeader / h1). Rule: a title is shown once: by the page when it has a
   * heading, otherwise by the top bar after the trail. */
  heading: boolean;
}

/** Called while computing `pageMeta` (reactive): labels follow the active language. */
const adv = (group: "views" | "automation" | "devices"): Crumb[] => [{ label: t("shell.nav.advanced") }, { label: t(`shell.nav.group_${group}`) }];

function page(title: string, trail: Crumb[], heading = true): PageMeta {
  return { title, trail, heading };
}

function meta(segments: string[]): PageMeta {
  const [a, b] = segments;
  switch (a) {
    case undefined:
      return page(t("shell.nav.home"), []);
    case "overview":
      return page(t("shell.nav.overview"), adv("views"), false);
    case "heating":
      return page(t("shell.nav.heating"), adv("views"), false);
    case "energy":
      return page(t("shell.nav.energy"), adv("views"));
    case "media":
      return page(t("shell.nav.media"), adv("views"));
    case "calendar":
      return page(t("dashboards.page.calendar"), adv("views"));
    case "map":
      return page(t("shell.nav.map"), adv("views"));
    case "logbook":
    case "history":
      return page(t("shell.nav.logbook"), adv("views"));
    case "automations": {
      if (b !== "edit" && b !== "new") return page(t("shell.nav.automations"), adv("automation"));
      return page(t("dashboards.page.automation_editor"), [...adv("automation"), { label: t("shell.nav.automations"), href: "#/automations" }]);
    }
    case "scripts":
      return page(t("shell.nav.scripts"), adv("automation"));
    case "blueprints":
      return page(t("shell.nav.blueprints"), adv("automation"));
    case "assistant":
      return page(t("dashboards.page.chats"), [], false);
    case "entities":
      return page(t("shell.nav.entities"), adv("devices"));
    case "integrations":
      return page(t("dashboards.page.integrations_plugins"), adv("devices"));
    case "zigbee":
      return page(t("shell.nav.zigbee"), adv("devices"));
    case "bluetooth":
      return page(t("shell.nav.bluetooth"), adv("devices"));
    case "wifi-sensing":
      return page(t("shell.nav.wifi_sensing"), adv("devices"));
    case "zwave":
    case "matter": {
      // i18n-ignore (product names)
      return page(a === "zwave" ? "Z-Wave" : "Matter", [...adv("devices"), { label: t("shell.nav.integrations"), href: "#/integrations" }]);
    }
    case "ai-mcp":
      return page(t("shell.nav.ai_mcp"), adv("devices"));
    case "developer":
      return page(t("dashboards.page.developer"), adv("devices"));
    case "settings":
      return page(t("shell.nav.settings"), []);
    default:
      return page(t("dashboards.page.not_found"), []);
  }
}

export const pageMeta = computed(() => meta(route().segments));
export const pageTitle = computed(() => pageMeta().title);

function render(p: string) {
  const segs = p.split("/").filter(Boolean).map(decodeURIComponent);
  const [a, b, c] = segs;
  switch (a) {
    case undefined:
      return <Home />;
    case "overview":
      return <Overview />;
    case "entities":
      return <Entities />;
    case "automations":
      if (b === "new") return <AutomationEditor id={null} />;
      if (b === "edit" && c) return <AutomationEditor id={c} />;
      return <Automations />;
    case "blueprints":
      return <Blueprints />;
    case "scripts":
      return <ScriptsScenes tab={b === "scenes" ? "scenes" : "scripts"} />;
    case "assistant":
      return <Assistant conversationId={b ?? null} />;
    case "energy":
      return <Energy />;
    case "heating":
      return <Heating />;
    case "logbook":
      return <Logbook tab="logbook" />;
    case "history":
      return <Logbook tab="history" />;
    case "integrations":
      return <Integrations tab={b === "plugins" ? "plugins" : "integrations"} />;
    case "zigbee":
      return <Zigbee />;
    case "bluetooth":
      return <Bluetooth />;
    case "wifi-sensing":
      return <WifiSensing />;
    case "zwave":
      return b ? <ZwavePanel entryId={b} /> : <NotFound />;
    case "matter":
      return b ? <MatterPanel entryId={b} /> : <NotFound />;
    case "settings":
      return <Settings tab={b} />;
    case "ai-mcp":
      return <McpPage />;
    case "media":
      return <Media />;
    case "developer":
      return <Developer tab={b} />;
    case "calendar":
      return <CalendarPage />;
    case "map":
      return <MapPage />;
    default:
      return <NotFound />;
  }
}

export function Pages() {
  clientEffect(() => {
    document.title = t("dashboards.page.document_title", { title: pageTitle() });
  });
  return (
    <>
      {() => {
        mountKey();
        return untrack(() => {
          const p = path();
          return (
          <ErrorBoundary
            fallback={(err, reset) =>
              isChunkLoadError(err) ? (
                <LazyLoadError error={err} />
              ) : (
                <LoadError message={t("dashboards.page.crashed", { error: String((err as Error)?.message ?? err) })} onRetry={reset} />
              )
            }
          >
            {render(p)}
          </ErrorBoundary>
          );
        });
      }}
    </>
  );
}
