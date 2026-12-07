// App shell, Claude-desktop style: a narrow, calm, collapsible sidebar (New chat, Home, recent conversations, one
// collapsed "Advanced" entry holding every legacy page, account menu at the bottom); a slim top bar. Mobile: the
// sidebar is a drawer (menu button), no bottom tab bar. The home route is full-bleed (house + composer).
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { clientEffect, For, lazyComponent, Show } from "@rivetjs/runtime/dom";
import { AppLayout } from "@rivetjs/ui/app-layout";
import { Avatar } from "@rivetjs/ui/avatar";
import { Dropdown } from "@rivetjs/ui/dropdown";
import { Label } from "@rivetjs/ui/label";
import { Sidebar, useSidebar } from "@rivetjs/ui/sidebar";
import { Status } from "@rivetjs/ui/status";
import {
  Bluetooth,
  Bot,
  ChartLine,
  Check,
  ChevronsUpDown,
  Clapperboard,
  Flame,
  House,
  LayoutDashboard,
  LayoutTemplate,
  LogOut,
  Monitor,
  Moon,
  Puzzle,
  RadioTower,
  ScrollText,
  Settings,
  Shapes,
  Sparkles,
  SquarePen,
  Sun,
  Wifi,
  Wrench,
  Workflow,
  Zap,
} from "lucide";
import { heating } from "../api/heating.ts";
import { house, loadHouse } from "../api/house.ts";
import { config, displayName, logout, user } from "../api/store.ts";
import { connection } from "../api/ws.ts";
import { discoveredCount } from "../api/discovery.ts";
import { activeId, conversations, loadConversations, newChat } from "../lib/chat.ts";
import { chunkLoaded } from "../lib/chunks.ts";
import type { IconData } from "../lib/icons.ts";
import { setTheme, theme, type ThemeChoice } from "../lib/theme.ts";
import { href, navigate, route, section } from "../router.ts";
import { Pages, pageTitle } from "../pages/index.tsx";
import { lazyOptions } from "./common.tsx";
import { ConfirmHost } from "./confirm.tsx";
import { Tip } from "./Tip.tsx";

// Overlays that are not needed for first paint: their own chunks, fetched right after the shell renders.
const EntityDetailHost = lazyComponent(
  () => import("./EntityDetail.tsx"),
  (m) => chunkLoaded(m).EntityDetailHost,
  lazyOptions(() => null, "the entity dialog"),
);
const DiscoveryLive = lazyComponent(
  () => import("./DiscoveryLive.tsx"),
  (m) => chunkLoaded(m).DiscoveryLive,
  lazyOptions(() => null, "discovery"),
);
const McpConfirmations = lazyComponent(
  () => import("./McpConfirmations.tsx"),
  (m) => chunkLoaded(m).McpConfirmations,
  lazyOptions(() => null, "approvals"),
);

interface NavItem {
  id: string;
  label: string;
  icon: IconData;
  href: string;
  badge?: () => number;
}

/** Every legacy page: reachable, but folded under one "Advanced" entry. */
const ADVANCED_GROUPS: { label: string; items: NavItem[] }[] = [
  {
    label: "Views",
    items: [
      { id: "overview", label: "Dashboard", icon: LayoutDashboard, href: "#/overview" },
      { id: "heating", label: "Heating", icon: Flame, href: "#/heating" },
      { id: "energy", label: "Energy", icon: Zap, href: "#/energy" },
      { id: "media", label: "Media", icon: Clapperboard, href: "#/media" },
      { id: "logbook", label: "Logbook & History", icon: ChartLine, href: "#/logbook" },
    ],
  },
  {
    label: "Automation",
    items: [
      { id: "automations", label: "Automations", icon: Workflow, href: "#/automations" },
      { id: "scripts", label: "Scripts & Scenes", icon: ScrollText, href: "#/scripts" },
      { id: "blueprints", label: "Blueprints", icon: LayoutTemplate, href: "#/blueprints" },
      { id: "assistant", label: "Assistant", icon: Bot, href: "#/assistant" },
    ],
  },
  {
    label: "Devices",
    items: [
      { id: "entities", label: "Entities", icon: Shapes, href: "#/entities" },
      { id: "integrations", label: "Integrations", icon: Puzzle, href: "#/integrations", badge: () => discoveredCount() },
      { id: "zigbee", label: "Zigbee", icon: RadioTower, href: "#/zigbee" },
      { id: "bluetooth", label: "Bluetooth", icon: Bluetooth, href: "#/bluetooth" },
      { id: "wifi-sensing", label: "Wi-Fi sensing", icon: Wifi, href: "#/wifi-sensing" },
      { id: "ai-mcp", label: "AI & MCP", icon: Sparkles, href: "#/ai-mcp" },
    ],
  },
];
const ADVANCED = ADVANCED_GROUPS.flatMap((g) => g.items);
const ADVANCED_IDS = new Set([...ADVANCED.map((n) => n.id), "history", "zwave", "matter"]);

