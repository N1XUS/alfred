// Navigation model shared by the sidebar (Shell) and the search palette: every page under "Advanced", by group.
import {
  Bluetooth,
  Bot,
  ChartLine,
  Clapperboard,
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
export const ADVANCED = ADVANCED_GROUPS.flatMap((g) => g.items);
