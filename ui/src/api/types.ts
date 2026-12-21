import type { Appearance, ThemeDef } from "../lib/appearance.ts";
import type { HubI18n } from "../lib/i18n.ts";
// Types mirroring docs/api.md (Alfred HTTP / WebSocket API v1). Keep in sync with the contract.

export type Dict = Record<string, unknown>;

// ---------- Auth ----------

/** Who a user is to the hub (docs/api.md, "Users and roles"). */
export type Role = "owner" | "admin" | "member" | "restricted" | "guest";

/** What a member / restricted user / guest may see and control; admins and the owner ignore it. */
export interface Scope {
  all?: boolean;
  areas?: string[];
  floors?: string[];
  entities?: string[];
  deny?: string[];
  /** Sensitive domains this user may operate (lock, alarm_control_panel, cover, camera…). */
  sensitive?: string[];
  view_only?: string[];
  /** Temporary access (added / removed only through the grants endpoints; scope saves keep it). */
  temporary?: TempGrant[];
}

/** What a temporary grant opens: a room, a device (or `domain.*`), or unlocking / opening one sensitive device. */
export type TempKind = "area" | "entity" | "sensitive";

export interface TempGrant {
  id: string;
  kind: TempKind;
  /** Area id, entity id / `domain.*`, or (sensitive) a domain or one entity. */
  value: string;
  expires_at: string;
  note?: string;
  created_by?: string;
  created_at?: string;
}

export interface NewTempGrant {
  kind: TempKind;
  value: string;
  /** Either an end time or a length in hours. */
  expires_at?: string;
  hours?: number;
  note?: string;
}

/** The owner's browser shell (GET /api/terminal). */
export interface TerminalStatus {
  enabled: boolean;
  /** Why it can't be used here (text: `hub.terminal.error.<code>`); null when it can. */
  blocked: "config" | "unsupported" | "away" | "session" | null;
  /** Two-factor is on: an authenticator code is needed besides the password. */
  code_required: boolean;
  active: { since: string; ip: string } | null;
  idle_secs: number;
  max_secs: number;
}

export type AccessOutcome = "ok" | "denied" | "failed";

/** One access-log entry (GET /api/audit). Never carries secrets. */
export interface AccessEntry {
  id: string;
  at: string;
  kind: string;
  outcome: AccessOutcome;
  user_id?: string;
  user?: string;
  /** local, relay (from away) or system. */
  source?: "local" | "relay" | "system";
  ip?: string;
  /** rest, ws, assistant, mcp, link, camera… */
  surface?: string;
  target?: string;
  target_id?: string;
  action?: string;
  reason?: string;
}

export interface AccessLogPage {
  entries: AccessEntry[];
  /** Pass as `before` for the next (older) page; null at the end. */
  next: string | null;
  kinds: string[];
}

export interface AccessLogQuery {
  user_id?: string;
  /** Comma-separated kinds. */
  kind?: string;
  outcome?: AccessOutcome;
  since?: string;
  until?: string;
  limit?: number;
  before?: string;
}

export interface HistoryWindows {
  /** null: unlimited. */
  member: number | null;
  restricted: number;
  guest: number;
}

/** Settings › Security (admins). */
export interface SecuritySettings {
  step_up: boolean;
  step_up_minutes: number;
  audit_days: number;
  history_hours: HistoryWindows;
  guest_cleanup_days: number;
  /** Read-only: entries in the access log now. */
  audit_entries?: number;
}

/** 401 `step_up_required` payload. */
export interface StepUpChallenge {
  action: string;
  window_minutes: number;
  methods: ("password" | "totp")[];
}

export interface StepUpStatus {
  enabled: boolean;
  window_minutes: number;
  remote: boolean;
  required_here: boolean;
  fresh_until: string | null;
  methods: ("password" | "totp")[];
}

/** `GET /api/themes`: built-in + custom themes and the hub default (docs/themes.md). */
export interface ThemesInfo {
  themes: ThemeDef[];
  default: Appearance;
  custom: Record<string, { light: Record<string, string>; dark: Record<string, string> }>;
}

export interface User {
  id: string;
  username: string;
  name: string;
  /** Missing only from hubs older than user roles. */
  role?: Role;
  /** Derived from `role` (owner/admin); kept for older clients. */
  is_admin: boolean;
  scope?: Scope;
  /** Two-factor sign-in is on. */
  mfa?: boolean;
  /** Sign-in and tokens refused through the remote-access relay. */
  local_only?: boolean;
  /** The account ends (guests). */
  expires_at?: string;
  /** `GET /api/auth/me` only: the session was opened from a guest link. */
  session?: { guest_link: string; kiosk: boolean; chat: boolean; expires_at: string | null };
  /** UI / assistant language the user picked (absent: the hub's). */
  language?: string;
  /** Own theme / accent / mode (absent: the hub default; docs/themes.md). */
  appearance?: Appearance;
  /** `GET /api/auth/me` only: the language to show (own choice while enabled → hub language → browser → en). */
  locale?: string;
  /** `GET /api/auth/me` only. */
  capabilities?: { configure: boolean; admin: boolean; approve: boolean; owner: boolean; sensitive: boolean; all_entities: boolean };
}

