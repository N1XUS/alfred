// i18n: strict
// App shell, Claude-desktop style: a narrow, calm, collapsible sidebar (New chat; Home, Rooms, Automations, Energy,
// Devices, Activity (lib/nav.ts); recent conversations; Settings and the account menu at the bottom); a slim top bar. Mobile: the
// sidebar is a drawer (menu button), no bottom tab bar. The home route is full-bleed (house + composer).
import { Icon } from "@rivetjs/kit/icon";
import { computed, untrack } from "@rivetjs/reactivity";
import { clientEffect, clientEvent, For, lazyComponent, Show } from "@rivetjs/runtime/dom";
import { AppLayout } from "@rivetjs/ui/app-layout";
import { Avatar } from "@rivetjs/ui/avatar";
import { Dropdown } from "@rivetjs/ui/dropdown";
import { Label } from "@rivetjs/ui/label";
import { Sidebar, useSidebar } from "@rivetjs/ui/sidebar";
import { Status } from "@rivetjs/ui/status";
import { Button } from "@rivetjs/ui/button";
import { Bell, Check, ChevronRight, ChevronsUpDown, DoorOpen, House, LogOut, MessagesSquare, Monitor, Moon, Search, Settings, SquarePen, Sun } from "lucide";
import { fmtTemp, heating } from "../api/heating.ts";
import { house, loadHouse } from "../api/house.ts";
import { areas, chatAllowed, config, displayName, isAdmin, logout, role, ROLE_LABEL } from "../api/store.ts";
import { connection } from "../api/ws.ts";
import { activeId, conversations, loadConversations, newChat } from "../lib/chat.ts";
import { chunkLoaded } from "../lib/chunks.ts";
import type { IconData } from "../lib/icons.ts";
import { addBoardMounted, addDeviceMounted } from "../lib/addDevice.ts";
import { setupMounted } from "../lib/journey.ts";
import { inboxCount, inboxMounted, openInbox, refreshNotifications } from "../lib/inbox.ts";
import { energyHasContent, HOME_VIEWS, loadEnergyContent, mainNav, navCurrent, type NavItem } from "../lib/nav.ts";
import { refreshRepairs } from "../lib/repairs.ts";
import { searchInstant, searchOpen } from "../lib/search.ts";
import { setTheme, theme, type ThemeChoice } from "../lib/theme.ts";
import { toast } from "@rivetjs/ui/toast";
import { href, navigate, route, section } from "../router.ts";
import { Pages, pageMeta } from "../pages/index.tsx";
import { lazyOptions } from "./common.tsx";
import { ConfirmHost } from "./confirm.tsx";
import { StepUpHost } from "./StepUp.tsx";
import { onHubEvent, poll } from "./live.tsx";
import { Tip } from "./Tip.tsx";
import { t } from "../lib/i18n.ts";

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
const InboxSheet = lazyComponent(
  () => import("./Inbox.tsx"),
  (m) => chunkLoaded(m).InboxSheet,
  lazyOptions(() => null, "the inbox"),
);
const AddDeviceSheet = lazyComponent(
  () => import("./AddDevice.tsx"),
  (m) => chunkLoaded(m).AddDeviceSheet,
  lazyOptions(() => null, "add device"),
);
const AddBoardSheet = lazyComponent(
  () => import("./AddBoard.tsx"),
  (m) => chunkLoaded(m).AddBoardSheet,
  lazyOptions(() => null, "add board"),
);
const SetupSheet = lazyComponent(
  () => import("./SetupSheet.tsx"),
  (m) => chunkLoaded(m).SetupSheet,
  lazyOptions(() => null, "setup"),
);
const SearchPalette = lazyComponent(
  () => import("./Search.tsx"),
  (m) => chunkLoaded(m).SearchPalette,
  lazyOptions(() => null, "search"),
);

function initials(name: string): string {
  return name
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((p) => p[0]!.toUpperCase())
    .join("");
}

/** "New chat": a fresh conversation where the user is chatting (the Chats page), else on the home screen. */
function startNewChat(): void {
  newChat();
  const onChats = section() === "assistant";
  if (onChats) navigate("/assistant", { replace: true });
  else if (section() !== "" || route().query.has("chat")) navigate("/");
  // focus after the route (and its composer) is in the DOM
  requestAnimationFrame(() => document.getElementById(onChats ? "assistant-input" : "home-composer-input")?.focus());
}

