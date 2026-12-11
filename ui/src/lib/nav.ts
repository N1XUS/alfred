// i18n: strict
// Navigation model shared by the sidebar (Shell) and the search palette: every page under "Advanced", by group.
import {
  Bluetooth,
  CalendarDays,
  ChartLine,
  Clapperboard,
  CodeXml,
  Flame,
  LayoutDashboard,
  LayoutTemplate,
  Map as MapIcon,
  Puzzle,
  RadioTower,
  ScrollText,
  Shapes,
  Sparkles,
  Wifi,
  Workflow,
  Zap,
} from "lucide";
import { discoveredCount } from "../api/discovery.ts";
import type { IconData } from "./icons.ts";
import { t } from "./i18n.ts";

export interface NavItem {
  id: string;
  label: string;
  icon: IconData;
  href: string;
  badge?: () => number;
  /** Only for the owner and admins (the hub refuses the rest anyway). */
  admin?: boolean;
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

/** A group whose `label` is translated when read. */
function group(key: string, items: NavItem[]): { label: string; items: NavItem[] } {
  return {
    items,
    get label() {
      return t(`shell.nav.group_${key}`);
    },
  };
}

/** Every legacy page: reachable, but folded under one "Advanced" entry. */
export const ADVANCED_GROUPS: { label: string; items: NavItem[] }[] = [
  group("views", [
    item("overview", { id: "overview", icon: LayoutDashboard, href: "#/overview" }),
    item("heating", { id: "heating", icon: Flame, href: "#/heating" }),
    item("energy", { id: "energy", icon: Zap, href: "#/energy" }),
    item("media", { id: "media", icon: Clapperboard, href: "#/media" }),
    item("calendar", { id: "calendar", icon: CalendarDays, href: "#/calendar" }),
    item("map", { id: "map", icon: MapIcon, href: "#/map" }),
    item("logbook", { id: "logbook", icon: ChartLine, href: "#/logbook" }),
  ]),
  group("automation", [
    item("automations", { id: "automations", icon: Workflow, href: "#/automations" }),
    item("scripts", { id: "scripts", icon: ScrollText, href: "#/scripts" }),
    item("blueprints", { id: "blueprints", icon: LayoutTemplate, href: "#/blueprints", admin: true }),
  ]),
  group("devices", [
    item("entities", { id: "entities", icon: Shapes, href: "#/entities" }),
    item("integrations", { id: "integrations", icon: Puzzle, href: "#/integrations", badge: () => discoveredCount(), admin: true }),
    item("zigbee", { id: "zigbee", icon: RadioTower, href: "#/zigbee", admin: true }),
    item("bluetooth", { id: "bluetooth", icon: Bluetooth, href: "#/bluetooth", admin: true }),
    item("wifi_sensing", { id: "wifi-sensing", icon: Wifi, href: "#/wifi-sensing", admin: true }),
    item("ai_mcp", { id: "ai-mcp", icon: Sparkles, href: "#/ai-mcp" }),
    item("developer", { id: "developer", icon: CodeXml, href: "#/developer", admin: true }),
  ]),
];
export const ADVANCED = ADVANCED_GROUPS.flatMap((g) => g.items);

/** The groups a user sees: admin-only pages hidden from members, restricted users and guests. */
export function advancedGroups(admin: boolean): { label: string; items: NavItem[] }[] {
  return ADVANCED_GROUPS.map((g) => ({
    get label() {
      return g.label;
    },
    items: g.items.filter((i) => admin || !i.admin),
  })).filter((g) => g.items.length > 0);
}