/** A guest access link (docs/api.md "Guest links"); the code itself is only returned once, on creation. */
export interface GuestLink {
  id: string;
  name: string;
  user_id: string;
  expires_at: string;
  kiosk: boolean;
  chat: boolean;
  remote: boolean;
  single_use: boolean;
  has_pin: boolean;
  created_at: string;
  uses: number;
  last_used_at: string | null;
  /** Open sessions. */
  sessions: number;
  expired: boolean;
}

export interface NewGuestLink {
  name: string;
  user_id?: string;
  scope?: Scope;
  expires_at: string;
  pin?: string;
  kiosk: boolean;
  chat: boolean;
  remote: boolean;
  single_use: boolean;
}

/** `GET /api/users/{id}/view_as`: what a user may see and do, evaluated by the hub. */
export interface ViewAs {
  user: { id: string; name: string; role: Role; expired: boolean };
  role: Role;
  all: boolean;
  counts: { total: number; visible: number; controllable: number; sensitive: number; hidden: number };
  areas: { id: string; name: string; visible: number }[];
  sensitive: string[];
  entities: { entity_id: string; name: string; area_id?: string; control: boolean; sensitive: boolean; sensitive_control: boolean }[];
}

export interface AuthResponse {
  token: string;
  user: User;
}

/** Password ok, a second factor is needed: answer with `api.loginMfa`. */
export interface MfaChallenge {
  mfa_required: true;
  mfa_token: string;
}

export interface MfaStatus {
  enabled: boolean;
  recovery_codes_left: number | null;
}

/** Home networks where two-factor sign-in is skipped (admin). */
export interface TrustedNetworks {
  networks: string[];
  /** The caller's address as the hub sees it. */
  your_ip: string;
  /** This request came through the remote-access relay (never trusted). */
  via_relay: boolean;
  trusted_here: boolean;
}

/** A login source with recent failed sign-ins (`ip`, `ip|username` or `mfa|user id`). */
export interface BlockedLogin {
  key: string;
  failures: number;
  last_failure: string;
  /** Seconds until the next attempt is accepted (0 = not blocked now). */
  retry_in: number;
}

export interface OnboardingStatus {
  needs_onboarding: boolean;
  /** The hub prints a one-time setup code at startup; onboarding must send it back. */
  setup_code_required?: boolean;
  /** Port of the hub's HTTPS listener (its own certificate), sent only before setup; absent when HTTPS is off. */
  https_port?: number | null;
}

export interface OnboardingRequest {
  username: string;
  password: string;
  name: string;
  location_name?: string;
  latitude?: number;
  longitude?: number;
  time_zone?: string;
  setup_code?: string;
  /** UI language picked in the first step: the owner's and the hub's. */
  language?: string;
}

/** An open member invite (`GET /api/invites`); the code itself is shown once, at creation. */
export interface Invite {
  id: string;
  /** Display name for the new account ("" = the username they pick). */
  name: string;
  role: Role;
  expires_at: string;
  created_at: string;
  created_by: string;
}

/** What the accept page shows before the account exists (`POST /api/invites/check`). */
export interface InviteInfo {
  name: string;
  role: Role;
  expires_at: string;
  /** The home's name (hub location name). */
  home: string;
}

export interface TokenInfo {
  id: string;
  name: string;
  created_at: string;
  last_used_at: string | null;
  kind: "session" | "long_lived";
}

export interface CreatedToken {
  id: string;
  name: string;
  token: string;
}

export interface Health {
  status: string;
  /** Random per hub process: changes when the hub restarts. */
  boot_id?: string;
  /** Signed in only. */
  version?: string;
  /** Seconds since this hub process started (signed in only; a reset / restore waits for a new one). */
  uptime_s?: number;
}

// ---------- Core model ----------

interface Context {
  id: string;
  user_id: string | null;
  parent_id: string | null;
}

interface EntityAttributes {
  friendly_name?: string;
  icon?: string;
  unit_of_measurement?: string;
  device_class?: string;
  supported_features?: string[];
  brightness?: number;
  color_temp?: number;
  color_temp_kelvin?: number;
  min_color_temp_kelvin?: number;
  max_color_temp_kelvin?: number;
  rgb_color?: [number, number, number];
  percentage?: number;
  current_position?: number;
  position?: number;
  hvac_mode?: string;
  hvac_modes?: string[];
  temperature?: number;
  target_temperature?: number;
  current_temperature?: number;
  min_temp?: number;
  max_temp?: number;
  target_temp_step?: number;
  volume_level?: number;
  is_volume_muted?: boolean;
  media_title?: string;
  media_artist?: string;
  options?: string[];
  min?: number;
  max?: number;
  step?: number;
  entity_picture?: string;
  [key: string]: unknown;
}

export interface State {
  entity_id: string;
  state: string;
  attributes: EntityAttributes;
  last_changed: string;
  last_updated: string;
  context?: Context;
}

export interface EntityEntry {
  entity_id: string;
  unique_id: string | null;
  platform: string;
  name: string | null;
  icon: string | null;
  area_id: string | null;
  device_id: string | null;
  disabled: boolean;
  hidden: boolean;
  aliases?: string[];
  /**
   * Free-form per-entity options (HA-style `options.<namespace>`). Not served by the hub yet: when present,
   * the UI keeps its widget choice in `options.ui` = { widget, widget_size, widget_options }.
   */
  options?: Record<string, Dict>;
}

export interface EntityPatch {
  /** Extra names for voice and the assistant (replaces the list). */
  aliases?: string[];
  name?: string | null;
  icon?: string | null;
  area_id?: string | null;
  hidden?: boolean;
  disabled?: boolean;
  /** Merged per namespace by the hub (requires hub support, see EntityEntry.options). */
  options?: Record<string, Dict | null>;
}