/** A recent conversation opens where the user is chatting: in the Chats page there, in the home sheet elsewhere. */
function chatHref(id: string): string {
  return href(section() === "assistant" ? `/assistant/${encodeURIComponent(id)}` : `/?chat=${encodeURIComponent(id)}`);
}

function Recents() {
  const sb = useSidebar();
  const list = computed(() => (conversations() ?? []).slice(0, 6));
  return (
    <Show when={list().length > 0}>
      <Sidebar.Group class="shell-recents">
        <Sidebar.GroupLabel>{t("shell.nav.recent_chats")}</Sidebar.GroupLabel>
        <Sidebar.Menu>
          <For each={list()} by={(c) => c.id}>
            {(c) => (
              <Sidebar.MenuItem>
                <Sidebar.MenuButton
                  href={chatHref(c().id)}
                  isCurrent={() => (section() === "" || section() === "assistant") && activeId() === c().id}
                  onPress={() => sb.setOpenMobile(false)}
                >
                  <span class="truncate" dir="auto">{c().title || t("shell.nav.untitled")}</span>
                </Sidebar.MenuButton>
              </Sidebar.MenuItem>
            )}
          </For>
          <Sidebar.MenuItem>
            <Sidebar.MenuButton
              id="shell-all-chats"
              href="#/assistant"
              isCurrent={() => section() === "assistant" && !activeId()}
              onPress={() => sb.setOpenMobile(false)}
              class="text-muted"
            >
              <Icon icon={MessagesSquare} size={14} />
              <span>{t("shell.nav.all_chats")}</span>
            </Sidebar.MenuButton>
          </Sidebar.MenuItem>
        </Sidebar.Menu>
      </Sidebar.Group>
    </Show>
  );
}

/** The house's rooms (house plan, else the registry's areas) with the felt temperature of heated ones. A room opens
 * its card on the home screen; an area without a plan lists its devices. */
function RoomsNav() {
  const sb = useSidebar();
  const rooms = computed(() => {
    const d = house()?.derived;
    const plan = house()?.plan;
    if (!d || !plan) return areas().map((a) => ({ id: a.id, name: a.name, href: href(`/entities?area=${encodeURIComponent(a.id)}`), temp: null as number | null, heating: false }));
    const level = new Map(plan.floors.map((f) => [f.id, f.level]));
    const zones = heating()?.zones ?? [];
    return [...d.rooms]
      .sort((a, b) => (level.get(a.floor_id) ?? 0) - (level.get(b.floor_id) ?? 0) || a.name.localeCompare(b.name))
      .map((r) => {
        const z = r.area_id ? zones.find((x) => x.area_id === r.area_id) : undefined;
        return { id: r.id, name: r.name, href: href(`/?room=${encodeURIComponent(r.id)}`), temp: z?.operative ?? null, heating: z?.hvac_action === "heating" };
      });
  });
  return (
    <Show when={rooms().length > 0}>
      {/* open by default for a small home; a long list starts folded so the main areas stay in view */}
      <Sidebar.MenuItem defaultExpanded={untrack(rooms).length <= 6} class="shell-rooms">
        <Sidebar.MenuTrigger id="shell-rooms" tooltip={t("shell.nav.rooms")}>
          <Icon icon={DoorOpen} size={16} />
          <span class="flex-1">{t("shell.nav.rooms")}</span>
          <Sidebar.MenuIndicator />
        </Sidebar.MenuTrigger>
        <Sidebar.MenuSub>
          <For each={rooms()} by={(r) => r.id}>
            {(r) => (
              <Sidebar.MenuSubItem>
                <Sidebar.MenuSubButton href={r().href} onPress={() => sb.setOpenMobile(false)}>
                  <span class="flex-1 truncate">{r().name}</span>
                  {r().heating && <span class="shell-heat" title={t("shell.nav.heating")} />}
                  {r().temp !== null && <span class="text-xs tabular-nums text-muted">{fmtTemp(r().temp)}</span>}
                </Sidebar.MenuSubButton>
              </Sidebar.MenuSubItem>
            )}
          </For>
        </Sidebar.MenuSub>
      </Sidebar.MenuItem>
    </Show>
  );
}

