// Page switch for the hash router. A page is re-created when the route path changes (not on query changes).
import { computed, untrack } from "@rivetjs/reactivity";
import { clientEffect, ErrorBoundary, lazyComponent } from "@rivetjs/runtime/dom";
import { route } from "../router.ts";
import { LazyLoadError, lazyOptions, LoadError, Loading } from "../components/common.tsx";
import { chunkLoaded, isChunkLoadError } from "../lib/chunks.ts";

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

const adv = (group: string): Crumb[] => [{ label: "Advanced" }, { label: group }];

function page(title: string, trail: Crumb[], heading = true): PageMeta {
  return { title, trail, heading };
}

function meta(segments: string[]): PageMeta {
  const [a, b] = segments;
  switch (a) {
    case undefined:
      return page("Home", []);
    case "overview":
      return page("Dashboard", adv("Views"), false);
    case "heating":
      return page("Heating", adv("Views"), false);
    case "energy":
      return page("Energy", adv("Views"));
    case "media":
      return page("Media", adv("Views"));
    case "calendar":
      return page("Calendar", adv("Views"));
    case "logbook":
    case "history":
      return page("Logbook & history", adv("Views"));
    case "automations": {
      if (b !== "edit" && b !== "new") return page("Automations", adv("Automation"));
      return page("Automation editor", [...adv("Automation"), { label: "Automations", href: "#/automations" }]);
    }
    case "scripts":
      return page("Scripts & scenes", adv("Automation"));
    case "blueprints":
      return page("Blueprints", adv("Automation"));
    case "assistant":
      return page("Chats", [], false);
    case "entities":
      return page("Entities", adv("Devices"));
    case "integrations":
      return page("Integrations & Plugins", adv("Devices"));
    case "zigbee":
      return page("Zigbee", adv("Devices"));
    case "bluetooth":
      return page("Bluetooth", adv("Devices"));
    case "wifi-sensing":
      return page("Wi-Fi sensing", adv("Devices"));
    case "zwave":
    case "matter": {
      return page(a === "zwave" ? "Z-Wave" : "Matter", [...adv("Devices"), { label: "Integrations", href: "#/integrations" }]);
    }
    case "ai-mcp":
      return page("AI & MCP", adv("Devices"));
    case "developer":
      return page("Developer tools", adv("Devices"));
    case "settings":
      return page("Settings", []);
    default:
      return page("Not found", []);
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
    default:
      return <NotFound />;
  }
}

export function Pages() {
  clientEffect(() => {
    document.title = `${pageTitle()} · Alfred`;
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
                <LoadError message={`This page crashed: ${String((err as Error)?.message ?? err)}`} onRetry={reset} />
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