export interface Area {
  id: string;
  name: string;
  icon: string | null;
  floor: string | number | null;
}

export interface Device {
  id: string;
  name: string;
  manufacturer: string | null;
  model: string | null;
  sw_version: string | null;
  area_id: string | null;
  platform: string;
  identifiers: unknown[];
}

/** A field a device step needs filled (for, above, brightness_pct, mode…). */
export interface DeviceStepField {
  name: string;
  label: string;
  kind: "duration" | "number" | "percent" | "select" | "text";
  unit?: string | null;
  options?: string[];
  required?: boolean;
}

/** One ready-made device trigger / condition / action. `config` is the step to save. */
export interface DeviceStepOption {
  label: string;
  /** The label without the device's name (the editor shows the device separately). */
  option?: string;
  entity_id: string | null;
  config: Record<string, unknown>;
  fields: DeviceStepField[];
}

export interface DeviceAutomations {
  device_id: string;
  device: string;
  triggers: DeviceStepOption[];
  conditions: DeviceStepOption[];
  actions: DeviceStepOption[];
}

export interface DeviceRelated {
  device: Device;
  area: { id: string; name: string } | null;
  entities: { entity_id: string; name?: string; state: string; unit?: string | null; device_class?: string | null; state_class?: string | null; last_changed?: string }[];
  automations: { id: string; alias: string; enabled: boolean; last_triggered: string | null; uses: string[] }[];
  scripts: { id: string; alias: string; uses: string[] }[];
  scenes: { id: string; name: string; uses: string[] }[];
  logbook: { when: string; entity_id: string | null; name: string; message: string; user_id: string | null }[];
}

interface ServiceField {
  description?: string;
  example?: unknown;
  required?: boolean;
}

export interface ServiceDesc {
  domain: string;
  service: string;
  name: string;
  description: string;
  fields: Record<string, ServiceField>;
}

export interface ServiceCallResult {
  changed_states: State[];
  response: unknown;
}

export interface Config {
  location_name: string;
  latitude: number;
  longitude: number;
  elevation: number;
  time_zone: string;
  unit_system: "metric" | "imperial";
  /** Hub default language (shipped locale code); null = browser / English. */
  language?: string | null;
  /** UI languages people may pick besides `en` and `language` (Settings › General). */
  languages?: string[];
  /** `zone.home` radius in metres (Settings › Zones). */
  home_radius?: number;
  /** Street-map tiles for the Map panel (off by default; docs/map.md). */
  map_tiles?: MapTiles;
  /** Address search for zones (Nominatim; off by default; docs/map.md). */
  geocoding?: Geocoding;
  /** Someone set the home location (onboarding or Settings › General); false = still the placeholder. */
  location_confirmed?: boolean;
  version: string;
  components: string[];
}

export interface MapTiles {
  enabled: boolean;
  /** https `{z}/{x}/{y}` template; the browser fetches tiles straight from it. */
  url: string;
  attribution: string;
}

/** A zone added in Settings › Zones (`/api/zones`). */
export interface Geocoding {
  enabled: boolean;
  /** Nominatim base URL (http/https; `/search` is appended by the hub). */
  url: string;
  /** `url` may be a local network address (self-hosted Nominatim). */
  allow_local?: boolean;
}

/** One address search result (`GET /api/geocode`). */
export interface GeoPlace {
  name: string;
  display_name: string;
  lat: number;
  lon: number;
  kind?: string;
  /** [south, west, north, east] */
  bbox?: [number, number, number, number];
}

export interface ZoneCfg {
  id: string;
  name: string;
  latitude: number;
  longitude: number;
  radius: number;
  icon?: string | null;
  passive: boolean;
  entity_id?: string | null;
}

export type HistoryPoint = {
  state: string;
  attributes: EntityAttributes;
  last_changed: string;
};
export type HistoryResponse = Record<string, HistoryPoint[]>;

export interface LogbookEntry {
  when: string;
  entity_id: string | null;
  name: string;
  message: string;
  domain: string | null;
  context_user_id: string | null;
}

export type DashboardCardType =
  | "entities"
  | "tile"
  | "sensor_graph"
  | "area"
  | "markdown"
  | "energy"
  | "statistics"
  | "widget"
  | "heading"
  | "activity"
  | "kpi"
  | "map"
  /** Home Assistant style cards (docs/dashboard-cards.md; config keys as in HA). */
  | "history-graph"
  | "logbook"
  | "glance"
  | "picture-elements"
  | "media-control"
  | "iframe"
  /** Stack cards (Home Assistant names): their `cards` stacked, side by side, or in a `columns` grid. */
  | "vertical-stack"
  | "horizontal-stack"
  | "grid"
  /** A custom card from a dashboard resource (docs/custom-cards.md); the rest of the card is its config. */
  | `custom:${string}`;
export type StatPeriod = "hour" | "day" | "week" | "month";
/** What `/api/statistics` can return: a card period, or the short-term 5-minute tier (last ~10 days). */
export type StatGranularity = "5minute" | StatPeriod;

/**
 * When a dashboard card, badge or view shows (Home Assistant's `visibility` shape, so imports map 1:1). Every condition
 * in a list must hold. `user` / `role`: the signed-in user's id / role. `screen`: a media query, or `min_width` /
 * `max_width` in CSS px.
 */