function isCurrent(id: string): boolean {
  const s = section();
  return id === s || (id === "logbook" && s === "history");
}

function initials(name: string): string {
  return name
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((p) => p[0]!.toUpperCase())
    .join("");
}

function startNewChat(): void {
  newChat();
  if (section() !== "" || route().query.has("chat")) navigate("/");
  // focus after the home route (and its composer) is in the DOM
  requestAnimationFrame(() => document.getElementById("home-composer-input")?.focus());
}

function Recents() {
  const sb = useSidebar();
  const list = computed(() => (conversations() ?? []).slice(0, 6));
  return (
    <Show when={list().length > 0}>
      <Sidebar.Group class="shell-recents">
        <Sidebar.GroupLabel>Recent chats</Sidebar.GroupLabel>
        <Sidebar.Menu>
          <For each={list()} by={(c) => c.id}>
            {(c) => (
              <Sidebar.MenuItem>
                <Sidebar.MenuButton
                  href={href(`/?chat=${encodeURIComponent(c().id)}`)}
                  isCurrent={() => section() === "" && activeId() === c().id}
                  onPress={() => sb.setOpenMobile(false)}
                >
                  <span class="truncate">{c().title || "Untitled"}</span>
                </Sidebar.MenuButton>
              </Sidebar.MenuItem>
            )}
          </For>
        </Sidebar.Menu>
      </Sidebar.Group>
    </Show>
  );
}

/** Rooms of the house plan with their felt temperature (heating zones): a tap opens the room on the home screen. */
function RoomsNav() {
  const sb = useSidebar();
  const rooms = computed(() => {
    const d = house()?.derived;
    const plan = house()?.plan;
    if (!d || !plan) return [];
    const level = new Map(plan.floors.map((f) => [f.id, f.level]));
    const zones = heating()?.zones ?? [];
    return [...d.rooms]
      .filter((r) => r.heated || zones.some((z) => z.area_id && z.area_id === r.area_id))
      .sort((a, b) => (level.get(a.floor_id) ?? 0) - (level.get(b.floor_id) ?? 0) || a.name.localeCompare(b.name))
      .map((r) => {
        const z = r.area_id ? zones.find((x) => x.area_id === r.area_id) : undefined;
        return { id: r.id, name: r.name, temp: z?.operative ?? null, heating: z?.hvac_action === "heating" };
      });
  });
  return (
    <Show when={rooms().length > 0}>
      <Sidebar.Group class="shell-rooms">
        <Sidebar.GroupLabel>Rooms</Sidebar.GroupLabel>
        <Sidebar.Menu>
          <For each={rooms()} by={(r) => r.id}>
            {(r) => (
              <Sidebar.MenuItem>
                <Sidebar.MenuButton href={href(`/?room=${encodeURIComponent(r().id)}`)} onPress={() => sb.setOpenMobile(false)}>
                  <span class="flex-1 truncate">{r().name}</span>
                  {r().heating && <span class="shell-heat" title="Heating" />}
                  {r().temp !== null && <span class="text-xs tabular-nums text-muted">{`${r().temp!.toFixed(1)}°`}</span>}
                </Sidebar.MenuButton>
              </Sidebar.MenuItem>
            )}
          </For>
        </Sidebar.Menu>
      </Sidebar.Group>
    </Show>
  );
}

