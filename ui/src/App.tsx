// Root: boot status decides between splash, onboarding, login, offline and the app shell.
import { computed, untrack } from "@rivetjs/reactivity";
import { Spinner } from "@rivetjs/ui/spinner";
import { Toast } from "@rivetjs/ui/toast";
import { boot, isKiosk } from "./api/store.ts";
import { Shell } from "./components/Shell.tsx";
import { lazyComponent } from "@rivetjs/runtime/dom";
import { lazyOptions } from "./components/common.tsx";
import { chunkLoaded } from "./lib/chunks.ts";
import { section } from "./router.ts";

// Signed-out / one-off screens are their own chunks: a signed-in start loads only the shell.
const authOpts = lazyOptions(() => <Splash />, "this screen");
const Login = lazyComponent(
  () => import("./pages/Auth.tsx"),
  (m) => chunkLoaded(m).Login,
  authOpts,
);
const Onboarding = lazyComponent(
  () => import("./pages/Auth.tsx"),
  (m) => chunkLoaded(m).Onboarding,
  authOpts,
);
const Offline = lazyComponent(
  () => import("./pages/Auth.tsx"),
  (m) => chunkLoaded(m).Offline,
  authOpts,
);
const GuestRedeem = lazyComponent(
  () => import("./pages/Auth.tsx"),
  (m) => chunkLoaded(m).GuestRedeem,
  authOpts,
);
const InviteAccept = lazyComponent(
  () => import("./pages/InviteAccept.tsx"),
  (m) => chunkLoaded(m).InviteAccept,
  authOpts,
);
const Kiosk = lazyComponent(
  () => import("./components/Kiosk.tsx"),
  (m) => chunkLoaded(m).Kiosk,
  authOpts,
);
const OAuthConsent = lazyComponent(
  () => import("./pages/OAuthConsent.tsx"),
  (m) => chunkLoaded(m).OAuthConsent,
  authOpts,
);

// `#/oauth?request=<id>`: MCP OAuth consent, full-screen instead of the shell (login gates it like any page).
const isOAuth = computed(() => section() === "oauth");
function Ready() {
  // Kiosk sessions (guest links) get the dashboard only, whatever the URL says.
  return <>{() => (isKiosk() ? untrack(() => <Kiosk />) : isOAuth() ? untrack(() => <OAuthConsent />) : untrack(() => <Shell />))}</>;
}

function Splash() {
  return (
    <div class="flex min-h-dvh flex-col items-center justify-center gap-4 bg-background">
      <img src="./icon.svg" alt="" class="size-14 animate-pulse rounded-2xl" />
      <Spinner size="sm" />
    </div>
  );
}

export function App() {
  return (
    <>
      <Toast.Provider placement="bottom end" />
      {() => {
        const status = boot();
        return untrack(() => {
          switch (status) {
            case "ready":
              return <Ready />;
            case "login":
              return <Login />;
            case "guest":
              return <GuestRedeem />;
            case "invite":
              return <InviteAccept />;
            case "onboarding":
              return <Onboarding />;
            case "offline":
              return <Offline />;
            default:
              return <Splash />;
          }
        });
      }}
    </>
  );
}