export type VisibilityCondition =
  | { condition: "state"; entity: string; state?: string | string[]; state_not?: string | string[] }
  | { condition: "numeric_state"; entity: string; above?: number | string; below?: number | string }
  | { condition: "screen"; media_query?: string; min_width?: number; max_width?: number }
  | { condition: "user"; users?: string[]; roles?: Role[] }
  | { condition: "role"; roles: Role[] }
  | { condition: "and" | "or"; conditions: VisibilityCondition[] };

/** A chip in a view's badges row (or a heading card): an entity id, or an entity with overrides. */
export type DashboardBadge = string | { entity: string; name?: string; icon?: string; visibility?: VisibilityCondition[] };

export interface DashboardCard {
  type: DashboardCardType;
  entities?: string[];
  title?: string;
  content?: string;
  area_id?: string;
  period?: StatPeriod;
  /** `widget` / `kpi` cards: one entity (a widget card shows it with a chosen widget). */
  entity?: string;
  widget?: string;
  size?: "small" | "medium" | "large";
  options?: Dict;
  /** Any card: shown only while every condition holds. */
  visibility?: VisibilityCondition[];
  /** `heading` cards: entity chips next to the title. */
  badges?: DashboardBadge[];
  /** `heading` cards: a large title (default) or a small section label. */
  heading_style?: "title" | "subtitle";
  /** `heading` / `kpi` cards: icon name (lucide or mdi style). */
  icon?: string;
  /** `activity` cards: how far back (default 24 h) and how many rows (default 8); `alfred: false` leaves out what Alfred did. */
  hours?: number;
  limit?: number;
  alfred?: boolean;
  /** `kpi` cards: lower is better (a drop reads as good). */
  invert?: boolean;
  /** `map` cards: show zone circles (default true). */
  zones?: boolean;
  /** Stack / `grid` cards: the cards they hold. */
  cards?: DashboardCard[];
  /** `grid` cards: columns (default 3) and square cells. */
  columns?: number;
  square?: boolean;
  /** Sections views: the card's size on the section's 12-column grid (HA `grid_options`). */
  grid_options?: GridOptions;
  [extra: string]: unknown;
}

/** A card's size in a section: `columns` 1-12 (3 = quarter, 6 = half) or "full"; `rows` (≈ 56 px each) or "auto". */
export interface GridOptions {
  columns?: number | "full";
  rows?: number | "auto";
  [extra: string]: unknown;
}

/** View layouts: `masonry` (default, cards flow), `sections` (grid of sections), `panel` (first card, full width). */
export type ViewType = "masonry" | "sections" | "panel";

/** One section of a sections view: its cards on a 12-column grid (start it with a heading card). */
export interface DashboardSection {
  type?: string;
  cards: DashboardCard[];
  /** How many view columns the section spans (default 1). */
  column_span?: number;
  visibility?: VisibilityCondition[];
  [extra: string]: unknown;
}

export interface DashboardView {
  title: string;
  cards: DashboardCard[];
  /** Layout (default masonry); HA `panel: true` = panel. */
  type?: ViewType | (string & {});
  /** `sections` views: the sections and how many sit side by side at most (default 4). */
  sections?: DashboardSection[];
  max_columns?: number;
  /** Entity chips above the cards. */
  badges?: DashboardBadge[];
  /** The view is listed only while every condition holds. */
  visibility?: VisibilityCondition[];
  [extra: string]: unknown;
}

export interface Dashboard {
  id: string;
  title: string;
  icon: string | null;
  views: DashboardView[];
  [extra: string]: unknown;
}

// ---------- Automations / scripts / scenes ----------

/**
 * Automation trigger. HA 2024.10+ (and the hub / HA import) store the type under `trigger:`,
 * older configs under `platform:`; read it with `triggerPlatform()` from pages/automationText.ts.
 */
export type Trigger =
  | {
      platform: "state";
      entity_id: string | string[];
      from?: string;
      to?: string;
      for?: string;
    }
  | {
      platform: "numeric_state";
      entity_id: string | string[];
      above?: number;
      below?: number;
    }
  | { platform: "time"; at: string }
  | {
      platform: "time_pattern";
      hours?: string;
      minutes?: string;
      seconds?: string;
    }
  | { platform: "sun"; event: "sunset" | "sunrise"; offset?: string }
  | { platform: "event"; event_type: string; event_data?: Dict }
  | { platform: "webhook"; webhook_id: string; allowed_methods?: string[]; local_only?: boolean }
  | { platform: "homeassistant" | "start" }
  | { platform: "template"; value_template: string }
  | { platform: "mqtt"; topic: string; payload?: string }
  | { platform: "zone"; entity_id: string | string[]; zone: string; event?: "enter" | "leave" }
  | { platform: "tag"; tag_id: string | string[]; device_id?: string | string[] }
  | { platform: "conversation"; command: string | string[] }
  | ({ platform: string } & Dict)
  | ({ trigger: string; platform?: undefined } & Dict);

export type Condition =
  | {
      condition: "state";
      entity_id: string | string[];
      state: string | string[];
    }
  | {
      condition: "numeric_state";
      entity_id: string | string[];
      above?: number;
      below?: number;
    }
  | { condition: "time"; after?: string; before?: string; weekday?: string[] }
  | { condition: "sun"; after?: string; before?: string }
  | { condition: "template"; value_template: string }
  | { condition: "and" | "or" | "not"; conditions: Condition[] }
  | ({ condition: string } & Dict);

