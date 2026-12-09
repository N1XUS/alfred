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

export const pageTitle = computed(() => {
  const [a, b] = route().segments;
  switch (a) {
    case undefined:
      return "Home";
    case "overview":
      return "Dashboard";
    case "entities":
      return "Entities";
    case "automations":
      return b === "edit" || b === "new" ? "Automation editor" : "Automations";
    case "blueprints":
      return "Blueprints";
    case "scripts":
      return "Scripts & Scenes";
    case "assistant":
      return "Assistant";
    case "energy":
      return "Energy";
    case "heating":
      return "Heating";
    case "logbook":
    case "history":
      return "Logbook & History";
    case "integrations":
      return "Integrations & Plugins";
    case "zigbee":
      return "Zigbee";
    case "bluetooth":
      return "Bluetooth";
    case "wifi-sensing":
      return "Wi-Fi sensing";
    case "zwave":
      return "Z-Wave";
    case "matter":
      return "Matter";
    case "settings":
      return "Settings";
    case "ai-mcp":
      return "AI & MCP";
    default:
      return "Not found";
  }
});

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
