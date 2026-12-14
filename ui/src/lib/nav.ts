// i18n: strict
// Navigation model shared by the sidebar (Shell), the Home views menu, the top-bar crumbs and the search palette.
//   Home (house)            + views: Dashboard, Heating, Media, Calendar, Map (Home's menu; crumbs "Home ›")
//   Rooms                   (sidebar list of the house's rooms)
//   Automations ▸           Automations, Scripts & scenes, Blueprints
//   Energy                  (only once energy has something to show)
//   Devices ▸               Integrations, Entities, Zigbee, Bluetooth, Wi-Fi sensing, Developer tools
//   Activity                Logbook + History tabs
//   Settings                (Shell; sections in pages/settings/sections.ts)
// Old URLs (#/history, #/ai-mcp, #/settings/ai) are redirected by lib/routes.ts.
import {
  Bluetooth,
  CalendarDays,
  ChartLine,
  Clapperboard,
  CodeXml,
  Cpu,
  Flame,
  LayoutDashboard,
  LayoutTemplate,
  Map as MapIcon,
  Puzzle,
  RadioTower,
  ScrollText,
  Shapes,
  Wifi,
  Workflow,
  Zap,
} from "lucide";
import { signal } from "@rivetjs/reactivity";
import { api } from "../api/client.ts";
import { discoveredCount } from "../api/discovery.ts";
import { ENERGY_KEYS } from "../api/types.ts";
import type { IconData } from "./icons.ts";
import { t } from "./i18n.ts";
import { visibleNav } from "./routes.ts";

export interface NavItem {
  id: string;
  label: string;
  icon: IconData;
  /** Group entries (Automations, Devices) have no page of their own: no href, `items` instead. */
  href?: string;
  badge?: () => number;
  /** Only for the owner and admins (the hub refuses the rest anyway). */
  admin?: boolean;
  /** First path segments that also count as this page (the sidebar marks it current). */
  also?: string[];
  items?: NavItem[];
}

/** A nav item whose `label` is translated when read (`shell.nav.<key>`): read it while rendering. */
function item(key: string, i: Omit<NavItem, "label">): NavItem {
  return {
    ...i,
    get label() {
      return t(`shell.nav.${key}`);
    },
  };
}

/** Views of the home beside the house: Home's views menu, crumbs "Home ›". */
export const HOME_VIEWS: NavItem[] = [
  item("overview", { id: "overview", icon: LayoutDashboard, href: "#/overview" }),
  item("heating", { id: "heating", icon: Flame, href: "#/heating" }),
  item("media", { id: "media", icon: Clapperboard, href: "#/media" }),
  item("calendar", { id: "calendar", icon: CalendarDays, href: "#/calendar" }),
  item("map", { id: "map", icon: MapIcon, href: "#/map" }),
];

export const ENERGY = item("energy", { id: "energy", icon: Zap, href: "#/energy" });

/** Top-level entries between Home / Rooms and Settings (the Shell adds those). */
export const MAIN_NAV: NavItem[] = [
  item("automations", {
    id: "automations-group",
    icon: Workflow,
    items: [
      item("automations", { id: "automations", icon: Workflow, href: "#/automations" }),
      item("scripts", { id: "scripts", icon: ScrollText, href: "#/scripts" }),
      item("blueprints", { id: "blueprints", icon: LayoutTemplate, href: "#/blueprints", admin: true }),
    ],
  }),
  ENERGY,
  item("group_devices", {
    id: "devices-group",
    icon: Cpu,
    items: [
      item("integrations", { id: "integrations", icon: Puzzle, href: "#/integrations", badge: () => discoveredCount(), admin: true, also: ["zwave", "matter"] }),
      item("entities", { id: "entities", icon: Shapes, href: "#/entities" }),
      item("zigbee", { id: "zigbee", icon: RadioTower, href: "#/zigbee", admin: true }),
      item("bluetooth", { id: "bluetooth", icon: Bluetooth, href: "#/bluetooth", admin: true }),
      item("wifi_sensing", { id: "wifi-sensing", icon: Wifi, href: "#/wifi-sensing", admin: true }),
      item("developer", { id: "developer", icon: CodeXml, href: "#/developer", admin: true }),
    ],
  }),
  item("activity", { id: "logbook", icon: ChartLine, href: "#/logbook", also: ["history"] }),
];

/** Energy has something to show (any meter picked): null until known. Loaded once by the shell. */
export const energyHasContent = signal<boolean | null>(null);
let energyAsked = false;

export function loadEnergyContent(force = false): void {
  if (energyAsked && !force) return;
  energyAsked = true;
  api.energyConfig().then(
    (c) => energyHasContent.set([...ENERGY_KEYS, "devices" as const].some((k) => (c[k] ?? []).length > 0)),
    () => energyHasContent.set(false), // restricted users (no whole-home access) or an older hub
  );
}

/** The sidebar entries one user sees. Energy only once it has content (or while it is open). */
export function mainNav(admin: boolean, energy: boolean): NavItem[] {
  return visibleNav(MAIN_NAV, admin).filter((n) => n !== ENERGY || energy);
}

/** Home's views menu: the views, plus Energy for admins while it is not in the sidebar yet (where to set it up). */
export function homeViews(admin: boolean, energy: boolean): NavItem[] {
  return admin && !energy ? [...HOME_VIEWS, ENERGY] : HOME_VIEWS;
}

/** Every page a user may open, by group, for the search palette (Energy always: search is where it is found). */
export function pageGroups(admin: boolean): { label: string; items: NavItem[] }[] {
  const groups: { label: string; items: NavItem[] }[] = [
    {
      get label() {
        return t("shell.nav.home");
      },
      items: HOME_VIEWS,
    },
  ];
  for (const n of visibleNav(MAIN_NAV, admin)) {
    if (n.items) {
      const g = n;
      groups.push({
        get label() {
          return g.label;
        },
        items: g.items!,
      });
    } else groups.push({ label: "", items: [n] });
  }
  return groups;
}

/** Is `n` (or one of its children) the page at first path segment `s`? */
export function navCurrent(n: NavItem, s: string): boolean {
  if (n.items) return n.items.some((c) => navCurrent(c, s));
  return n.href === `#/${s}` || (n.also?.includes(s) ?? false);
}