export type Action = Dict;

export type AutomationMode = "single" | "restart" | "queued" | "parallel";

export interface Automation {
  id?: string;
  alias: string;
  description?: string;
  enabled: boolean;
  mode: AutomationMode;
  triggers: Trigger[];
  conditions: Condition[];
  actions: Action[];
  last_triggered?: string | null;
  /** Blueprint instance: triggers / conditions / actions / mode are derived from the blueprint. */
  use_blueprint?: UseBlueprint;
  /** Outage handling; all off when absent. */
  recovery?: Recovery;
}

/** What an automation does about outages (hub off, devices offline). */
export interface Recovery {
  /** Run a time / sun trigger missed while the hub was off if it was due at most this many minutes ago (0 = skip). */
  catch_up_within_min?: number;
  /** Retry a failing action this many times (0 = no retries). */
  retry_attempts?: number;
  /** Seconds between retries (default 60, up to a day). */
  retry_interval_s?: number;
  /** Continue a run cut off by a restart during a delay if at most this many minutes late (0 = drop it). */
  resume_within_min?: number;
}

export interface TraceStep {
  path: string;
  /** ISO time the step finished. */
  at?: string;
  result: unknown;
  error: string | null;
  /** Variables this step set or changed. */
  changed?: Dict;
}

export interface Trace {
  run_id: string;
  started: string;
  finished: string | null;
  trigger: unknown;
  steps: TraceStep[];
  error: string | null;
  outcome?: string;
  /** Variables the run started with (script fields, automation variables). */
  variables?: Dict;
}

export interface Script {
  id: string;
  alias: string;
  icon?: string | null;
  sequence: Action[];
  fields?: Dict;
  description?: string;
  use_blueprint?: UseBlueprint;
}

export interface Scene {
  id: string;
  name: string;
  icon?: string | null;
  entities: Record<string, Dict>;
}

// ---------- Integrations & plugins ----------

export interface JSONSchema {
  type?: string | string[];
  title?: string;
  description?: string;
  default?: unknown;
  enum?: unknown[];
  /** Display labels for `enum`, same order (the stored value stays the enum entry). */
  enumNames?: string[];
  format?: string;
  properties?: Record<string, JSONSchema>;
  required?: string[];
  minimum?: number;
  maximum?: number;
  items?: JSONSchema;
  [key: string]: unknown;
}

export interface ConfigEntry {
  entry_id: string;
  domain: string;
  title: string;
  options: Dict;
  /** `reauth_required`: credentials rejected / sign-in revoked; waits for Reconnect (no retries). */
  state: "loaded" | "failed" | "not_loaded" | "reauth_required" | "disabled";
  error?: string | null;
  /** OAuth2 integrations only. */
  link_state?: "linked" | "reauth_required" | "not_linked";
}

/** Entry flows a domain offers (POST /api/flows with `entry_id`). */
export interface EntryFlows {
  reauth: boolean;
  reconfigure: boolean;
  options: boolean;
}

export interface Integration {
  domain: string;
  name: string;
  description: string;
  kind: "builtin" | "plugin";
  config_schema: JSONSchema | null;
  configured: boolean;
  entries: ConfigEntry[];
  /** Set when the integration signs in with a cloud account (OAuth2). */
  /** `device`: signs in with a device code (open a link, confirm a code) instead of a redirect. */
  oauth2?: { console_url: string; credentials: boolean; device?: boolean } | null;
  /** Set up through a step-by-step flow (POST /api/flows) instead of one form. */
  config_flow?: boolean;
  /** Plugin with config entries (SDK v2): entries via /api/plugin_entries. */
  multi_entry?: boolean;
  /** Entry flows: Reconnect / Reconfigure / Options. */
  flows?: EntryFlows;
  plugin?: Plugin;
}

type PluginStatus = "running" | "stopped" | "crashed" | "disabled" | "incompatible";

export interface Plugin {
  id: string;
  name: string;
  version: string;
  description: string;
  author: string;
  status: PluginStatus;
  pid: number | null;
  restarts: number;
  entities: number;
  last_error: string | null;
  homepage: string | null;
  /** What it may do beyond its own entities (plugin.toml declarations). */
  scope?: PluginScope;
}

export interface PluginScope {
  call_services: string[];
  fire_events: string[];
  subscribe_events: string[];
  read_states: string[];
}

export interface PluginLogLine {
  time: string;
  level: string;
  message: string;
}

// ---------- AI ----------

export type AiProvider = "anthropic" | "openai" | "ollama" | "none";

export interface AiConfig {
  provider: AiProvider;
  model: string;
  api_key_set: boolean;
  allow_control: boolean;
  /** Lets the assistant run sensitive services (unlock, disarm, open covers, notify, web requests). Default off. */
  allow_sensitive?: boolean;
  /** Admin-only fields: absent for non-admins. */
  base_url?: string;
  system_prompt_extra?: string;
  /** Anthropic `output_config.effort` (low … max); absent = model default. */
  effort?: string;
  /** Admin-only: a custom `base_url` may be a local network address (LAN / this hub). */
  allow_local?: boolean;
  /** Home overview (names, states, learned habits) with every chat message, also to a provider outside the home. */
  share_overview?: boolean;
  /** Stand-in names ("light 3", "room 2") toward a provider outside the home. */
  hide_names?: boolean;
  /** Read-only: who receives chat messages ("Anthropic", a host name); null = the model runs at home (or no provider). */
  sent_to?: string | null;
  /** Admin-only: US dollars a month; at the limit only offline commands work. Absent = no limit. */
  monthly_limit?: number | null;
}

