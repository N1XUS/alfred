// App-wide state: auth/boot status, current user, config and registries (areas, devices, entity registry).
import { computed, signal, type Signal } from "@rivetjs/reactivity";
import { toast } from "@rivetjs/ui/toast";
import { api, errorMessage, onUnauthorized, setToken, token } from "./client.ts";
import { applyStates, entity, onAuthFailed, start as startSocket, stop as stopSocket } from "./ws.ts";
import type { Area, Config, Device, Dict, EntityEntry, I18nInfo, Role, State, User } from "./types.ts";
import { setTimeZoneSource } from "../lib/format.ts";
import { LOCALES, locale, t } from "../lib/i18n.ts";
import { applyLocale, initialLocale } from "../lib/i18nLoad.ts";
import { roleOf } from "../lib/roles.ts";
import { decodeProgress, type SetupProgress, stripProgress } from "../lib/secureSetup.ts";
import { endHubSession } from "../lib/session.ts";
import { fragmentTokenAction, takeFragmentToken } from "../lib/signInLink.ts";
import { confirm } from "../components/confirm.tsx";

export { roleOf };

type BootStatus = "loading" | "onboarding" | "login" | "guest" | "invite" | "ready" | "offline";

export const boot = signal<BootStatus>("loading");
export const bootError = signal<string>("");
/** Onboarding needs the one-time setup code the hub prints at startup. */
export const setupCodeRequired = signal(false);
/** Port of the hub's HTTPS listener while setup is pending (null: HTTPS off): the setup offers to switch to it. */
export const setupHttpsPort = signal<number | null>(null);
/** Setup progress handed over from the plain-http page (`#setup=…`), read once by the setup screen. */
export const setupResume = signal<SetupProgress | null>(null);
export const user = signal<User | null>(null);
/** Display name: a generic / empty name ("User", "Admin", "Owner") falls back to the login name. */
export const displayName = computed(() => {
  const u = user();
  const n = (u?.name ?? "").trim();
  return n && !/^(user|admin|owner)$/i.test(n) ? n : u?.username || "";
});
export const config = signal<Config | null>(null);
setTimeZoneSource(() => config()?.time_zone);
/** Built-in languages and which ones the hub offers (`GET /api/i18n`); empty until loaded. */
export const hubLocales = signal<I18nInfo["locales"]>([]);
export const areas = signal<Area[]>([]);
export const devices = signal<Device[]>([]);
export const registry = signal<EntityEntry[]>([]);

export const registryById = computed(() => {
  const m = new Map<string, EntityEntry>();
  for (const e of registry()) m.set(e.entity_id, e);
  return m;
});
export const areaById = computed(() => {
  const m = new Map<string, Area>();
  for (const a of areas()) m.set(a.id, a);
  return m;
});
const deviceById = computed(() => {
  const m = new Map<string, Device>();
  for (const d of devices()) m.set(d.id, d);
  return m;
});

/** The signed-in user's role (hubs before roles: from `is_admin`). */
export const role = computed<Role>(() => roleOf(user()));
/** Owner or admin: may change settings, integrations, users. */
export const isAdmin = computed(() => isAdminRole(role()));
export const isOwner = computed(() => role() === "owner");
/** Signed in from a guest link in kiosk mode: the dashboard only, no navigation. */
export const isKiosk = computed(() => !!user()?.session?.kiosk);
/** The assistant (chat, voice) is available to this session (guest links may turn it off). */
export const chatAllowed = computed(() => user()?.session?.chat ?? true);
/** Code of a guest link opened in this tab (`#guest=…`), waiting to be redeemed. */
export const guestCode = signal<string | null>(null);
/** Code of a member invite opened in this tab (`#invite=…`), waiting to be accepted. */
export const inviteCode = signal<string | null>(null);

export function isAdminRole(r: Role): boolean {
  return r === "owner" || r === "admin";
}

/** Role names in the active language (getters: read them while rendering). */
export const ROLE_LABEL: Record<Role, string> = {
  get owner() {
    return t("common.role.owner");
  },
  get admin() {
    return t("common.role.admin");
  },
  get member() {
    return t("common.role.member");
  },
  get restricted() {
    return t("common.role.restricted");
  },
  get guest() {
    return t("common.role.guest");
  },
};

// ---------- helpers ----------

export function domainOf(entityId: string): string {
  const i = entityId.indexOf(".");
  return i < 0 ? entityId : entityId.slice(0, i);
}

function objectIdOf(entityId: string): string {
  const i = entityId.indexOf(".");
  return i < 0 ? entityId : entityId.slice(i + 1);
}

/** Display name: registry override > friendly_name > prettified object id. */
export function entityName(entityId: string, st?: State): string {
  const reg = registryById().get(entityId);
  if (reg?.name) return reg.name;
  const s = st ?? entity(entityId)();
  const fn = s?.attributes.friendly_name;
  if (fn) return fn;
  return prettify(objectIdOf(entityId));
}