/** One leaf of the main nav (a page). */
function NavLink(props: { item: NavItem }) {
  const sb = useSidebar();
  const it = props.item;
  return (
    <Sidebar.MenuItem>
      <Sidebar.MenuButton id={`shell-nav-${it.id}`} href={it.href} tooltip={it.label} isCurrent={() => navCurrent(it, section())} onPress={() => sb.setOpenMobile(false)}>
        <Icon icon={it.icon} size={16} />
        <span class="flex-1 truncate">{it.label}</span>
        {it.badge && it.badge() > 0 && <span class="text-xs tabular-nums text-accent">{it.badge()}</span>}
      </Sidebar.MenuButton>
    </Sidebar.MenuItem>
  );
}

/** A group (Automations, Devices): a collapsible list of its pages; with one page left (members), that page's link
 * under the group's name. */
function NavGroup(props: { item: NavItem }) {
  const sb = useSidebar();
  const g = props.item;
  const items = g.items ?? [];
  if (items.length === 1) {
    const only = items[0]!;
    return <NavLink item={{ ...only, icon: g.icon, get label() { return g.label; } }} />;
  }
  const total = () => items.reduce((n, i) => n + (i.badge?.() ?? 0), 0);
  return (
    <Sidebar.MenuItem defaultExpanded={navCurrent(g, untrack(section))}>
      <Sidebar.MenuTrigger id={`shell-nav-${g.id}`} tooltip={g.label}>
        <Icon icon={g.icon} size={16} />
        <span class="flex-1">{g.label}</span>
        {total() > 0 && <span class="shell-dot" aria-label={t("shell.nav.new_count", { n: total() })} />}
        <Sidebar.MenuIndicator />
      </Sidebar.MenuTrigger>
      <Sidebar.MenuSub>
        {items.map((it) => (
          <Sidebar.MenuSubItem>
            <Sidebar.MenuSubButton href={it.href} isCurrent={() => navCurrent(it, section())} onPress={() => sb.setOpenMobile(false)}>
              <Icon icon={it.icon} size={14} />
              <span class="flex-1 truncate">{it.label}</span>
              {it.badge && it.badge() > 0 && <span class="text-xs tabular-nums text-accent">{it.badge()}</span>}
            </Sidebar.MenuSubButton>
          </Sidebar.MenuSubItem>
        ))}
      </Sidebar.MenuSub>
    </Sidebar.MenuItem>
  );
}

/** Home, Rooms, then the main areas: Automations, Energy, Devices, Activity. */
function MainNav() {
  const sb = useSidebar();
  clientEffect(() => loadEnergyContent());
  const homeCurrent = () => (section() === "" && !route().query.has("chat")) || HOME_VIEWS.some((v) => navCurrent(v, section()));
  return (
    <Sidebar.Group>
      <Sidebar.Menu>
        <Sidebar.MenuItem>
          <Sidebar.MenuButton id="shell-home" href="#/" tooltip={t("shell.nav.home")} isCurrent={homeCurrent} onPress={() => sb.setOpenMobile(false)}>
            <Icon icon={House} size={16} />
            <span>{t("shell.nav.home")}</span>
          </Sidebar.MenuButton>
        </Sidebar.MenuItem>
        <RoomsNav />
        {() => {
          const list = mainNav(isAdmin(), !!energyHasContent());
          return untrack(() => list.map((n) => (n.items ? <NavGroup item={n} /> : <NavLink item={n} />)));
        }}
      </Sidebar.Menu>
    </Sidebar.Group>
  );
}

function SettingsNav() {
  const sb = useSidebar();
  return (
    <Sidebar.Group class="mt-auto">
      <Sidebar.Menu>
        <Sidebar.MenuItem>
          <Sidebar.MenuButton id="shell-settings" href="#/settings" tooltip={t("shell.nav.settings")} isCurrent={() => section() === "settings"} onPress={() => sb.setOpenMobile(false)}>
            <Icon icon={Settings} size={16} />
            <span>{t("shell.nav.settings")}</span>
          </Sidebar.MenuButton>
        </Sidebar.MenuItem>
      </Sidebar.Menu>
    </Sidebar.Group>
  );
}

