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
  /** `admin`: settings only the owner and admins can change (hidden from everyone else). */
  items: { id: SectionId; label: string; hint: string; icon: IconData; admin?: boolean }[];
}[] = [
  {
    label: "Home",
    items: [
      {
        id: "general",
        label: "General",
        hint: "Name, location, units, theme",
        icon: House,
        admin: true,
      },
      {
        id: "areas",
        label: "Areas",
        hint: "Rooms and floors",
        icon: MapPinned,
        admin: true,
      },
    ],
  },
  {
    label: "People",
    items: [
      { id: "users", label: "Users", hint: "Who can sign in, roles", icon: Users, admin: true },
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
      { id: "ai", label: "AI", hint: "Provider and model", icon: Sparkles, admin: true },
      { id: "voice", label: "Voice", hint: "Speech in and out", icon: Mic, admin: true },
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
        admin: true,
      },
      {
        id: "import",
        label: "Import",
        hint: "From Home Assistant",
        icon: FileInput,
        admin: true,
      },
      {
        id: "system",
        label: "System",
        hint: "Updates, backups, restart",
        icon: Server,
        admin: true,
      },
    ],
  },
];
export const SECTIONS = GROUPS.flatMap((g) => g.items);

/** Sections a user sees: members, restricted users and guests get their own account only. */
export function sectionGroups(admin: boolean): typeof GROUPS {
  return GROUPS.map((g) => ({ ...g, items: g.items.filter((i) => admin || !i.admin) })).filter((g) => g.items.length > 0);
}
