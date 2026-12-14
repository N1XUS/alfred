// i18n: strict
// Settings sections (Settings page tabs and the search palette read the same list).
import { FileInput, Globe, House, KeyRound, MapPin, MapPinned, Mic, Server, ShieldCheck, Smartphone, Sparkles, Users } from "lucide";
import type { IconData } from "../../lib/icons.ts";
import { t } from "../../lib/i18n.ts";

export type SectionId =
  | "general"
  | "areas"
  | "zones"
  | "users"
  | "tokens"
  | "phones"
  | "security"
  | "assistant"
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
    get label() {
      return t("settings.group.home");
    },
    items: [
      {
        id: "general",
        get label() {
          return t("settings.section.general");
        },
        get hint() {
          return t("settings.section.general_hint");
        },
        icon: House,
        admin: true,
      },
      {
        id: "areas",
        get label() {
          return t("settings.section.areas");
        },
        get hint() {
          return t("settings.section.areas_hint");
        },
        icon: MapPinned,
        admin: true,
      },
      {
        id: "zones",
        get label() {
          return t("settings.section.zones");
        },
        get hint() {
          return t("settings.section.zones_hint");
        },
        icon: MapPin,
        admin: true,
      },
    ],
  },
  {
    get label() {
      return t("settings.group.people");
    },
    items: [
      { id: "users", get label() {
          return t("settings.section.users");
        }, get hint() {
          return t("settings.section.users_hint");
        }, icon: Users, admin: true },
      {
        id: "tokens",
        get label() {
          return t("settings.section.tokens");
        },
        get hint() {
          return t("settings.section.tokens_hint");
        },
        icon: KeyRound,
      },
      {
        id: "phones",
        get label() {
          return t("settings.section.phones");
        },
        get hint() {
          return t("settings.section.phones_hint");
        },
        icon: Smartphone,
      },
      {
        id: "security",
        get label() {
          return t("settings.section.security");
        },
        get hint() {
          return t("settings.section.security_hint");
        },
        icon: ShieldCheck,
      },
    ],
  },
  {
    get label() {
      return t("settings.group.assistant");
    },
    items: [
      // AI model (admins) and MCP apps / agent tokens (everyone): one section, was Settings › AI + the AI & MCP page.
      { id: "assistant", get label() {
          return t("settings.section.assistant");
        }, get hint() {
          return t("settings.section.assistant_hint");
        }, icon: Sparkles },
      { id: "voice", get label() {
          return t("settings.section.voice");
        }, get hint() {
          return t("settings.section.voice_hint");
        }, icon: Mic, admin: true },
    ],
  },
  {
    get label() {
      return t("settings.group.system");
    },
    items: [
      {
        id: "remote",
        get label() {
          return t("settings.section.remote");
        },
        get hint() {
          return t("settings.section.remote_hint");
        },
        icon: Globe,
        admin: true,
      },
      {
        id: "import",
        get label() {
          return t("settings.section.import");
        },
        get hint() {
          return t("settings.section.import_hint");
        },
        icon: FileInput,
        admin: true,
      },
      {
        id: "system",
        get label() {
          return t("settings.section.system");
        },
        get hint() {
          return t("settings.section.system_hint");
        },
        icon: Server,
        admin: true,
      },
    ],
  },
];
export const SECTIONS = GROUPS.flatMap((g) => g.items);

/** Sections a user sees: members, restricted users and guests get their own account only. */
export function sectionGroups(admin: boolean): typeof GROUPS {
  // Keep the getters (a spread would read the labels once, in the language of that moment).
  return GROUPS.map((g) => {
    const items = g.items.filter((i) => admin || !i.admin);
    return Object.defineProperty({ items } as (typeof GROUPS)[number], "label", { get: () => g.label, enumerable: true });
  }).filter((g) => g.items.length > 0);
}
