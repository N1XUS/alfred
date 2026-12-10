// Settings sections (Settings page tabs and the search palette read the same list).
import { FileInput, Globe, House, KeyRound, MapPinned, Mic, Server, ShieldCheck, Sparkles, Users } from "lucide";
import type { IconData } from "../../lib/icons.ts";

export type SectionId =
  | "general"
  | "areas"
  | "users"
  | "tokens"
  | "security"
  | "ai"
  | "voice"
  | "remote"
  | "import"
  | "system";
export const GROUPS: {
  label: string;
  items: { id: SectionId; label: string; hint: string; icon: IconData }[];
}[] = [
  {
    label: "Home",
    items: [
      {
        id: "general",
        label: "General",
        hint: "Name, location, units, theme",
        icon: House,
      },
      {
        id: "areas",
        label: "Areas",
        hint: "Rooms and floors",
        icon: MapPinned,
      },
    ],
  },
  {
    label: "People",
    items: [
      { id: "users", label: "Users", hint: "Who can sign in", icon: Users },
      {
        id: "tokens",
        label: "Account & tokens",
        hint: "Password, access tokens",
        icon: KeyRound,
      },
      {
        id: "security",
        label: "Security",
        hint: "Two-factor, failed sign-ins",
        icon: ShieldCheck,
      },
    ],
  },
  {
    label: "Assistant",
    items: [
      { id: "ai", label: "AI", hint: "Provider and model", icon: Sparkles },
      { id: "voice", label: "Voice", hint: "Speech in and out", icon: Mic },
    ],
  },
  {
    label: "System",
    items: [
      {
        id: "remote",
        label: "Remote access",
        hint: "Phones, HTTPS",
        icon: Globe,
      },
      {
        id: "import",
        label: "Import",
        hint: "From Home Assistant",
        icon: FileInput,
      },
      {
        id: "system",
        label: "System",
        hint: "Updates, backups, restart",
        icon: Server,
      },
    ],
  },
];
export const SECTIONS = GROUPS.flatMap((g) => g.items);
