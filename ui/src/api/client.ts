// Typed REST client. Every path is relative (`api/...`), so the UI works at `/` and behind the relay at `/h/<hub_id>/`.
import { signal } from "@rivetjs/reactivity";
import { hubText, type HubI18n } from "../lib/i18n.ts";
import type { Appearance } from "../lib/appearance.ts";
import type { TemplateHelpEntry } from "../lib/templateEditor.ts";
import type {
  TerminalStatus,
  ThemesInfo,
  BackupConfigPatch,
  I18nInfo,
  BackupsOverview,
  RepairsReport,
  EnergyConfig,
  EnergyPeriod,
  EnergySummary,
  PluginRegistryResponse,
  StatMeta,
  StatGranularity,
  StatisticsResponse,
  HaImportRequest,
  HaImportResult,
  AiAutomationDraft,
  AiConfig,
  AiModel,
  AiPreview,
  AiUsage,
  TlsStatus,
  UpdateStatus,
  Area,
  ZoneCfg,
  GeoPlace,
  AuthResponse,
  BlockedLogin,
  MfaChallenge,
  MfaStatus,
  TrustedNetworks,
  Automation,
  Blueprint,
  BlueprintDomain,
  BlueprintImportRequest,
  BlueprintImportResult,
  BlueprintSummary,
  BlueprintValidation,
  Config,
  ConfigEntry,
  Conversation,
  ConversationSummary,
  CreatedToken,
  Dashboard,
  DashboardResources,
  Device,
  DeviceRelated,
  DeviceAutomations,
  Dict,
  EntityEntry,
  EntityPatch,
  Health,
  HistoryResponse,
  Insight,
  Integration,
  LogbookEntry,
  OnboardingRequest,
  OnboardingStatus,
  PairResponse,
  Plugin,
  PluginLogLine,
  RemoteStatus,
  CloudflareStatus,
  CloudflareTestResult,
  Scene,
  Script,
  ServiceCallResult,
  ServiceDesc,
  State,
  SystemInfo,
  TokenInfo,
  Trace,
  Role,
  Scope,
  User,
  GuestLink,
  Invite,
  InviteInfo,
  NewGuestLink,
  ViewAs,
  AccessLogPage,
  AccessLogQuery,
  NewTempGrant,
  SecuritySettings,
  StepUpChallenge,
  StepUpStatus,
  TempGrant,
  CalendarInfo,
  ResetPlan,
  ResetRequest,
  ResetStarted,
} from "./types.ts";

const TOKEN_KEY = "alfred.token";

/** Current access token (session or long-lived). Persisted in localStorage. */
export const token = signal<string | null>(readStoredToken());

function readStoredToken(): string | null {
  try {
    return localStorage.getItem(TOKEN_KEY);
  } catch {
    return null;
  }
}

export function setToken(value: string | null): void {
  token.set(value);
  try {
    if (value) localStorage.setItem(TOKEN_KEY, value);
    else localStorage.removeItem(TOKEN_KEY);
  } catch {
    /* storage unavailable (private mode): keep the token in memory only */
  }
}

/** Raised for every non-2xx response; `message` is the hub's error text when it sent one. */
class ApiError extends Error {
  constructor(
    message: string,
    readonly status: number,
    readonly code?: string,
    /** The parsed error body (extra fields such as a raw dashboard error's `path` / `line`). */
    readonly body?: Record<string, unknown>,
  ) {
    super(message);
    this.name = "ApiError";
  }
}

/** Called once on any 401 from an authenticated call (the app shows the login screen). */
let unauthorizedHandler: (() => void) | null = null;
export function onUnauthorized(fn: () => void): void {
  unauthorizedHandler = fn;
}

/**
 * Asked when the hub answers 401 `step_up_required` (unlock / disarm / open from away): the app shows the password /
 * code dialog and resolves true once the hub accepted it, false when the user cancelled. Not a sign-out.
 */
let stepUpHandler: ((challenge: StepUpChallenge) => Promise<boolean>) | null = null;
export function onStepUp(fn: (challenge: StepUpChallenge) => Promise<boolean>): void {
  stepUpHandler = fn;
}

/** The step-up challenge of a 401 response, or null for an ordinary 401 (expired session). */
async function stepUpChallenge(res: Response): Promise<StepUpChallenge | null> {
  try {
    const body = (await res.clone().json()) as { code?: string; step_up?: StepUpChallenge };
    return body.code === "step_up_required" ? (body.step_up ?? { action: "", window_minutes: 5, methods: ["password"] }) : null;
  } catch {
    return null;
  }
}