function AdvancedNav() {
  const sb = useSidebar();
  const total = computed(() => ADVANCED.reduce((n, i) => n + (i.badge?.() ?? 0), 0));
  return (
    <Sidebar.Group class="mt-auto">
      <Sidebar.Menu>
        <Sidebar.MenuItem defaultExpanded={ADVANCED_IDS.has(section())}>
          <Sidebar.MenuTrigger id="shell-advanced" tooltip="Advanced">
            <Icon icon={Wrench} size={16} />
            <span class="flex-1">Advanced</span>
            {total() > 0 && <span class="shell-dot" aria-label={`${total()} new`} />}
            <Sidebar.MenuIndicator />
          </Sidebar.MenuTrigger>
          <Sidebar.MenuSub>
            {ADVANCED_GROUPS.map((g) => (
              <>
                <li role="presentation" class="shell-subhead">
                  {g.label}
                </li>
                {g.items.map((item) => (
                  <Sidebar.MenuSubItem>
                    <Sidebar.MenuSubButton href={item.href} isCurrent={() => isCurrent(item.id)} onPress={() => sb.setOpenMobile(false)}>
                      <Icon icon={item.icon} size={14} />
                      <span class="flex-1 truncate">{item.label}</span>
                      {item.badge && item.badge() > 0 && <span class="text-xs tabular-nums text-accent">{item.badge()}</span>}
                    </Sidebar.MenuSubButton>
                  </Sidebar.MenuSubItem>
                ))}
              </>
            ))}
          </Sidebar.MenuSub>
        </Sidebar.MenuItem>
      </Sidebar.Menu>
    </Sidebar.Group>
  );
}

function AccountMenu() {
  const sb = useSidebar();
  // a generic / empty display name falls back to the login name, never to a placeholder
  const name = computed(() => displayName() || "Account");
  const status = computed(() => (connection() === "connected" ? "success" : connection() === "auth_failed" ? "danger" : "warning"));
  const statusText = computed(() =>
    connection() === "connected" ? `${user()?.is_admin ? "Owner" : "Member"} · ${hubName()}` : connection() === "auth_failed" ? "Signed out" : "Reconnecting…",
  );
  const themeItem = (id: ThemeChoice, label: string, icon: IconData) => (
    <Dropdown.Item id={`theme:${id}`} textValue={`${label} theme`}>
      <Icon icon={icon} size={16} />
      <Label>{label}</Label>
      {theme() === id && <Icon icon={Check} size={14} class="ms-auto text-accent" />}
    </Dropdown.Item>
  );
  return (
    <Dropdown>
      <Sidebar.MenuButton id="shell-account" size="lg" aria-label="Account menu" tooltip={name()} closeMobileOnAction={false}>
        <span class="relative shrink-0">
          <Avatar size="sm" color="accent">
            <Avatar.Fallback>{initials(name())}</Avatar.Fallback>
          </Avatar>
          <Status color={status()} size="sm" class="shell-avatar-status" pulse={connection() !== "connected"} aria-hidden="true" />
        </span>
        <span class="flex min-w-0 flex-1 flex-col leading-tight">
          <span class="truncate text-sm font-medium">{name()}</span>
          <span class="truncate text-xs text-muted" role="status" aria-live="polite">
            {statusText()}
          </span>
        </span>
        <Icon icon={ChevronsUpDown} size={14} class="ms-auto text-muted" />
      </Sidebar.MenuButton>
      <Dropdown.Popover placement="top start">
        <Dropdown.Menu
          aria-label="Account"
          onAction={(key: string | number) => {
            const k = String(key);
            if (k.startsWith("theme:")) setTheme(k.slice(6) as ThemeChoice);
            else if (k === "settings") {
              sb.setOpenMobile(false);
              navigate("/settings");
            } else if (k === "logout") void logout();
          }}
        >
          <Dropdown.Section aria-label="Theme">
            {themeItem("light", "Light", Sun)}
            {themeItem("dark", "Dark", Moon)}
            {themeItem("system", "System", Monitor)}
          </Dropdown.Section>
          <Dropdown.Section aria-label="Account">
            <Dropdown.Item id="settings" textValue="Settings">
              <Icon icon={Settings} size={16} />
              <Label>Settings</Label>
            </Dropdown.Item>
            <Dropdown.Item id="logout" textValue="Sign out">
              <Icon icon={LogOut} size={16} />
              <Label>Sign out</Label>
            </Dropdown.Item>
          </Dropdown.Section>
        </Dropdown.Menu>
      </Dropdown.Popover>
    </Dropdown>
  );
}

