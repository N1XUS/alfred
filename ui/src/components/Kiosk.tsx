// Kiosk mode (guest link with `kiosk`): the dashboard for the guest's scope and nothing else. No sidebar, no chat,
// no settings; the hash route is ignored, so a link inside a card cannot lead elsewhere. Leaving = signing out.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { lazyComponent } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { LogOut } from "lucide";
import { config, displayName, logout, user } from "../api/store.ts";
import { chunkLoaded } from "../lib/chunks.ts";
import { dateTime } from "../lib/format.ts";
import { lazyOptions, Loading } from "./common.tsx";
import { confirm, ConfirmHost } from "./confirm.tsx";

const Overview = lazyComponent(
  () => import("../pages/Overview.tsx"),
  (m) => chunkLoaded(m).Overview,
  lazyOptions(() => <Loading />, "the dashboard"),
);
const EntityDetailHost = lazyComponent(
  () => import("./EntityDetail.tsx"),
  (m) => chunkLoaded(m).EntityDetailHost,
  lazyOptions(() => null, "the entity dialog"),
);

export function Kiosk() {
  const hubName = computed(() => (config()?.location_name ?? "").trim() || "Alfred");
  const until = computed(() => user()?.session?.expires_at ?? user()?.expires_at ?? null);
  const signOut = async () => {
    const yes = await confirm({
      title: "Sign out of this screen?",
      body: "It needs the guest link again (and its PIN) to come back.",
      confirmLabel: "Sign out",
    });
    if (yes) await logout();
  };
  return (
    <div class="flex min-h-dvh flex-col bg-background">
      <header class="flex items-center gap-3 border-b border-separator px-4 py-3 sm:px-6">
        <img src="./icon.svg" alt="" class="size-8 rounded-lg" />
        <div class="min-w-0 flex-1">
          <p class="truncate font-semibold tracking-tight">{hubName()}</p>
          <p class="truncate text-xs text-muted">
            {displayName()}
            {until() ? ` · until ${dateTime(until())}` : ""}
          </p>
        </div>
        <Button size="sm" variant="ghost" onPress={() => void signOut()}>
          <Icon icon={LogOut} size={14} />
          Sign out
        </Button>
      </header>
      <main class="mx-auto w-full max-w-7xl flex-1 px-4 pb-10 pt-4 sm:px-6 lg:px-8">
        <Overview />
      </main>
      <EntityDetailHost />
      <ConfirmHost />
    </div>
  );
}