interface RequestOptions {
  method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  body?: unknown;
  /** false for the unauthenticated endpoints (onboarding, login, health). */
  auth?: boolean;
  /** Send this token instead (with `auth: false`: a 401 does not sign the current session out). */
  bearer?: string;
  signal?: AbortSignal;
  query?: Record<string, string | undefined>;
  /** Internal: already retried once after a step-up. */
  steppedUp?: boolean;
}

function apiUrl(path: string, query?: Record<string, string | undefined>): string {
  let url = "api/" + path.replace(/^\/+/, "");
  if (query) {
    const params = new URLSearchParams();
    for (const [k, v] of Object.entries(query)) if (v !== undefined && v !== "") params.set(k, v);
    const qs = params.toString();
    if (qs) url += "?" + qs;
  }
  return url;
}

function authHeaders(): Record<string, string> {
  const t = token();
  return t ? { Authorization: `Bearer ${t}` } : {};
}

async function errorFromResponse(res: Response): Promise<ApiError> {
  let message = `${res.status} ${res.statusText || "Request failed"}`;
  let code: string | undefined;
  let parsed: Record<string, unknown> | undefined;
  try {
    const text = await res.text();
    if (text) {
      try {
        const body = JSON.parse(text) as {
          message?: string;
          error?: string | { message?: string; code?: string };
          code?: string;
          i18n?: HubI18n;
        };
        if (body && typeof body === "object") parsed = body as Record<string, unknown>;
        if (typeof body.error === "object" && body.error) {
          message = body.error.message ?? message;
          code = body.error.code;
        } else {
          message = body.message ?? (typeof body.error === "string" ? body.error : message);
          code = body.code;
        }
        // Hub message key next to the English text: show it in the reader's language.
        if (body.i18n && typeof body.message === "string") message = hubText(body, "message");
      } catch {
        message = text.slice(0, 300);
      }
    }
  } catch {
    /* body unreadable */
  }
  return new ApiError(message, res.status, code, parsed);
}

/** Low-level fetch with auth header + 401 handling; returns the Response (for streams / blobs). */
export async function rawRequest(path: string, opts: RequestOptions = {}): Promise<Response> {
  const auth = opts.auth ?? true;
  const headers: Record<string, string> = {
    Accept: "application/json",
    ...(auth ? authHeaders() : {}),
    ...(opts.bearer ? { Authorization: `Bearer ${opts.bearer}` } : {}),
  };
  let body: BodyInit | undefined;
  if (opts.body !== undefined) {
    headers["Content-Type"] = "application/json";
    body = JSON.stringify(opts.body);
  }
  let res: Response;
  try {
    res = await fetch(apiUrl(path, opts.query), {
      method: opts.method ?? "GET",
      headers,
      body,
      signal: opts.signal,
    });
  } catch (err) {
    if ((err as Error).name === "AbortError") throw err;
    throw new ApiError("Cannot reach the hub. Check your connection.", 0, "network");
  }
  if (res.status === 401 && auth) {
    const challenge = await stepUpChallenge(res);
    if (challenge) {
      // Confirm it's them, then retry once; cancelling leaves the session signed in.
      if (!opts.steppedUp && stepUpHandler && (await stepUpHandler(challenge))) return rawRequest(path, { ...opts, steppedUp: true });
      throw await errorFromResponse(res);
    }
    unauthorizedHandler?.();
    throw await errorFromResponse(res);
  }
  if (!res.ok) throw await errorFromResponse(res);
  return res;
}

export async function request<T>(path: string, opts: RequestOptions = {}): Promise<T> {
  const res = await rawRequest(path, opts);
  if (res.status === 204) return {} as T;
  const text = await res.text();
  return (text ? JSON.parse(text) : {}) as T;
}

/** The terminal's WebSocket (no secrets in the address: they go in the first message). */
export function terminalUrl(): string {
  const url = new URL(apiUrl("terminal/ws"), location.href);
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  url.hash = "";
  url.search = "";
  return url.toString();
}

const enc = encodeURIComponent;

