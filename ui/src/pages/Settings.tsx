// Settings: general config, areas, users, access tokens, AI provider, remote access (pairing QR), system.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, lazyComponent } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { ChevronLeft, ChevronRight, FileInput, Globe, House, KeyRound, MapPinned, Mic, Server, ShieldCheck, Sparkles, Users } from "lucide";
import type { IconData } from "../lib/icons.ts";
import { user } from "../api/store.ts";
import { lazyOptions, Loading, PageHeader } from "../components/common.tsx";
import { chunkLoaded } from "../lib/chunks.ts";
import { SecuritySection } from "../components/SecuritySection.tsx";
import { GeneralSection } from "./settings/General.tsx";
import { AreasSection } from "./settings/Areas.tsx";
import { UsersSection } from "./settings/Users.tsx";
import { TokensSection } from "./settings/Tokens.tsx";
import { AiSection } from "./settings/Ai.tsx";
import { RemoteSection } from "./settings/Remote.tsx";
import { SystemSection } from "./settings/System.tsx";
import { AdminOnly } from "./settings/AdminOnly.tsx";

type SectionId =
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
const GROUPS: {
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
const SECTIONS = GROUPS.flatMap((g) => g.items);

const VoiceSection = lazyComponent(
  () => import("./Voice.tsx"),
  (m) => chunkLoaded(m).VoiceSection,
  lazyOptions(() => <Loading />, "voice settings"),
);

const ImportSection = lazyComponent(
  () => import("./ImportHa.tsx"),
  (m) => chunkLoaded(m).ImportSection,
  lazyOptions(() => <Loading />, "the import tool"),
);

export function Settings(props: { tab?: string }) {
  const valid = (k?: string): k is SectionId =>
    SECTIONS.some((t) => t.id === k);
  const tab = signal<SectionId>(
    untrack(() => (valid(props.tab) ? props.tab : "general")),
  );
  // On phones, /settings without a section shows the section list; picking one drills in.
  const picked = signal(untrack(() => valid(props.tab)));
  const current = computed(
    () => SECTIONS.find((t) => t.id === tab()) ?? SECTIONS[0],
  );
  // Keep the URL in step with the section without re-creating the page.
  clientEffect(() => {
    const target = picked() ? `#/settings/${tab()}` : "#/settings";
    if (location.hash !== target)
      history.replaceState(
        null,
        "",
        location.pathname + location.search + target,
      );
  });
  const pick = (id: SectionId) => {
    tab.set(id);
    picked.set(true);
    window.scrollTo({ top: 0 });
  };
  return (
    <div>
      <div class={{ "max-md:hidden": picked() }}>
        <PageHeader title="Settings" />
      </div>
      <div class="md:grid md:grid-cols-[13.5rem_minmax(0,1fr)] md:gap-8">
        <nav
          aria-label="Settings sections"
          class={[
            "md:sticky md:top-4 md:self-start",
            picked() && "max-md:hidden",
          ]}
        >
          {GROUPS.map((g) => (
            <div class="mb-5 md:mb-4">
              <p class="mb-1.5 px-3 text-xs font-medium uppercase tracking-wide text-muted">
                {g.label}
              </p>
              <ul class="overflow-hidden rounded-2xl bg-surface shadow-sm ring-1 ring-black/5 max-md:divide-y max-md:divide-separator md:rounded-none md:bg-transparent md:shadow-none md:ring-0 dark:ring-white/10">
                {g.items.map((t) => (
                  <li>
                    <button
                      type="button"
                      aria-current={
                        tab() === t.id && picked() ? "page" : undefined
                      }
                      class={[
                        "flex w-full items-center gap-3 px-3 py-3 text-left transition-colors md:rounded-xl md:py-2",
                        "hover:bg-default focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus",
                        tab() === t.id &&
                          "md:bg-accent-soft md:text-accent md:font-medium",
                      ]}
                      onClick={() => pick(t.id)}
                    >
                      <span class="grid size-8 shrink-0 place-items-center rounded-lg bg-accent-soft text-accent md:size-auto md:bg-transparent md:text-current">
                        <Icon icon={t.icon} size={17} />
                      </span>
                      <span class="min-w-0 flex-1">
                        <span class="block truncate text-sm">{t.label}</span>
                        <span class="block truncate text-xs text-muted md:hidden">
                          {t.hint}
                        </span>
                      </span>
                      <Icon
                        icon={ChevronRight}
                        size={16}
                        class="text-muted md:hidden"
                      />
                    </button>
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </nav>
        <section class={["min-w-0", !picked() && "max-md:hidden"]}>
          <div class="mb-4 flex items-center gap-1 md:hidden">
            <Button
              variant="ghost"
              size="sm"
              class="-ml-2"
              onPress={() => picked.set(false)}
            >
              <Icon icon={ChevronLeft} size={18} />
              Settings
            </Button>
          </div>
          <h2 class="mb-5 text-3xl font-semibold tracking-[-0.035em] md:mb-4 md:text-2xl md:tracking-tight">
            {current().label}
          </h2>
          {() => {
            const t = tab();
            return untrack(() => {
              switch (t) {
                case "areas":
                  return <AreasSection />;
                case "users":
                  return <UsersSection />;
                case "tokens":
                  return <TokensSection />;
                case "security":
                  return <SecuritySection />;
                case "ai":
                  return <AiSection />;
                case "remote":
                  return <RemoteSection />;
                case "voice":
                  return <VoiceSection />;
                case "import":
                  return user()?.is_admin ? <ImportSection /> : <AdminOnly />;
                case "system":
                  return <SystemSection />;
                default:
                  return <GeneralSection />;
              }
            });
          }}
        </section>
      </div>
    </div>
  );
}