function AccountMenu() {
  const sb = useSidebar();
  // a generic / empty display name falls back to the login name, never to a placeholder
  const name = computed(() => displayName() || t("shell.account.account"));
  const status = computed(() => (connection() === "connected" ? "success" : connection() === "auth_failed" ? "danger" : "warning"));
  const statusText = computed(() =>
    connection() === "connected"
      ? t("shell.account.role_at_hub", { role: ROLE_LABEL[role()], hub: hubName() })
      : connection() === "auth_failed"
        ? t("shell.connection.signed_out")
        : t("shell.connection.reconnecting"),
  );
  const themeItem = (id: ThemeChoice, label: string, icon: IconData) => (
    <Dropdown.Item id={`theme:${id}`} textValue={t("shell.account.theme_item", { theme: label })}>
      <Icon icon={icon} size={16} />
      <Label>{label}</Label>
      {theme() === id && <Icon icon={Check} size={14} class="ms-auto text-accent" />}
    </Dropdown.Item>
  );
  return (
    <Dropdown>
      <Sidebar.MenuButton id="shell-account" size="lg" aria-label={t("shell.account.menu")} tooltip={name()} closeMobileOnAction={false}>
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
          aria-label={t("shell.account.account")}
          onAction={(key: string | number) => {
            const k = String(key);
            if (k.startsWith("theme:")) void setTheme(k.slice(6) as ThemeChoice).catch(() => toast.danger(t("settings.appearance.save_failed")));
            else if (k === "settings") {
              sb.setOpenMobile(false);
              navigate("/settings");
            } else if (k === "logout") void logout();
          }}
        >
          <Dropdown.Section aria-label={t("shell.account.theme")}>
            {themeItem("light", t("shell.account.theme_light"), Sun)}
            {themeItem("dark", t("shell.account.theme_dark"), Moon)}
            {themeItem("system", t("shell.account.theme_system"), Monitor)}
          </Dropdown.Section>
          <Dropdown.Section aria-label={t("shell.account.account")}>
            <Dropdown.Item id="settings" textValue={t("shell.nav.settings")}>
              <Icon icon={Settings} size={16} />
              <Label>{t("shell.nav.settings")}</Label>
            </Dropdown.Item>
            <Dropdown.Item id="logout" textValue={t("shell.account.sign_out")}>
              <Icon icon={LogOut} size={16} />
              <Label>{t("shell.account.sign_out")}</Label>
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
  return n && n.toLowerCase() !== "home" ? n : "Alfred"; // i18n-ignore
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
        <Show when={chatAllowed()}>
          <Sidebar.Group>
            <Sidebar.Menu>
              <Sidebar.MenuItem>
                <Sidebar.MenuButton
                  id="shell-new-chat"
                  tooltip={t("shell.nav.new_chat")}
                  onPress={() => {
                    sb.setOpenMobile(false);
                    startNewChat();
                  }}
                >
                  <Icon icon={SquarePen} size={16} />
                  <span>{t("shell.nav.new_chat")}</span>
                </Sidebar.MenuButton>
              </Sidebar.MenuItem>
            </Sidebar.Menu>
          </Sidebar.Group>
        </Show>
        <MainNav />
        {chatAllowed() && <Recents />}
        <SettingsNav />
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
        {connection() === "auth_failed" ? t("shell.connection.signed_out") : t("shell.connection.reconnecting")}
      </span>
    </Show>
  );
}

/** Where the page sits: its ancestors as a breadcrumb (second-level pages link back to their parent). The title itself
 * is shown here only when the page has no heading of its own: one title per page. */