/** GET ai/usage (admin): requests that left the home, with costs estimated from list prices (US dollars). */
export interface AiUsage {
  /** `YYYY-MM` */
  month: string;
  currency: string;
  cost: number;
  today: number;
  limit: number | null;
  limit_reached: boolean;
  /** Requests without a known price, not in `cost`. */
  unpriced: number;
  models: { provider: string; model: string; requests: number; input: number; output: number; cost: number; unpriced: number }[];
  earlier: { month: string; cost: number }[];
}

/** GET ai/preview (admin): the texts the hub sends with the saved settings. */
export interface AiPreview {
  sent_to: string | null;
  /** The texts below use stand-in names, as sent. */
  hide_names: boolean;
  chat: { instructions: string; data: string; tools: string[] };
  automation: { instructions: string; data: string };
  insights: { instructions: string; data: string };
}

export interface AiModel {
  id: string;
  name: string;
  /** Effort levels the model accepts; empty = no effort control. */
  efforts: string[];
  /** Rough US dollars a month at 10 messages a day; absent = price unknown. */
  monthly_cost?: number;
}

export interface ToolCall {
  name: string;
  input: unknown;
  output: unknown;
}

export interface ConversationSummary {
  id: string;
  title: string;
  updated_at: string;
}

interface ConversationMessage {
  role: "user" | "assistant";
  text: string;
  tool_calls?: ToolCall[];
  /** Answered by the offline intent engine. */
  local?: boolean;
  /** Who received the message outside the home. */
  sent_to?: string;
  /** Files the user attached (names only; bytes are not kept). */
  attachments?: { name: string; media_type: string; size: number }[];
}

export interface Conversation {
  id: string;
  messages: ConversationMessage[];
}

export interface AiAutomationDraft {
  automation: Automation;
  explanation: string;
}

export interface Insight {
  title: string;
  body: string;
  severity: "info" | "warning";
  suggested_automation?: Automation;
}

// ---------- Remote / system ----------

export interface RemoteStatus {
  enabled: boolean;
  relay_url: string;
  hub_id: string;
  status: "connected" | "connecting" | "disconnected" | "disabled";
  public_url: string | null;
  last_error: string | null;
  /** True when the relay serves several hubs on one origin (path form `/h/<hub_id>/`). */
  shared_origin?: boolean;
  registration_token_set?: boolean;
  /** Cloudflare Tunnel summary (see `CloudflareStatus`). */
  cloudflare?: Pick<CloudflareStatus, "enabled" | "status" | "connections" | "installed" | "public_url" | "last_error">;
}

/** `GET /api/remote/cloudflare`: the hub-supervised cloudflared. The token is never returned. */
export interface CloudflareStatus {
  enabled: boolean;
  status: "not_installed" | "stopped" | "connecting" | "connected" | "error";
  connections: number;
  installed: boolean;
  /** The executable in use (configured path or found on PATH). */
  binary: string | null;
  binary_path: string | null;
  version: string | null;
  token_set: boolean;
  public_url: string | null;
  last_error: string | null;
  down_since: string | null;
  connected_since: string | null;
  restarts: number;
  /** Hub CPU architecture (`arm`, `aarch64`, `x86_64`): picks the cloudflared download. */
  arch: string;
  /** Recent scrubbed log lines (admins only). */
  logs?: string[];
  /** Service to set in Cloudflare: the hub's loopback tunnel origin (`http.tunnel_port`); null = not listening. */
  origin_url?: string | null;
  /** Cloudflare requests recently reached the main port instead of the origin (client IPs not trusted). */
  origin_misrouted?: boolean;
}

export interface CloudflareTestResult {
  ok: boolean;
  reason: "ok" | "unreachable" | "http_error" | "other_server";
  status?: number;
  error?: string;
  via_cloudflare?: boolean | null;
  ms: number;
}

export interface PairResponse {
  url: string;
  token: string;
}

export interface SystemInfo {
  version: string;
  uptime_s: number;
  memory_rss_kb: number | null;
  cpu_count: number;
  arch: string;
  os: string;
  entities: number;
  automations: number;
  plugins: number;
  db_size_bytes: number;
  keepalive?: KeepaliveStatus;
  disk_writes?: DiskWrites;
}

export interface SafeMode {
  reason: string;
  /** Message key of `reason` (render with `hubText`). */
  i18n?: HubI18n;
  failed_starts: number;
  forced: boolean;
  /** Crash note with the last log lines (admins only). */
  crash?: string;
}

interface KeepaliveStatus {
  safe_mode: SafeMode | null;
  /** systemd watchdog is restarting the hub if it stops responding. */
  watchdog: boolean;
  stalled: boolean;
}

interface DiskWrites {
  since_s: number;
  commits: number;
  synced: number;
  commits_per_hour: number;
  synced_per_hour: number;
  top_settings: { area: string; writes: number; per_hour: number }[];
}

// ---------- WebSocket ----------

export interface WsResult {
  id: number;
  type: "result";
  success: boolean;
  result?: unknown;
  error?: { code: string; message: string };
}

export interface EntityDiff {
  "+"?: Partial<State>;
  "-"?: { a?: string[] };
}

