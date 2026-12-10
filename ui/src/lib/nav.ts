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

export interface NavItem {
  id: string;
  label: string;
  icon: IconData;
  href: string;
  badge?: () => number;
  /** Only for the owner and admins (the hub refuses the rest anyway). */
  admin?: boolean;
}

/** Every legacy page: reachable, but folded under one "Advanced" entry. */
export const ADVANCED_GROUPS: { label: string; items: NavItem[] }[] = [
  {
    label: "Views",
    items: [
      { id: "overview", label: "Dashboard", icon: LayoutDashboard, href: "#/overview" },
      { id: "heating", label: "Heating", icon: Flame, href: "#/heating" },
      { id: "energy", label: "Energy", icon: Zap, href: "#/energy" },
      { id: "media", label: "Media", icon: Clapperboard, href: "#/media" },
      { id: "calendar", label: "Calendar", icon: CalendarDays, href: "#/calendar" },
      { id: "logbook", label: "Logbook & history", icon: ChartLine, href: "#/logbook" },
    ],
  },
  {
    label: "Automation",
    items: [
      { id: "automations", label: "Automations", icon: Workflow, href: "#/automations" },
      { id: "scripts", label: "Scripts & scenes", icon: ScrollText, href: "#/scripts" },
      { id: "blueprints", label: "Blueprints", icon: LayoutTemplate, href: "#/blueprints", admin: true },
    ],
  },
  {
    label: "Devices",
    items: [
      { id: "entities", label: "Entities", icon: Shapes, href: "#/entities" },
      { id: "integrations", label: "Integrations", icon: Puzzle, href: "#/integrations", badge: () => discoveredCount(), admin: true },
      { id: "zigbee", label: "Zigbee", icon: RadioTower, href: "#/zigbee", admin: true },
      { id: "bluetooth", label: "Bluetooth", icon: Bluetooth, href: "#/bluetooth", admin: true },
      { id: "wifi-sensing", label: "Wi-Fi sensing", icon: Wifi, href: "#/wifi-sensing", admin: true },
      { id: "ai-mcp", label: "AI & MCP", icon: Sparkles, href: "#/ai-mcp" },
      { id: "developer", label: "Developer tools", icon: CodeXml, href: "#/developer", admin: true },
    ],
  },
];
export const ADVANCED = ADVANCED_GROUPS.flatMap((g) => g.items);

/** The groups a user sees: admin-only pages hidden from members, restricted users and guests. */
export function advancedGroups(admin: boolean): { label: string; items: NavItem[] }[] {
  return ADVANCED_GROUPS.map((g) => ({ ...g, items: g.items.filter((i) => admin || !i.admin) })).filter((g) => g.items.length > 0);
}