/** The typed API surface, one method per endpoint of docs/api.md. */
export const api = {
  // auth / onboarding
  /** Signed in: also version and uptime. */
  health: () => request<Health>("health", { auth: false, bearer: token() ?? undefined }),
  onboarding: () => request<OnboardingStatus>("onboarding", { auth: false }),
  onboard: (body: OnboardingRequest) => request<AuthResponse>("onboarding", { method: "POST", body, auth: false }),
  login: (username: string, password: string) =>
    request<AuthResponse | MfaChallenge>("auth/login", {
      method: "POST",
      body: { username, password },
      auth: false,
    }),
  /** Second sign-in step: authenticator code or a recovery code. */
  loginMfa: (mfa_token: string, code: string) => request<AuthResponse>("auth/login/mfa", { method: "POST", body: { mfa_token, code }, auth: false }),
  mfaStatus: () => request<MfaStatus>("auth/mfa"),
  mfaSetup: () => request<{ secret: string; uri: string }>("auth/mfa/setup", { method: "POST" }),
  mfaEnable: (code: string) => request<{ recovery_codes: string[] }>("auth/mfa/enable", { method: "POST", body: { code } }),
  mfaRecoveryCodes: (code: string) => request<{ recovery_codes: string[] }>("auth/mfa/recovery_codes", { method: "POST", body: { code } }),
  mfaDisable: (password: string) => request<Dict>("auth/mfa", { method: "DELETE", body: { password } }),
  resetUserMfa: (id: string) => request<Dict>(`users/${enc(id)}/mfa`, { method: "DELETE" }),
  trustedNetworks: () => request<TrustedNetworks>("auth/trusted_networks"),
  setTrustedNetworks: (networks: string[]) => request<TrustedNetworks>("auth/trusted_networks", { method: "PUT", body: { networks } }),
  blockedLogins: () => request<BlockedLogin[]>("auth/blocked"),
  unblockLogin: (key: string) => request<{ cleared: number }>(`auth/blocked/${enc(key)}`, { method: "DELETE" }),
  logout: () => request<Dict>("auth/logout", { method: "POST" }),
  me: () => request<User>("auth/me"),
  /** Who a token belongs to (a `#token=` link), without touching the current session. */
  meAs: (bearer: string) => request<User>("auth/me", { auth: false, bearer }),
  /** Own preferences: `language`, `appearance` (absent = unchanged, null = follow the hub). */
  patchMe: (body: { language?: string | null; appearance?: Appearance | null }) => request<User>("auth/me", { method: "PATCH", body }),
  /** Themes (built-in + custom) and the hub default. */
  themes: () => request<ThemesInfo>("themes"),
  /** Admin: the hub default theme / accent / mode. */
  setThemeDefault: (body: Appearance) => request<ThemesInfo>("themes/default", { method: "PUT", body }),
  /** Admin: replace the custom themes (`name → {light, dark}`); a 400 lists every problem, one per line. */
  setCustomThemes: (body: ThemesInfo["custom"]) => request<ThemesInfo>("themes/custom", { method: "PUT", body }),
  /** Public: start language + built-in languages (which are enabled). */
  i18n: () => request<I18nInfo>("i18n", { auth: false }),
  tokens: () => request<TokenInfo[]>("auth/tokens"),
  createToken: (name: string) => request<CreatedToken>("auth/tokens", { method: "POST", body: { name } }),
  /** Revoke every other session and long-lived token of the current user. */
  revokeAllTokens: () => request<Dict>("auth/revoke_all", { method: "POST" }),
  deleteToken: (id: string) => request<Dict>(`auth/tokens/${enc(id)}`, { method: "DELETE" }),
  users: () => request<User[]>("users"),
  createUser: (body: { username: string; password: string; name: string; role: Role; scope?: Scope; expires_at?: string }) => request<User>("users", { method: "POST", body }),
  updateUser: (id: string, body: { name?: string; role?: Role; password?: string; scope?: Scope; expires_at?: string | null; local_only?: boolean; language?: string | null }) =>
    request<User>(`users/${enc(id)}`, { method: "PUT", body }),
  viewAs: (id: string) => request<ViewAs>(`users/${enc(id)}/view_as`),
  guestLinks: () => request<GuestLink[]>("guest_links"),
  createGuestLink: (body: NewGuestLink) => request<{ code: string; link: GuestLink; user: User | null }>("guest_links", { method: "POST", body }),
  revokeGuestLink: (id: string) => request<Dict>(`guest_links/${enc(id)}`, { method: "DELETE" }),
  /** Unauthenticated: a 401 here means a wrong / missing PIN or a dead link, not an expired session. */
  redeemGuest: (code: string, pin?: string) =>
    request<{ token: string; user: User; link: { name: string; expires_at: string; kiosk: boolean; chat: boolean } }>("guest/redeem", { method: "POST", body: { code, pin }, auth: false }),
  /** Admin: open member invites. */
  invites: () => request<Invite[]>("invites"),
  /** Admin: a single-use invite link (`url`: the hub's remote address or this page's origin; null → build it here). */
  createInvite: (body: { role: Role; name?: string; days?: number }) => request<{ code: string; url: string | null; invite: Invite }>("invites", { method: "POST", body }),
  revokeInvite: (id: string) => request<Dict>(`invites/${enc(id)}`, { method: "DELETE" }),
  /** Unauthenticated: what an invite code is for (404: unknown / used / expired / revoked; 429: too many tries). */
  checkInvite: (code: string) => request<InviteInfo>("invites/check", { method: "POST", body: { code }, auth: false }),
  acceptInvite: (body: { code: string; username: string; password: string; language?: string }) =>
    request<AuthResponse>("invites/accept", { method: "POST", body, auth: false }),
  /** Unauthenticated, before onboarding only: restore an archive; the hub restarts into it. */
  restoreBeforeOnboarding: async (file: Blob, password?: string, setupCode?: string): Promise<void> => {
    const headers: Record<string, string> = { Accept: "application/json", "Content-Type": "application/octet-stream" };
    if (password) headers["X-Alfred-Backup-Password"] = encodeURIComponent(password);
    if (setupCode) headers["X-Alfred-Setup-Code"] = setupCode;
    let res: Response;
    try {
      res = await fetch(apiUrl("onboarding/restore"), { method: "POST", headers, body: file });
    } catch {
      throw new ApiError("Cannot reach the hub. Check your connection.", 0, "network");
    }
    if (!res.ok) throw await errorFromResponse(res);
  },
  /** Owner: the browser shell (docs/terminal.md). Turning on and opening take a fresh password (+ code). */
  terminal: () => request<TerminalStatus>("terminal"),
  enableTerminal: (body: { password: string; code?: string }) => request<TerminalStatus>("terminal/enable", { method: "POST", body }),
  disableTerminal: () => request<TerminalStatus>("terminal/disable", { method: "POST" }),
  /** One-time ticket for `terminalUrl()`, sent in its first message. */
  terminalTicket: (body: { password: string; code?: string }) => request<{ ticket: string; expires_in: number }>("terminal/ticket", { method: "POST", body }),
  endTerminal: () => request<{ ended: boolean }>("terminal/session", { method: "DELETE" }),
  // phase 3: access log, security settings, step-up, temporary access
  accessLog: (q: AccessLogQuery = {}) =>
    request<AccessLogPage>("audit", { query: Object.fromEntries(Object.entries(q).map(([k, v]) => [k, v === undefined ? undefined : String(v)])) }),
  security: () => request<SecuritySettings>("security"),
  saveSecurity: (body: SecuritySettings) => request<SecuritySettings>("security", { method: "PUT", body }),
  stepUpStatus: () => request<StepUpStatus>("auth/step_up"),
  /** Password or 6-digit authenticator code. A wrong one is a 400 (never signs out). */
  stepUp: (body: { password?: string; code?: string }) => request<{ fresh_until: string }>("auth/step_up", { method: "POST", body }),
  addGrant: (userId: string, body: NewTempGrant) => request<{ user: User; grant: TempGrant }>(`users/${enc(userId)}/grants`, { method: "POST", body }),
  removeGrant: (userId: string, grantId: string) => request<{ user: User }>(`users/${enc(userId)}/grants/${enc(grantId)}`, { method: "DELETE" }),
  /** Owner only: `id` (an admin) becomes the owner, the caller an admin. */
  transferOwnership: (id: string) => request<User>(`users/${enc(id)}/transfer_ownership`, { method: "POST" }),
  deleteUser: (id: string) => request<Dict>(`users/${enc(id)}`, { method: "DELETE" }),

  // core
  config: () => request<Config>("config"),
  patchConfig: (body: Partial<Config>) => request<Config>("config", { method: "PATCH", body }),
  states: () => request<State[]>("states"),
  state: (id: string) => request<State>(`states/${enc(id)}`),
  /** Admin: overwrite Alfred's copy of a state (developer tools); the integration replaces it on its next update. */
  setState: (id: string, body: { state: string; attributes?: Dict }) => request<State>(`states/${enc(id)}`, { method: "POST", body }),
  services: () => request<ServiceDesc[]>("services"),
  callService: (domain: string, service: string, data: Dict = {}) =>
    request<ServiceCallResult>(`services/${enc(domain)}/${enc(service)}`, {
      method: "POST",
      body: data,
    }),
  /** Calendars the user can see; with `start` / `end` (house-local `YYYY-MM-DD HH:MM` or RFC 3339) their events too. */
  calendars: (start?: string, end?: string, entityIds?: string[]) =>
    request<CalendarInfo[]>("calendars", { query: { start, end, entity_id: entityIds?.join(",") } }),
  fireEvent: (type: string, data: Dict = {}) => request<Dict>(`events/${enc(type)}`, { method: "POST", body: data }),
  history: (entityIds: string[], start: string, end?: string) =>
    request<HistoryResponse>("history", {
      query: { entity_id: entityIds.join(","), start, end },
    }),
  logbook: (start: string, end?: string, entityId?: string) =>
    request<LogbookEntry[]>("logbook", {
      query: { start, end, entity_id: entityId },
    }),
  template: (template: string) =>
    request<{ result: string }>("template", {
      method: "POST",
      body: { template },
    }),
  /** Template functions / filters / tests / globals the hub supports (editor completion, hints, explain). */
  templateHelp: () => request<{ entries: TemplateHelpEntry[] }>("template/help"),
  areas: () => request<Area[]>("areas"),
  createArea: (body: { name: string; icon?: string | null; floor?: string | null }) => request<Area>("areas", { method: "POST", body }),
  updateArea: (id: string, body: Partial<Area>) => request<Area>(`areas/${enc(id)}`, { method: "PATCH", body }),
  deleteArea: (id: string) => request<Dict>(`areas/${enc(id)}`, { method: "DELETE" }),
  zones: () => request<ZoneCfg[]>("zones"),
  createZone: (body: Omit<ZoneCfg, "id">) => request<ZoneCfg>("zones", { method: "POST", body }),
  updateZone: (id: string, body: Omit<ZoneCfg, "id">) => request<ZoneCfg>(`zones/${enc(id)}`, { method: "PUT", body }),
  deleteZone: (id: string) => request<Dict>(`zones/${enc(id)}`, { method: "DELETE" }),
  /** Admin, opt-in (`config.geocoding`): address search through the hub (Nominatim). */
  geocode: (q: string, lang: string, signal?: AbortSignal) => request<{ results: GeoPlace[] }>("geocode", { query: { q, lang }, signal }),
  devices: () => request<Device[]>("devices"),
  deviceRelated: (id: string) => request<DeviceRelated>(`devices/${enc(id)}/related`),
  deviceAutomations: (id: string) => request<DeviceAutomations>(`devices/${enc(id)}/automations`),
  updateDevice: (id: string, body: { name?: string; area_id?: string | null }) => request<Device>(`devices/${enc(id)}`, { method: "PATCH", body }),
  entities: () => request<EntityEntry[]>("entities"),
  updateEntity: (id: string, body: EntityPatch) => request<EntityEntry>(`entities/${enc(id)}`, { method: "PATCH", body }),
  dashboards: () => request<Dashboard[]>("dashboards"),
  saveDashboard: (d: Dashboard) => request<Dashboard>(`dashboards/${enc(d.id)}`, { method: "PUT", body: d }),
  /** Admin: the dashboard as YAML (raw config editor). */
  rawDashboard: (id: string) => request<{ id: string; yaml: string }>(`dashboards/${enc(id)}/raw`),
  /** Admin: save YAML / JSON; a 400's `ApiError.body` has `path` (bad value) or `line` / `column` (syntax). */
  saveRawDashboard: (id: string, yaml: string) => request<Dashboard>(`dashboards/${enc(id)}/raw`, { method: "PUT", body: { yaml } }),

  // automations / scripts / scenes
  automations: () => request<Automation[]>("automations"),
  automation: (id: string) => request<Automation>(`automations/${enc(id)}`),
  createAutomation: (a: Automation) => request<Automation>("automations", { method: "POST", body: a }),
  saveAutomation: (id: string, a: Automation) => request<Automation>(`automations/${enc(id)}`, { method: "PUT", body: a }),
  deleteAutomation: (id: string) => request<Dict>(`automations/${enc(id)}`, { method: "DELETE" }),
  triggerAutomation: (id: string) => request<Dict>(`automations/${enc(id)}/trigger`, { method: "POST" }),
  traces: (id: string) => request<Trace[]>(`automations/${enc(id)}/traces`),
  // blueprints
  blueprints: (domain?: BlueprintDomain) => request<BlueprintSummary[]>("blueprints", { query: { domain } }),
  blueprint: (domain: BlueprintDomain, path: string) => request<Blueprint>(`blueprints/${domain}/${path.split("/").map(enc).join("/")}`),
  importBlueprint: (r: BlueprintImportRequest) => request<BlueprintImportResult>("blueprints/import", { method: "POST", body: r }),
  reimportBlueprint: (domain: BlueprintDomain, path: string) =>
    request<BlueprintImportResult>("blueprints/reimport", { method: "POST", body: { domain, path } }),
  deleteBlueprint: (domain: BlueprintDomain, path: string) => request<Dict>(`blueprints/${domain}/${path.split("/").map(enc).join("/")}`, { method: "DELETE" }),
  validateBlueprint: (domain: BlueprintDomain, path: string, input: Dict) =>
    request<BlueprintValidation>("blueprints/validate", { method: "POST", body: { domain, path, input } }),
  scripts: () => request<Script[]>("scripts"),
  createScript: (s: Script) => request<Script>("scripts", { method: "POST", body: s }),
  saveScript: (id: string, s: Script) => request<Script>(`scripts/${enc(id)}`, { method: "PUT", body: s }),
  deleteScript: (id: string) => request<Dict>(`scripts/${enc(id)}`, { method: "DELETE" }),
  scenes: () => request<Scene[]>("scenes"),
  createScene: (s: Scene) => request<Scene>("scenes", { method: "POST", body: s }),
  saveScene: (id: string, s: Scene) => request<Scene>(`scenes/${enc(id)}`, { method: "PUT", body: s }),
  deleteScene: (id: string) => request<Dict>(`scenes/${enc(id)}`, { method: "DELETE" }),

  // integrations / plugins
  integrations: () => request<Integration[]>("integrations"),
  createEntry: (domain: string, body: { title: string; options: Dict }) =>
    request<ConfigEntry>(`integrations/${enc(domain)}/entries`, {
      method: "POST",
      body,
    }),
  updateEntry: (entryId: string, body: { title: string; options: Dict }) =>
    request<ConfigEntry>(`integrations/entries/${enc(entryId)}`, {
      method: "PUT",
      body,
    }),
  deleteEntry: (entryId: string) => request<Dict>(`integrations/entries/${enc(entryId)}`, { method: "DELETE" }),
  // OAuth2 account linking (cloud integrations)
  setAppCredential: (domain: string, body: { client_id: string; client_secret?: string }) =>
    request<Dict>(`application_credentials/${enc(domain)}`, { method: "PUT", body }),
  appCredentials: () =>
    request<{ domain: string; name: string; console_url: string; client_id: string | null; has_secret: boolean }[]>("application_credentials"),
  oauthAuthorize: (domain: string, body: { redirect_uri: string; entry_id?: string; title?: string; options?: Dict }) =>
    request<{ url: string }>(`oauth2/${enc(domain)}/authorize`, { method: "POST", body }),
  oauthComplete: (url: string) => request<ConfigEntry>("oauth2/complete", { method: "POST", body: { url } }),
  oauthDeviceStart: (domain: string, body: { entry_id?: string; title?: string; options?: Dict }) =>
    request<{ flow_id: string; user_code: string; verification_uri: string; verification_uri_complete?: string | null; interval: number; expires_in: number }>(
      `oauth2/${enc(domain)}/device`,
      { method: "POST", body },
    ),
  oauthDevicePoll: (flowId: string) =>
    request<{ status: "pending"; interval: number } | { status: "done"; entry: ConfigEntry }>(`oauth2/device/${enc(flowId)}`, { method: "POST" }),
  plugins: () => request<Plugin[]>("plugins"),
  installPlugin: (source: string) => request<Plugin>("plugins/install", { method: "POST", body: { source } }),
  pluginAction: (id: string, action: "start" | "stop" | "restart" | "enable" | "disable") =>
    request<Plugin>(`plugins/${enc(id)}/${action}`, { method: "POST" }),
  deletePlugin: (id: string) => request<Dict>(`plugins/${enc(id)}`, { method: "DELETE" }),
  pluginLogs: (id: string) => request<PluginLogLine[]>(`plugins/${enc(id)}/logs`),

  tlsStatus: () => request<TlsStatus>("tls/status"),
  updateStatus: () => request<UpdateStatus>("system/update"),
  /** Check the signed release feed now. */
  checkUpdate: () => request<UpdateStatus>("system/update/check", { method: "POST" }),
  /** Download, verify and stage the newest signed release (owner). */
  installUpdate: () => request<UpdateStatus>("system/update/install", { method: "POST" }),
  /** Owner: accept uploaded builds without a release signature (developers). */
  updateConfig: (body: { allow_unsigned: boolean }) => request<UpdateStatus>("system/update/config", { method: "PUT", body }),
  /** Owner: stage a release archive (or bare binary) for the root update helper (raw body); `signature` = its `.sig` file. */
  uploadUpdate: async (file: Blob, signature?: string): Promise<UpdateStatus> => {
    let res: Response;
    try {
      res = await fetch(apiUrl("system/update"), {
        method: "POST",
        headers: {
          Accept: "application/json",
          "Content-Type": "application/octet-stream",
          ...(signature ? { "X-Alfred-Signature": signature.trim() } : {}),
          ...authHeaders(),
        },
        body: file,
      });
    } catch {
      throw new ApiError("Cannot reach the hub. Check your connection.", 0, "network");
    }
    if (!res.ok) throw await errorFromResponse(res);
    return (await res.json()) as UpdateStatus;
  },

  // AI
  aiConfig: () => request<AiConfig>("ai/config"),
  saveAiConfig: (body: AiConfig & { api_key?: string }) => request<AiConfig>("ai/config", { method: "PUT", body }),
  aiPreview: () => request<AiPreview>("ai/preview"),
  aiUsage: () => request<AiUsage>("ai/usage"),
  aiModels: (body: { provider: string; base_url?: string; api_key?: string; allow_local?: boolean }) => request<{ models: AiModel[] }>("ai/models", { method: "POST", body }),
  conversations: () => request<ConversationSummary[]>("ai/conversations"),
  conversation: (id: string) => request<Conversation>(`ai/conversations/${enc(id)}`),
  aiAutomation: (prompt: string) =>
    request<AiAutomationDraft>("ai/automation", {
      method: "POST",
      body: { prompt },
    }),
  insights: () => request<{ insights: Insight[] }>("ai/insights", { method: "POST" }),

  // statistics / energy
  statisticsMeta: () => request<StatMeta[]>("statistics/meta"),
  statistics: (ids: string[], start: string, end: string, period: StatGranularity) =>
    request<StatisticsResponse>("statistics", {
      query: { entity_id: ids.join(","), start, end, period },
    }),
  energyConfig: () => request<EnergyConfig>("energy/config"),
  saveEnergyConfig: (c: EnergyConfig) => request<EnergyConfig>("energy/config", { method: "PUT", body: c }),
  energySummary: (start: string, end: string, period: EnergyPeriod) => request<EnergySummary>("energy/summary", { query: { start, end, period } }),

  // plugin registry
  pluginRegistry: (refresh = false) => request<PluginRegistryResponse>("plugins/registry", refresh ? { query: { refresh: "1" } } : {}),
  savePluginRegistries: (registries: string[]) =>
    request<PluginRegistryResponse>("plugins/registry", {
      method: "PUT",
      body: { registries },
    }),
  installFromRegistry: (id: string, registry?: string) =>
    request<Plugin>("plugins/registry/install", {
      method: "POST",
      body: { id, ...(registry ? { registry } : {}) },
    }),

  // import
  importHomeAssistant: (body: HaImportRequest) => request<HaImportResult>("import/homeassistant", { method: "POST", body }),

  // remote / system
  remote: () => request<RemoteStatus>("remote"),
  /** `registration_token`: omit = keep, "" = clear. */
  saveRemote: (body: { enabled: boolean; relay_url: string; registration_token?: string }) => request<RemoteStatus>("remote", { method: "PUT", body }),
  cloudflare: () => request<CloudflareStatus>("remote/cloudflare"),
  /** `token` / `public_url` / `binary_path`: omit = keep, "" = clear. */
  saveCloudflare: (body: { enabled?: boolean; token?: string; public_url?: string; binary_path?: string }) =>
    request<CloudflareStatus>("remote/cloudflare", { method: "PUT", body }),
  restartCloudflare: () => request<CloudflareStatus>("remote/cloudflare/restart", { method: "POST" }),
  testCloudflare: () => request<CloudflareTestResult>("remote/cloudflare/test", { method: "POST" }),
  /** `base_url` (LAN pairing) is used by the hub when the relay is not connected. */
  pair: (name: string, baseUrl?: string) =>
    request<PairResponse>("remote/pair", {
      method: "POST",
      body: { name, ...(baseUrl ? { base_url: baseUrl } : {}) },
    }),
  system: () => request<SystemInfo>("system"),
  repairs: () => request<RepairsReport>("repairs"),
  ignoreRepair: (id: string) => request<RepairsReport>(`repairs/${enc(id)}/ignore`, { method: "POST" }),
  fixRepair: (id: string) => request<RepairsReport>(`repairs/${enc(id)}/fix`, { method: "POST" }),
  unignoreRepairs: () => request<RepairsReport>("repairs/ignored", { method: "DELETE" }),
  backups: () => request<BackupsOverview>("backups"),
  createBackup: () => request<BackupsOverview>("backups", { method: "POST" }),
  saveBackupConfig: (body: BackupConfigPatch) => request<BackupsOverview>("backups/config", { method: "PUT", body }),
  deleteBackup: (name: string) => request<BackupsOverview>(`backups/${enc(name)}`, { method: "DELETE" }),
  restoreBackup: (name: string, password?: string) => request<Dict>(`backups/${enc(name)}/restore`, { method: "POST", body: password ? { password } : {} }),
  uploadBackup: async (file: Blob): Promise<BackupsOverview> => {
    let res: Response;
    try {
      res = await fetch(apiUrl("backups/upload"), {
        method: "POST",
        headers: { Accept: "application/json", "Content-Type": "application/octet-stream", ...authHeaders() },
        body: file,
      });
    } catch {
      throw new ApiError("Cannot reach the hub. Check your connection.", 0, "network");
    }
    if (!res.ok) throw await errorFromResponse(res);
    return (await res.json()) as BackupsOverview;
  },
  dashboardResources: () => request<DashboardResources>("dashboard_resources"),
  /** Admin; asks for a step-up from away. */
  addDashboardResource: (body: { name: string; content: string; enabled?: boolean }) => request<DashboardResources>("dashboard_resources", { method: "POST", body }),
  updateDashboardResource: (id: string, body: { name?: string; enabled?: boolean; content?: string }) =>
    request<DashboardResources>(`dashboard_resources/${enc(id)}`, { method: "PUT", body }),
  deleteDashboardResource: (id: string) => request<DashboardResources>(`dashboard_resources/${enc(id)}`, { method: "DELETE" }),
  dashboardResourceSettings: (body: { disabled: boolean }) => request<DashboardResources>("dashboard_resources/settings", { method: "PUT", body }),
  restart: () => request<Dict>("system/restart", { method: "POST" }),
  resetPlan: () => request<ResetPlan>("reset/plan"),
  /** Owner only, home network only; answers 401 step-up first (the app asks for the password and retries). */
  reset: (body: ResetRequest) => request<ResetStarted>("reset", { method: "POST", body }),
  systemLogs: (limit = 200) => request<unknown>("system/logs", { query: { limit: String(limit) } }),
};

/** Download a stored backup (or, without a name, a fresh one from `api/backup`); auth header needed, so not a plain link. */
export async function downloadBackup(stored?: string): Promise<void> {
  const res = await rawRequest(stored ? `backups/${encodeURIComponent(stored)}` : "backup", { method: "GET" });
  const blob = await res.blob();
  const cd = res.headers.get("Content-Disposition") ?? "";
  const match = /filename="?([^";]+)"?/i.exec(cd);
  const name = match?.[1] ?? `alfred-backup-${new Date().toISOString().slice(0, 10)}.tar.gz`;
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 5000);
}

/** The hub's machine-readable error code (e.g. `pin_required`), when it sent one. */
export function errorCode(err: unknown): string | undefined {
  return err instanceof ApiError ? err.code : undefined;
}

/** HTTP status of a failed call (0: the hub could not be reached; undefined: not an API error). */
export function errorStatus(err: unknown): number | undefined {
  return err instanceof ApiError ? err.status : undefined;
}

/** The hub's parsed error body (extra fields beyond the message), when it sent one. */
export function errorBody(err: unknown): Record<string, unknown> | undefined {
  return err instanceof ApiError ? err.body : undefined;
}

/** Human message for any thrown value. */
export function errorMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  return String(err);
}