export interface EntitiesEvent {
  a?: Record<string, State>;
  c?: Record<string, State | EntityDiff>;
  r?: string[];
}

// ---------- Home Assistant import ----------

export interface HaImportRequest {
  automations?: string;
  scripts?: string;
  scenes?: string;
  /** `automation/<path>.yaml` → blueprint YAML. */
  blueprints?: Record<string, string>;
  /** HA config directory on the hub's filesystem (automations/scripts/scenes.yaml + blueprints/**). */
  config_dir?: string;
  dry_run: boolean;
}
export interface HaImportSection {
  imported: string[];
  skipped: { id: string; alias: string; reason: string; i18n?: HubI18n }[];
  errors: { index: number; alias: string; error: string; i18n?: HubI18n }[];
}
/** A hub text in a list: English `text` + its message key (render with `hubText(x, "text")`). */
export interface HubText {
  text: string;
  i18n?: HubI18n;
}
export interface HaImportResult {
  blueprints?: HaImportSection;
  automations: HaImportSection;
  scripts: HaImportSection;
  scenes: HaImportSection;
  warnings: string[];
  /** The same warnings with message keys (newer hubs). */
  warning_items?: HubText[];
}

// ---------- Statistics / energy ----------

export interface StatMeta {
  entity_id: string;
  name: string;
  unit: string | null;
  state_class: string | null;
  has_mean: boolean;
  has_sum: boolean;
}
export interface StatRow {
  start: string;
  mean?: number | null;
  min?: number | null;
  max?: number | null;
  change?: number | null;
  state?: number | null;
}
export type StatisticsResponse = Record<string, StatRow[]>;

export const ENERGY_KEYS = ["grid_import", "grid_export", "solar", "battery_in", "battery_out", "gas", "water"] as const;
export type EnergyKey = (typeof ENERGY_KEYS)[number];

export type EnergyConfig = Record<EnergyKey | "devices", string[]> & {
  price_per_kwh?: number | null;
  currency?: string | null;
};

interface EnergyPoint {
  start: string;
  value: number;
}
export type EnergyPeriod = "hour" | "day" | "month";
export interface EnergySummary {
  period: EnergyPeriod;
  start: string;
  end: string;
  series: Record<EnergyKey, EnergyPoint[]> & {
    devices: Record<string, EnergyPoint[]>;
  };
  totals: Record<EnergyKey | "self_consumed_solar", number> & {
    cost?: number | null;
  };
  units: { energy: string; gas: string; water: string };
}

// ---------- Plugin registry ----------

export interface RegistryPlugin {
  id: string;
  name: string;
  description: string;
  author?: string | null;
  version: string;
  homepage?: string | null;
  repo?: string | null;
  ref?: string | null;
  archive_url?: string | null;
  sha256?: string | null;
  tags: string[];
  arch?: string[] | null;
  registry: string;
  installed: boolean;
  installed_version?: string | null;
  update_available: boolean;
}
export interface PluginRegistryResponse {
  registries: string[];
  plugins: RegistryPlugin[];
  errors: { registry: string; error: string }[];
}

// ---------- Blueprints ----------

export type BlueprintDomain = "automation" | "script";

interface UseBlueprint {
  path: string;
  input: Dict;
}

/** `{ <type>: options }`, e.g. `{ entity: { filter: [{ domain: "light" }] } }`; null = free form. */
export type Selector = Record<string, Dict | null> | null;

export interface BlueprintInput {
  key: string;
  name: string;
  description?: string;
  default?: unknown;
  selector: Selector;
  section?: string;
  required: boolean;
}

interface BlueprintSection {
  key: string;
  name: string;
  icon?: string;
  description?: string;
  collapsed: boolean;
}

export interface BlueprintSummary {
  domain: BlueprintDomain;
  path: string;
  name: string;
  description: string;
  author: string | null;
  min_version: string | null;
  source_url: string | null;
  builtin: boolean;
  stored: boolean;
  imported_at: string | null;
  input_count: number;
  used_by: string[];
}

export interface Blueprint extends BlueprintSummary {
  inputs: BlueprintInput[];
  sections: BlueprintSection[];
  yaml: string;
  exists?: boolean;
}

export interface BlueprintImportRequest {
  url?: string;
  yaml?: string;
  path?: string;
  overwrite?: boolean;
  dry_run?: boolean;
}

export interface BlueprintImportResult {
  blueprint: Blueprint;
  saved: boolean;
  errors?: { id: string; error: string }[];
}

export interface BlueprintValidation {
  valid: boolean;
  error?: string;
  resolved?: Automation | Script;
}

/** GET /api/tls/status: local HTTPS with the hub's own CA. */
/** `GET /api/system/update`: no-sudo update helper state. */
export interface UpdateStatus {
  helper_installed: boolean;
  staged: boolean;
  version: string;
  last: { state: "installing" | "installed" | "unchanged" | "rejected" | "rolled_back" | "failed"; message: string; at: string; sha256: string; i18n?: HubI18n } | null;
  /** Signed release feed (one-tap updates). */
  release: {
    configured: boolean;
    feed: string | null;
    arch: string | null;
    check: {
      at: string;
      available: { version: string; published: string | null; notes: string | null; size: number } | null;
      error: string | null;
      /** Message key of `error`. */
      i18n?: HubI18n;
    } | null;
  };
  /** Set by POST system/update/install: the version being installed. */
  installing?: string;
  /** Owner's developer switch: uploads without a release signature are accepted. */
  allow_unsigned: boolean;
  /** A release key is configured, so signed uploads can be checked. */
  upload_key: boolean;
}