function TopBarTitle() {
  const m = pageMeta;
  return (
    <div class="flex min-w-0 flex-1 items-center gap-1.5">
      <nav aria-label={t("shell.topbar.breadcrumb")} class="min-w-0">
        <ol class="flex min-w-0 items-center gap-1 text-sm">
          {() => {
            const cur = m();
            const crumbs = cur.heading ? cur.trail : [...cur.trail, { label: cur.title }];
            return crumbs.map((c, i) => (
              <li class={["flex min-w-0 items-center gap-1", i < crumbs.length - 2 && "hidden sm:flex"]}>
                {i > 0 && <Icon icon={ChevronRight} size={12} class="shrink-0 text-muted rtl:-scale-x-100" />}
                {c.href ? (
                  <a href={c.href} class="truncate text-muted hover:text-foreground">
                    {c.label}
                  </a>
                ) : (
                  <span class={["truncate", i === crumbs.length - 1 && !cur.heading ? "font-medium text-foreground" : "text-muted"]} aria-current={i === crumbs.length - 1 && !cur.heading ? "page" : undefined}>
                    {c.label}
                  </span>
                )}
              </li>
            ));
          }}
        </ol>
      </nav>
    </div>
  );
}

/** Search (opens the palette) and the inbox bell with its count. */
function TopBarActions() {
  return (
    <div class="flex shrink-0 items-center gap-1">
      <Tip label={t("shell.topbar.search_tip")} placement="bottom">
        <Button id="shell-search" isIconOnly size="sm" variant="ghost" aria-label={t("shell.topbar.search")} aria-keyshortcuts="Meta+K Control+K" onPress={() => {
            searchInstant.set(false);
            searchOpen.set(true);
          }}>
          <Icon icon={Search} size={16} />
        </Button>
      </Tip>
      <Tip label={t("shell.topbar.inbox")} placement="bottom">
        <Button
          id="shell-inbox"
          isIconOnly
          size="sm"
          variant="ghost"
          class="relative"
          aria-label={inboxCount() ? t("shell.topbar.inbox_count", { n: inboxCount() }) : t("shell.topbar.inbox")}
          onPress={() => openInbox("shell-inbox")}
        >
          <Icon icon={Bell} size={16} />
          {inboxCount() > 0 && <span class="shell-badge" aria-hidden="true">{inboxCount() > 99 ? "99+" : inboxCount()}</span>}
        </Button>
      </Tip>
    </div>
  );
}

export function Shell() {
  const isHome = computed(() => section() === "");
  clientEffect(() => {
    if (chatAllowed()) void loadConversations();
  });
  // Inbox sources that live outside any page: messages (push) and repairs (admins, slow poll).
  onHubEvent("persistent_notifications_updated", () => void refreshNotifications(), { refresh: true });
  poll(5 * 60_000, () => void refreshRepairs(), { immediate: true, when: isAdmin });
  // Ctrl K / ⌘K toggles search anywhere (also inside text fields: it is not a typing key).
  clientEvent(document, "keydown", (e: KeyboardEvent) => {
    if (e.key.toLowerCase() !== "k" || e.altKey || e.shiftKey || !(e.metaKey || e.ctrlKey)) return;
    e.preventDefault();
    if (!searchOpen()) searchInstant.set(true);
    searchOpen.set(!searchOpen());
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
          <Tip label={t("shell.topbar.toggle_sidebar")} placement="bottom">
            <Sidebar.Trigger id="alfred-sidebar-trigger" class="hidden md:inline-flex" />
          </Tip>
          {isHome() ? <span class="min-w-0 flex-1" /> : <TopBarTitle />}
          <ConnectionHint />
          <TopBarActions />
        </>
      )}
    >
      <div class={isHome() ? "shell-home" : "mx-auto w-full max-w-7xl px-4 pb-10 pt-4 sm:px-6 lg:px-8"}>
        <Pages />
      </div>
      <EntityDetailHost />
      <ConfirmHost />
      <StepUpHost />
      <DiscoveryLive />
      <McpConfirmations placement="auto" />
      {() => (inboxMounted() ? <InboxSheet /> : null)}
      {() => (searchOpen() ? <SearchPalette /> : null)}
      {() => (addDeviceMounted() && isAdmin() ? <AddDeviceSheet /> : null)}
      {() => (addBoardMounted() && isAdmin() ? <AddBoardSheet /> : null)}
      {() => (setupMounted() ? <SetupSheet /> : null)}
    </AppLayout>
  );
}