/** The hub's home name (onboarding "location"); "Alfred" when it was left at the default. */
const hubName = computed(() => {
  const n = (config()?.location_name ?? "").trim();
  return n && n.toLowerCase() !== "home" ? n : "Alfred";
});

function AppSidebar() {
  const sb = useSidebar();
  clientEffect(() => {
    if (!house()) void loadHouse();
  });
  return (
    <Sidebar collapsible="icon" class="shell-sidebar">
      <Sidebar.Header>
        <Sidebar.Menu>
          <Sidebar.MenuItem>
            <Sidebar.MenuButton href="#/" tooltip={hubName()} class="shell-brand" size="lg" onPress={() => sb.setOpenMobile(false)}>
              <img src="./icon.svg" alt="" class="size-7 shrink-0 rounded-lg" />
              <span class="flex min-w-0 flex-col leading-tight">
                <span class="truncate font-semibold tracking-tight">{hubName()}</span>
                {hubName() !== "Alfred" && <span class="truncate text-xs text-muted">Alfred</span>}
              </span>
            </Sidebar.MenuButton>
          </Sidebar.MenuItem>
        </Sidebar.Menu>
      </Sidebar.Header>
      <Sidebar.Content>
        <Sidebar.Group>
          <Sidebar.Menu>
            <Sidebar.MenuItem>
              <Sidebar.MenuButton
                href="#/"
                tooltip="Home"
                isCurrent={() => section() === "" && !route().query.has("chat")}
                onPress={() => sb.setOpenMobile(false)}
              >
                <Icon icon={House} size={16} />
                <span>Home</span>
              </Sidebar.MenuButton>
            </Sidebar.MenuItem>
            <Sidebar.MenuItem>
              <Sidebar.MenuButton
                id="shell-new-chat"
                tooltip="New chat"
                onPress={() => {
                  sb.setOpenMobile(false);
                  startNewChat();
                }}
              >
                <Icon icon={SquarePen} size={16} />
                <span>New chat</span>
              </Sidebar.MenuButton>
            </Sidebar.MenuItem>
          </Sidebar.Menu>
        </Sidebar.Group>
        <RoomsNav />
        <Recents />
        <AdvancedNav />
      </Sidebar.Content>
      <Sidebar.Footer>
        <Sidebar.Menu>
          <Sidebar.MenuItem>
            <AccountMenu />
          </Sidebar.MenuItem>
        </Sidebar.Menu>
      </Sidebar.Footer>
      <Sidebar.Rail />
    </Sidebar>
  );
}

/** Quiet connection hint: only shown while not live. */
function ConnectionHint() {
  return (
    <Show when={connection() !== "connected" && connection() !== "idle"}>
      <span class="flex items-center gap-2 rounded-full px-2.5 py-1 text-xs text-muted" role="status" aria-live="polite">
        <Status color={connection() === "auth_failed" ? "danger" : "warning"} size="sm" pulse />
        {connection() === "auth_failed" ? "Signed out" : "Reconnecting…"}
      </span>
    </Show>
  );
}

export function Shell() {
  const isHome = computed(() => section() === "");
  clientEffect(() => {
    void loadConversations();
  });
  return (
    <AppLayout
      id="alfred"
      class="shell"
      scrollMode="content"
      sidebarDefaultSize="16rem"
      sidebar={() => <AppSidebar />}
      navbar={() => (
        <>
          <AppLayout.MenuToggle class="md:hidden" />
          <Tip label="Toggle sidebar" placement="bottom">
            <Sidebar.Trigger id="alfred-sidebar-trigger" class="hidden md:inline-flex" />
          </Tip>
          <span class={["min-w-0 flex-1 truncate text-sm font-medium", isHome() ? "invisible" : "text-foreground"]}>{isHome() ? hubName() : pageTitle()}</span>
          <ConnectionHint />
        </>
      )}
    >
      <div class={isHome() ? "shell-home" : "mx-auto w-full max-w-7xl px-4 pb-10 pt-4 sm:px-6 lg:px-8"}>
        <Pages />
      </div>
      <EntityDetailHost />
      <ConfirmHost />
      <DiscoveryLive />
      <McpConfirmations placement="auto" />
    </AppLayout>
  );
}