export interface TlsStatus {
  enabled: boolean;
  port?: number;
  ca_name?: string;
  ca_fingerprint_sha256?: string;
  ca_expires?: string;
  cert_expires?: string;
  names?: string[];
  addresses?: string[];
  urls?: string[];
}

interface BackupConfig {
  enabled: boolean;
  every: "daily" | "weekly";
  /** Local "HH:MM". */
  at: string;
  /** 0 = Monday … 6 = Sunday. */
  weekday: number;
  keep: number;
  encrypted: boolean;
  copy_to?: string | null;
  webdav?: { url: string; username: string; has_password: boolean; allow_local?: boolean } | null;
  next?: string | null;
}

interface BackupStatus {
  last_attempt?: string | null;
  last_ok?: string | null;
  last_name?: string | null;
  last_size?: number | null;
  last_error?: string | null;
  warnings: string[];
  failures: number;
  retry_at?: string | null;
}

export interface BackupInfo {
  name: string;
  size_bytes: number;
  encrypted: boolean;
  created?: string | null;
}

export interface BackupsOverview {
  config: BackupConfig;
  status: BackupStatus;
  backups: BackupInfo[];
  uploaded?: string;
}

/** `password` / `webdav.password`: string sets, null clears, omitted keeps. */
export interface BackupConfigPatch {
  enabled?: boolean;
  every?: "daily" | "weekly";
  at?: string;
  weekday?: number;
  keep?: number;
  password?: string | null;
  copy_to?: string | null;
  webdav?: { url: string; username: string; password?: string | null; allow_local?: boolean } | null;
}

export interface RepairIssue {
  id: string;
  severity: "error" | "warning" | "info";
  title: string;
  description: string;
  entities?: string[];
  fix?: (
    | { kind: "retry"; entry_id: string; label?: string }
    | { kind: "link"; href: string; label: string }
    | { kind: "device"; device_id: string; label?: string }
    | { kind: "entity"; entity_id: string; label?: string }
  ) & { i18n?: HubI18n };
  /** Message keys of title / description (render with `hubText`, lib/i18n.ts). */
  i18n?: HubI18n;
}

/** Public `GET /api/i18n`: start language for this browser + every built-in language. */
export interface I18nInfo {
  locale: string;
  hub: string | null;
  locales: { code: string; name: string; dir: "ltr" | "rtl"; enabled: boolean }[];
}

export interface RepairsReport {
  issues: RepairIssue[];
  ignored: number;
  resolved?: boolean;
}

/** One event of `GET /api/calendars` (the `calendar.get_events` shape): all-day values are `YYYY-MM-DD`, end exclusive. */
export interface CalendarEventWire {
  uid: string;
  summary: string;
  start: string;
  end: string;
  description?: string;
  location?: string;
  rrule?: string;
}

/** A calendar the user can see (`GET /api/calendars`); `events` / `error` only with a window. */
export interface CalendarInfo {
  entity_id: string;
  name: string;
  icon?: string;
  color?: string;
  /** The calendar takes writes and the user may control it. */
  writable: boolean;
  events?: CalendarEventWire[];
  error?: string;
}

// ---------- Selective factory reset (docs/reset.md) ----------

export interface ResetCategory {
  id: string;
  label: string;
  description: string;
  count: number;
  summary: string;
  bytes: number;
  /** Message keys of label / description / summary (render with `hubText`). */
  i18n?: HubI18n;
}

export interface ResetUser {
  id: string;
  name: string;
  username: string;
  role: string;
  is_you: boolean;
}

/** Kept `keep` box + erased `erase` box (`*`: anything erased) → `message`. Never blocks. */
export interface ResetDependency {
  id: string;
  keep: string;
  erase: string;
  count: number;
  message: string;
  i18n?: HubI18n;
}

export interface ResetOutcome {
  ok: boolean;
  at: string;
  erased: string[];
  error?: string | null;
  warnings: string[];
  copy_until?: string | null;
}

export interface ResetPlan {
  hub_name: string;
  allowed_here: boolean;
  methods: ("password" | "totp")[];
  staged: boolean;
  last?: ResetOutcome | null;
  categories: ResetCategory[];
  users: ResetUser[];
  dependencies: ResetDependency[];
}

export interface ResetRequest {
  categories: string[];
  keep_users: string[];
  backup_first: boolean;
  confirm_name: string;
}

export interface ResetStarted {
  restarting: boolean;
  erase: string[];
  keep_users: string[];
  backup?: string | null;
  onboarding: boolean;
  signed_in: boolean;
}

/** A dashboard resource: a JS module defining custom cards (docs/custom-cards.md). */
export interface DashboardResource {
  id: string;
  name: string;
  /** Hub-served module URL (versioned). */
  url: string;
  enabled: boolean;
  source: "upload" | "plugin";
  /** Admins only. */
  plugin?: string;
  size?: number;
  created_at?: string;
  updated_at?: string;
}

/** `GET /api/dashboard_resources`: members get only the enabled resources. */
export interface DashboardResources {
  /** The hub runs in safe mode: no resource loads. */
  safe_mode: boolean;
  /** Admin switch "don't load custom cards". */
  disabled: boolean;
  max_bytes: number;
  resources: DashboardResource[];
  /** Id of the module just uploaded. */
  added?: string;
}