export function prettify(id: string): string {
  const s = id.replace(/_/g, " ").trim();
  return s.charAt(0).toUpperCase() + s.slice(1);
}

/** Area of an entity: its own registry area, else its device's area. */
export function entityAreaId(entityId: string): string | null {
  const reg = registryById().get(entityId);
  if (!reg) return null;
  if (reg.area_id) return reg.area_id;
  if (reg.device_id) return deviceById().get(reg.device_id)?.area_id ?? null;
  return null;
}

export function isUnavailable(st: State | undefined): boolean {
  return !st || st.state === "unavailable" || st.state === "unknown";
}

// ---------- service calls ----------

/** Call a service; failures surface as an error toast with the hub's message. Returns success. */
export async function callService(domain: string, service: string, data: Dict = {}): Promise<boolean> {
  try {
    const res = await api.callService(domain, service, data);
    applyStates(res?.changed_states ?? []);
    return true;
  } catch (err) {
    toast.danger(t("common.toast.service_failed", { service: `${domain}.${service}` }), {
      description: errorMessage(err),
      timeout: 7000,
    });
    return false;
  }
}

/** Run an async action and toast its error; returns the result or undefined.
 *  `busy`, when given, is true while the action runs. */
export async function attempt<T>(
  fn: () => Promise<T>,
  failure = t("common.status.error"),
  success?: string,
  busy?: Signal<boolean>,
): Promise<T | undefined> {
  busy?.set(true);
  try {
    const r = await fn();
    if (success) toast.success(success);
    return r;
  } catch (err) {
    toast.danger(failure, { description: errorMessage(err), timeout: 7000 });
    return undefined;
  } finally {
    busy?.set(false);
  }
}

// ---------- registries ----------

async function loadRegistries(): Promise<void> {
  const [cfg, ar, dv, en] = await Promise.allSettled([api.config(), api.areas(), api.devices(), api.entities()]);
  if (cfg.status === "fulfilled") config.set(cfg.value);
  if (ar.status === "fulfilled") areas.set(ar.value);
  if (dv.status === "fulfilled") devices.set(dv.value);
  if (en.status === "fulfilled") registry.set(en.value);
}

/** After a change that moves entities between devices (docs/replace-device.md). */
export async function refreshDevices(): Promise<void> {
  const [dv, en] = await Promise.all([api.devices(), api.entities()]);
  devices.set(dv);
  registry.set(en);
}

export async function refreshAreas(): Promise<void> {
  areas.set(await api.areas());
}

export function upsertRegistry(entry: EntityEntry): void {
  const list = registry();
  const i = list.findIndex((e) => e.entity_id === entry.entity_id);
  registry.set(i < 0 ? [...list, entry] : list.map((e, j) => (j === i ? entry : e)));
}

// ---------- boot / auth ----------

/** A `#token=` link opened while someone is signed in on this device: held until they agree to switch ([`offerLinkSignIn`]). */
let pendingLinkToken: string | null = null;

/**
 * `#token=...` from a pairing QR: strip it from the URL before anything else runs. Signed out: sign in with it. Signed in
 * already: never switch silently; the app asks "Sign in as …?" once it has started.
 */
export function consumeFragmentToken(): void {
  const found = takeFragmentToken(location.hash);
  if (!found) return;
  const action = fragmentTokenAction(token(), found.token);
  if (action === "use") setToken(found.token);
  else if (action === "ask") pendingLinkToken = found.token;
  history.replaceState(null, "", location.pathname + location.search + found.rest);
  window.dispatchEvent(new HashChangeEvent("hashchange"));
}

/** A held `#token=` link: look up whose it is, ask before switching to it, keep the current session otherwise. */
async function offerLinkSignIn(current: User): Promise<void> {
  const next = pendingLinkToken;
  pendingLinkToken = null;
  if (!next) return;
  const who = await api.meAs(next).catch(() => null);
  if (!who) return void toast.warning(t("auth.link.invalid"));
  if (who.id === current.id) return;
  const name = who.name || who.username;
  const ok = await confirm({
    title: t("auth.link.switch_title", { name }),
    body: t("auth.link.switch_body", { name, current: current.name || current.username }),
    confirmLabel: t("auth.link.switch_confirm"),
    danger: false,
  });
  if (!ok) return;
  stopSocket();
  setToken(next);
  user.set(null);
  await startApp();
}

