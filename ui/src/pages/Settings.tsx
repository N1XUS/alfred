// i18n: strict
// Settings: general config, areas, users, access tokens, assistant (AI model + MCP apps), remote access, system.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, lazyComponent } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { ChevronLeft, ChevronRight } from "lucide";
import { isAdmin } from "../api/store.ts";
import { route } from "../router.ts";
import { lazyOptions, Loading, PageHeader } from "../components/common.tsx";
import { chunkLoaded } from "../lib/chunks.ts";
import { GeneralSection } from "./settings/General.tsx";
import { TokensSection } from "./settings/Tokens.tsx";
import { AdminOnly } from "./settings/AdminOnly.tsx";
import { sectionGroups, type SectionId } from "./settings/sections.ts";
import { t } from "../lib/i18n.ts";

// General (admins) and Account & tokens (everyone) open first and stay in this chunk; the other sections are their own
// chunks, fetched when picked.
const AreasSection = lazyComponent(
  () => import("./settings/Areas.tsx"),
  (m) => chunkLoaded(m).AreasSection,
  lazyOptions(() => <Loading />, "area settings"), // i18n-ignore
);

const UsersSection = lazyComponent(
  () => import("./settings/Users.tsx"),
  (m) => chunkLoaded(m).UsersSection,
  lazyOptions(() => <Loading />, "user settings"), // i18n-ignore
);

const PhonesSection = lazyComponent(
  () => import("./settings/Phones.tsx"),
  (m) => chunkLoaded(m).PhonesSection,
  lazyOptions(() => <Loading />, "phone settings"), // i18n-ignore
);

const SecuritySection = lazyComponent(
  () => import("../components/SecuritySection.tsx"),
  (m) => chunkLoaded(m).SecuritySection,
  lazyOptions(() => <Loading />, "security settings"), // i18n-ignore
);

const AssistantSection = lazyComponent(
  () => import("./settings/Assistant.tsx"),
  (m) => chunkLoaded(m).AssistantSection,
  lazyOptions(() => <Loading />, "assistant settings"), // i18n-ignore
);

const RemoteSection = lazyComponent(
  () => import("./settings/Remote.tsx"),
  (m) => chunkLoaded(m).RemoteSection,
  lazyOptions(() => <Loading />, "remote access settings"), // i18n-ignore
);

const SystemSection = lazyComponent(
  () => import("./settings/System.tsx"),
  (m) => chunkLoaded(m).SystemSection,
  lazyOptions(() => <Loading />, "system settings"), // i18n-ignore
);

const VoiceSection = lazyComponent(
  () => import("./Voice.tsx"),
  (m) => chunkLoaded(m).VoiceSection,
  lazyOptions(() => <Loading />, "voice settings"), // i18n-ignore
);

const ZonesSection = lazyComponent(
  () => import("./settings/Zones.tsx"),
  (m) => chunkLoaded(m).ZonesSection,
  lazyOptions(() => <Loading />, "zone settings"), // i18n-ignore
);

const ImportSection = lazyComponent(
  () => import("./ImportHa.tsx"),
  (m) => chunkLoaded(m).ImportSection,
  lazyOptions(() => <Loading />, "the import tool"), // i18n-ignore
);

export function Settings(props: { tab?: string }) {
  // Members, restricted users and guests see their own account only.
  const GROUPS = sectionGroups(untrack(isAdmin));
  const SECTIONS = GROUPS.flatMap((g) => g.items);
  const valid = (k?: string): k is SectionId =>
    SECTIONS.some((t) => t.id === k);
  const tab = signal<SectionId>(
    untrack(() => (valid(props.tab) ? props.tab : SECTIONS[0].id)),
  );
  // On phones, /settings without a section shows the section list; picking one drills in.
  const picked = signal(untrack(() => valid(props.tab)));
  const current = computed(
    () => SECTIONS.find((t) => t.id === tab()) ?? SECTIONS[0],
  );
  // `#/settings/<section>/<panel>` (repair fixes) opens the section and scrolls to that panel, also when the
  // section is already open.
  clientEffect(() => {
    const [, sec, panel] = route().segments;
    if (!panel || !valid(sec)) return;
    tab.set(sec);
    picked.set(true);
    let tries = 0;
    const go = () => {
      const el = document.getElementById(`settings-${panel}`);
      if (el) {
        const smooth = !matchMedia("(prefers-reduced-motion: reduce)").matches;
        el.scrollIntoView({ behavior: smooth ? "smooth" : "auto", block: "start" });
      } else if (++tries < 20) setTimeout(go, 50);
    };
    setTimeout(go, 0);
  });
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
        <PageHeader title={t("settings.title")} />
      </div>
      <div class="md:grid md:grid-cols-[13.5rem_minmax(0,1fr)] md:gap-8">
        <nav
          aria-label={t("settings.sections")}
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
                        "flex w-full items-center gap-3 px-3 py-3 text-start transition-colors md:rounded-xl md:py-2",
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
                        class="text-muted md:hidden rtl:-scale-x-100"
                      />
                    </button>
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </nav>
        <section class={["min-w-0 max-w-5xl", !picked() && "max-md:hidden"]}>
          <div class="mb-4 flex items-center gap-1 md:hidden">
            <Button
              variant="ghost"
              size="sm"
              class="-ms-2"
              onPress={() => picked.set(false)}
            >
              <Icon icon={ChevronLeft} size={18} class="rtl:-scale-x-100" />
              {t("settings.title")}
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
                case "zones":
                  return <ZonesSection />;
                case "users":
                  return <UsersSection />;
                case "tokens":
                  return <TokensSection />;
                case "phones":
                  return <PhonesSection />;
                case "security":
                  return <SecuritySection />;
                case "assistant":
                  return <AssistantSection />;
                case "remote":
                  return <RemoteSection />;
                case "voice":
                  return <VoiceSection />;
                case "import":
                  return isAdmin() ? <ImportSection /> : <AdminOnly />;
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