/** `#setup=…` from the plain-http setup page switching to HTTPS: keep the progress in memory, strip it from the URL. */
export function consumeSetupProgress(): void {
  if (!/[#&]setup=/.test(location.hash)) return;
  setupResume.set(decodeProgress(location.hash, LOCALES.map((l) => l.code)));
  history.replaceState(null, "", location.pathname + location.search + stripProgress(location.hash));
  window.dispatchEvent(new HashChangeEvent("hashchange"));
}

/** `#guest=<code>` from a guest link: keep it in memory and strip it from the URL (it must not stay in history). */
export function consumeGuestCode(): void {
  const hash = location.hash;
  const m = /[#&]guest=([^&]+)/.exec(hash);
  if (!m) return;
  guestCode.set(decodeURIComponent(m[1]));
  history.replaceState(null, "", location.pathname + location.search + "#/");
  window.dispatchEvent(new HashChangeEvent("hashchange"));
}

/** `#invite=<code>` from a member invite: kept in memory and stripped from the URL, like a guest link. */
export function consumeInviteCode(): void {
  const m = /[#&]invite=([^&]+)/.exec(location.hash);
  if (!m) return;
  inviteCode.set(decodeURIComponent(m[1]));
  history.replaceState(null, "", location.pathname + location.search + "#/");
  window.dispatchEvent(new HashChangeEvent("hashchange"));
}

/** An invite link opened in a tab that already runs the app (hash change, no reload): show the accept screen. */
export function openInvite(): void {
  consumeInviteCode();
  if (!inviteCode()) return;
  // The socket belongs to whoever is signed in here; accepting signs in as someone else.
  stopSocket();
  void startApp();
}

/** Leave the invite screen (accepted, or the person cancelled): continue as a normal start. */
export function leaveInvite(): void {
  inviteCode.set(null);
}

/** Redeem the pending guest link (with its PIN, when it has one) and sign this tab in as the guest. */
export async function redeemGuest(pin?: string): Promise<void> {
  const code = guestCode();
  if (!code) return;
  const res = await api.redeemGuest(code, pin);
  guestCode.set(null);
  setToken(res.token);
  // `me` carries the session's kiosk / chat limits.
  const me = await api.me().catch(() => res.user);
  await completeAuth(res.token, me);
}

function toLogin(): void {
  stopSocket();
  setToken(null);
  user.set(null);
  if (boot() !== "onboarding" && boot() !== "guest" && boot() !== "invite") boot.set("login");
}

onUnauthorized(() => {
  if (boot() === "ready" || boot() === "loading") toast.warning(t("common.toast.session_expired"), { description: t("common.toast.sign_in_again") });
  toLogin();
});
onAuthFailed(toLogin);

/** Pre-sign-in language: this browser's last one while the hub still offers it, else the hub's pick
 *  (hub language → Accept-Language among enabled ones → en). Offline: the last one used here. */
async function startLocale(): Promise<void> {
  const info = await api.i18n().catch(() => null);
  if (info) hubLocales.set(info.locales);
  const last = initialLocale();
  const offered = info ? info.locales.some((l) => l.code === last && l.enabled) : true;
  await applyLocale(offered && last !== "en" ? last : (info?.locale ?? last));
}

/** The signed-in user's language (`me.locale`: own choice while enabled → hub → browser → en). */
export async function syncLocale(me: User | null = user()): Promise<void> {
  if (me?.locale && me.locale !== locale()) await applyLocale(me.locale);
}

/** Re-read the hub's languages (after Settings › General changes them) and re-apply the user's. */
export async function refreshLocales(): Promise<void> {
  const [info, me] = await Promise.all([api.i18n().catch(() => null), api.me().catch(() => null)]);
  if (info) hubLocales.set(info.locales);
  if (me) {
    user.set(me);
    await syncLocale(me);
  }
}

export async function startApp(): Promise<void> {
  boot.set("loading");
  bootError.set("");
  await startLocale();
  try {
    const ob = await api.onboarding();
    if (ob.needs_onboarding) {
      setupCodeRequired.set(!!ob.setup_code_required);
      setupHttpsPort.set(ob.https_port ?? null);
      boot.set("onboarding");
      return;
    }
    if (guestCode()) {
      boot.set("guest");
      return;
    }
    if (inviteCode()) {
      boot.set("invite");
      return;
    }
    if (!token()) {
      boot.set("login");
      return;
    }
    const me = await api.me();
    user.set(me);
    await syncLocale(me);
    await loadRegistries();
    startSocket();
    boot.set("ready");
    void offerLinkSignIn(me);
  } catch (err) {
    if (boot() === "login") return; // 401 handled
    bootError.set(errorMessage(err));
    boot.set("offline");
  }
}

export async function completeAuth(newToken: string, u: User): Promise<void> {
  setToken(newToken);
  user.set(u);
  // Login / onboarding answers carry the user without `locale`: ask `me` for it.
  await syncLocale(u.locale ? u : await api.me().catch(() => u));
  await loadRegistries();
  startSocket();
  boot.set("ready");
}

/** Sign out: end the session on the hub (one retry), then here in any case. When the hub could not be told, say so. */
export async function logout(): Promise<void> {
  const ended = await endHubSession(() => api.logout());
  toLogin();
  if (!ended) toast.warning(t("auth.logout.not_ended"), { description: t("auth.logout.not_ended_hint"), timeout: 12000 });
}
