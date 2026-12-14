// Alfred process-plugin SDK for Node.js (>= 18). Single file, no dependencies.
//
//   import { Plugin } from './alfred-plugin.mjs';
//   const p = new Plugin();
//   let light;
//   p.onInit(async (config) => {
//     light = await p.entity({ domain: 'light', unique_id: 'desk', name: 'Desk', state: 'off' });
//   });
//   p.service('light', 'turn_on', async (call) => { await light.set('on', { brightness: 255 }); });
//   p.service('light', 'turn_off', async () => { await light.set('off'); });
//   p.run();
//
// SDK v2 (manifest `api = "2"`, `multi_entry = true`): config entries
// (`onSetupEntry`), setup flows (`flowStep`), entity v2 metadata, `setStates`,
// `onDiagnostics`, OAuth2 tokens held by the hub (`oauth2Token`) and
// `requestReauth`. Against a v1 hub the v2 extras are simply unused.
//
// Scope: the hub lets a plugin write only entities it registered. callService, fireEvent,
// subscribe and reading other entities need plugin.toml declarations (`call_services`,
// `fire_events`, `subscribe_events`, `read_states`); undeclared requests reject with an
// error naming the missing entry (docs/plugins.md, "Scope").
//
// Protocol: JSON-RPC 2.0, one JSON object per line on stdin/stdout (docs/plugins.md).
// stdout is reserved for the protocol: console.log/info/debug are redirected to stderr.

import { createInterface } from 'node:readline';
import { format } from 'node:util';

export const VERSION = '0.3.0';
/** Plugin protocol major this SDK speaks. */
export const API_VERSION = 2;

export const ENTITY_DOMAINS = new Set(
  `light switch fan cover climate lock media_player sensor binary_sensor button number select
   input_boolean scene script automation camera weather sun person device_tracker siren vacuum
   water_heater humidifier text`.split(/\s+/),
);

/** Entity metadata a v2 hub takes as first-class `register_entity` fields (v1: attributes). */
export const ENTITY_V2_FIELDS = new Set(
  `device_class unit_of_measurement state_class entity_category translation_key
   supported_features suggested_display_precision options`.split(/\s+/),
);
const ENTITY_V2_FLAGS = ['entry_id', 'has_entity_name', 'suggested_object_id', 'disabled_by_default'];

const INVALID_PARAMS = -32602;
const METHOD_NOT_FOUND = -32601;

export class RpcError extends Error {
  constructor(message, code = -32000, data = undefined) {
    super(message);
    this.code = code;
    this.data = data;
  }
  toJSON() {
    const e = { code: this.code, message: this.message };
    if (this.data !== undefined) e.data = this.data;
    return e;
  }
}

/**
 * Throw from `onSetupEntry` (or a flow) when credentials are rejected: the hub
 * marks the entry `reauth_required` (no retries) and asks the user to Reconnect.
 */
export class AuthFailed extends RpcError {
  constructor(message = 'credentials rejected') {
    super(`reauth required: ${message}`);
  }
}

const stateStr = (v) => {
  if (v === null || v === undefined) return 'unknown';
  if (v === true) return 'on';
  if (v === false) return 'off';
  return String(v);
};

export class Entity {
  constructor(plugin, entityId, uniqueId, domain) {
    this._p = plugin;
    this.entity_id = entityId;
    this.unique_id = uniqueId;
    this.domain = domain;
    this.state = undefined;
    this.attributes = {};
  }

  /** Publish a new state; attributes are merged unless { merge: false } is passed as 3rd arg. */
  async set(state, attributes = {}, { merge = true } = {}) {
    const s = stateStr(state);
    const result = await this._p.setState(this.entity_id, s, attributes, { merge });
    this.state = s;
    this.attributes = merge ? { ...this.attributes, ...attributes } : { ...attributes };
    return result;
  }

  async remove() {
    await this._p.request('remove_entity', { entity_id: this.entity_id });
    this._p._entities.delete(this.entity_id);
  }
}

/** A config entry handed to `onSetupEntry` (v2, `multi_entry`). */
export class Entry {
  constructor(plugin, entryId, title, options) {
    this._p = plugin;
    this.entry_id = entryId;
    this.title = title ?? '';
    this.options = options ?? {};
    this.entities = new Map();
    this.timers = new Set();
    /** Free per-entry state for the plugin. */
    this.data = {};
  }

  /** Register an entity of this entry (unload → unavailable; delete → removed). */
  async entity(spec) {
    const e = await this._p.entity({ ...spec, entry_id: this.entry_id });
    this.entities.set(e.entity_id, e);
    return e;
  }

  /** Periodic task cleared when the entry is unloaded. */
  every(ms, fn, opts) {
    const t = this._p.every(ms, fn, opts);
    this.timers.add(t);
    return t;
  }

  /** Fresh OAuth2 access token of this entry (manifest `[oauth2]`). */
  oauth2Token(opts) { return this._p.oauth2Token(this, opts); }
}

/**
 * One setup flow in progress (`flowStep`). `user` / `discovery` start at step
 * `user`; entry flows (`reauth`, `reconfigure`, `options`) start at the step
 * named like the source and carry `entry` ({entry_id, title, options}); their
 * `createEntry` result is merged into that entry's options (same id).
 */
/** Waits for `promise` at most `ms` (resolves undefined then); the timer never outlives the wait. */
async function withTimeout(promise, ms) {
  let timer;
  try {
    return await Promise.race([promise, new Promise((r) => { timer = setTimeout(r, ms); })]);
  } finally {
    clearTimeout(timer);
  }
}

function withStep(r, title, totalSteps) {
  if (title) r.title = title;
  if (totalSteps) r.total_steps = totalSteps;
  return r;
}

export class Flow {
  constructor(flowId, source, discovery, entries, entry = null) {
    this.flow_id = flowId;
    this.source = source ?? 'user';
    this.discovery = discovery ?? {};
    this.entries = entries ?? [];
    this.entry = entry ?? null;
    /** Kept between steps. */
    this.context = {};
  }

  /** An existing entry has `options[key] === value`. */
  configured(key, value) {
    return this.entries.some((e) => (e.options ?? {})[key] === value);
  }

  /** Entry flows: finish by merging `data` into the entry's options. */
  updateEntry(data) { return Flow.createEntry(this.entry?.title || 'Entry', data); }

  /**
   * A form. Multi-step: `lastStep` (submit finishes: "Add" instead of "Next"), `title` (step header),
   * `totalSteps` ("Step 2 of 3"). The hub keeps earlier steps for Back and the values typed on errors.
   */
  static form(stepId, schema, { errors, description, lastStep, title, totalSteps } = {}) {
    const r = { type: 'form', step_id: stepId, schema: schema ?? { type: 'object', properties: {} } };
    if (errors && Object.keys(errors).length) r.errors = errors;
    if (description) r.description = description;
    if (lastStep !== undefined) r.last_step = lastStep;
    return withStep(r, title, totalSteps);
  }
  /**
   * A menu: `options` = `['a', 'b']`, `[{id, label}]` or `{a: 'Label'}` (shown sorted by id); the pick is the next step id
   * (its `flowStep` runs with `input` null).
   */
  static menu(stepId, options, { description, title, totalSteps } = {}) {
    const r = { type: 'menu', step_id: stepId, options };
    if (description) r.description = description;
    return withStep(r, title, totalSteps);
  }
  static progress(stepId, action = '', { description } = {}) {
    const r = { type: 'progress', step_id: stepId, progress_action: action };
    if (description) r.description = description;
    return r;
  }
  static external(stepId, url, { description } = {}) {
    const r = { type: 'external', step_id: stepId, url };
    if (description) r.description = description;
    return r;
  }
  static createEntry(title, data = {}) { return { type: 'create_entry', title, data }; }
  static abort(reason, description) {
    const r = { type: 'abort', reason };
    if (description) r.description = description;
    return r;
  }
}

export class Plugin {
  /**
   * opts: { requestTimeout (ms), input, output } — input/output default to
   * process.stdin/stdout (tests pass streams; then the process never exits).
   */
  constructor({ requestTimeout = 30_000, input, output } = {}) {
    this.requestTimeout = requestTimeout;
    this.config = {};
    this.pluginId = null;
    this.hubVersion = null;
    this.hubApi = 1;
    this.configDir = null;
    /** Config entries set up (v2): entry_id → Entry. */
    this.entries = new Map();

    this._nextId = 1;
    this._pending = new Map(); // id -> { resolve, reject, timer, onResult }
    this._services = new Map(); // "domain.service" -> { fn, desc, announce }
    this._init = null;
    this._shutdownHandlers = [];
    this._configHandlers = [];
    this._setupEntry = null;
    this._unloadEntry = null;
    this._diagnostics = null;
    this._flowSteps = new Map();
    this._flows = new Map();
    this._subs = new Map(); // subscription -> handler
    this._entities = new Map();
    this._timers = new Set();
    this._inflight = new Map(); // request id -> promise (finished before exit)
    this._stopping = false;
    this._input = input ?? process.stdin;
    this._ownProcess = !output;
    const out = output ?? process.stdout;
    this._out = out;
    this._write = (line, cb) => out.write(line, cb);
    // Keep stdout clean for the protocol.
    if (this._ownProcess) for (const k of ['log', 'info', 'debug']) console[k] = (...a) => process.stderr.write(format(...a) + '\n');

    const emit = (level) => (...a) => this.notify('log', { level, message: format(...a) });
    this.log = { debug: emit('debug'), info: emit('info'), warn: emit('warn'), warning: emit('warn'), error: emit('error') };
    this.store = {
      get: async (key, dflt = undefined) => {
        let r = await this.request('store_get', { key });
        // Hub may answer with the raw value or { value }.
        if (r && typeof r === 'object' && !Array.isArray(r) && Object.keys(r).length === 1 && 'value' in r) r = r.value;
        return r === null || r === undefined ? dflt : r;
      },
      set: async (key, value) => {
        await this.request('store_set', { key, value });
      },
    };
  }

  // ------------------------------------------------------------- handler registration

  /** fn(config) — runs once after `initialize` has been answered. */
  onInit(fn) { this._init = fn; return this; }
  /** fn() — runs on `shutdown`, stdin EOF or SIGTERM. */
  onShutdown(fn) { this._shutdownHandlers.push(fn); return this; }
  /** fn(config) — user changed options. */
  onConfigUpdated(fn) { this._configHandlers.push(fn); return this; }
  /**
   * fn(entry: Entry) — v2: set up one config entry (register its entities with
   * entry.entity(...)). Throw to fail (the hub retries with back-off; throw
   * AuthFailed for rejected credentials).
   */
  onSetupEntry(fn) { this._setupEntry = fn; return this; }
  /** fn(entry) — extra cleanup; the SDK already clears entry.every timers. */
  onUnloadEntry(fn) { this._unloadEntry = fn; return this; }
  /** fn(entry | null) → object — "Download diagnostics" data (the hub redacts again). */
  onDiagnostics(fn) { this._diagnostics = fn; return this; }
  /**
   * fn(flow: Flow, input | null) → Flow.form/menu/progress/external/createEntry/abort.
   * `input` is null when the step is shown. Needs `config_flow = true`.
   */
  flowStep(stepId, fn) { this._flowSteps.set(stepId, fn); return this; }

  /**
   * Handle domain.service ('*' = any service of the domain). fn(call) where
   * call = { domain, service, entity_ids, data, context }; the return value is the response.
   * opts: { name, description, fields, register, access } — register defaults to true unless the
   * domain is a standard entity domain. access: who may call it — 'control' (anyone who may
   * operate its targets), 'configure', 'admin' (the hub's default when omitted) or 'sensitive'.
   */
  service(domain, service, fn, opts = {}) {
    const announce = opts.register ?? (!ENTITY_DOMAINS.has(domain) && service !== '*');
    const desc = {
      domain, service,
      name: opts.name ?? service.replace(/_/g, ' ').replace(/^./, (c) => c.toUpperCase()),
      description: opts.description ?? '',
      fields: opts.fields ?? {},
    };
    if (opts.access) desc.access = opts.access;
    this._services.set(`${domain}.${service}`, { fn, desc, announce });
    return this;
  }

  // ------------------------------------------------------------- hub API

  /**
   * Register an entity. spec: { domain, unique_id, name, entity_id?, icon?, device?, area?,
   * state?, attributes?, entry_id?, has_entity_name?, suggested_object_id?,
   * disabled_by_default?, device_class?, unit_of_measurement?, state_class?, ... }.
   * v2 metadata goes to a v2 hub as first-class fields, to a v1 hub as attributes.
   */
  async entity(spec) {
    const { domain, unique_id, name, entity_id, icon, device, area, state, attributes, ...rest } = spec;
    const params = { unique_id, domain, name };
    const attrs = { ...(attributes ?? {}) };
    for (const [k, v] of Object.entries(rest)) {
      if (v === undefined || v === null) continue;
      if (this.hubApi >= 2 && (ENTITY_V2_FIELDS.has(k) || ENTITY_V2_FLAGS.includes(k))) params[k] = v;
      else if (!ENTITY_V2_FLAGS.includes(k)) attrs[k] = v;
    }
    if (entity_id) params.entity_id = entity_id;
    if (icon) params.icon = icon;
    if (device) params.device = device;
    if (area) params.area = area;
    if (Object.keys(attrs).length) params.attributes = attrs;
    if (state !== undefined && state !== null) params.state = stateStr(state);
    const r = await this.request('register_entity', params);
    const e = new Entity(this, typeof r === 'object' ? r.entity_id : String(r), unique_id, domain);
    e.state = params.state;
    e.attributes = attrs;
    this._entities.set(e.entity_id, e);
    return e;
  }

  async setState(entityId, state, attributes = {}, { merge = true } = {}) {
    const params = { entity_id: entityId, state: stateStr(state), merge };
    if (attributes && Object.keys(attributes).length) params.attributes = attributes;
    return this.request('set_state', params);
  }

  /**
   * Publish many states in one call (v2 hub; one call each on v1). Items:
   * [entity, state, attrs?] or { entity_id, state, attributes? } (entity = Entity or id).
   * Returns { count, errors: [{ entity_id, error }] }.
   */
  async setStates(states) {
    const items = states.map((it) => {
      if (!Array.isArray(it)) return { ...it, state: stateStr(it.state) };
      const [ent, st, attrs] = it;
      const item = { entity_id: typeof ent === 'string' ? ent : ent.entity_id, state: stateStr(st) };
      if (attrs && Object.keys(attrs).length) item.attributes = attrs;
      return item;
    });
    if (this.hubApi < 2) {
      for (const it of items) await this.setState(it.entity_id, it.state, it.attributes);
      return { count: items.length, errors: [] };
    }
    return this.request('set_states', { states: items });
  }

  /** callService('switch.turn_on', { data?, target?, entity_id? }) → { changed_states, response }. Needs `call_services`. */
  async callService(name, { data = {}, target, entity_id } = {}) {
    const i = name.indexOf('.');
    if (i < 1) throw new Error("service must be 'domain.service'");
    const params = { domain: name.slice(0, i), service: name.slice(i + 1), data };
    if (entity_id !== undefined) target = { ...(target ?? {}), entity_id };
    if (target) params.target = target;
    return this.request('call_service', params);
  }

  getState(entityId) { return this.request('get_state', { entity_id: entityId }); }
  getStates(domain) { return this.request('get_states', domain ? { domain } : {}); }
  fireEvent(eventType, data = {}) { return this.request('fire_event', { event_type: eventType, data }); }

  /** subscribe('state_changed', (event) => ...) — null event type = all (`subscribe_events = ["*"]`). Returns subscription id. */
  async subscribe(eventType, handler) {
    const bind = (r) => this._subs.set(Number(typeof r === 'object' ? r.subscription : r), handler);
    const r = await this.request('subscribe_events', eventType ? { event_type: eventType } : {}, { onResult: bind });
    return Number(typeof r === 'object' ? r.subscription : r);
  }

  async registerService(domain, service, fn, opts = {}) {
    this.service(domain, service, fn, { ...opts, register: true });
    await this.request('register_service', this._services.get(`${domain}.${service}`).desc);
  }

  /**
   * Fresh OAuth2 access token (manifest `[oauth2]`) of an entry (Entry or id)
   * or of a setup flow after the hub's sign-in step (Flow). The hub refreshes
   * and stores tokens; refresh token and client secret never reach the plugin.
   * opts: { forceRefresh } — after the API answered 401.
   */
  async oauth2Token(target, { forceRefresh = false } = {}) {
    const params = target instanceof Flow
      ? { flow_id: target.flow_id }
      : { entry_id: typeof target === 'string' ? target : target.entry_id };
    if (forceRefresh) params.force_refresh = true;
    const r = await this.request('oauth2_token', params);
    return r.access_token;
  }

  /** A running entry's credentials stopped working: it waits for the user's Reconnect. */
  async requestReauth(entry, message = '') {
    await this.request('request_reauth', { entry_id: typeof entry === 'string' ? entry : entry.entry_id, message });
  }

  /**
   * setInterval that is cleared on shutdown and logs errors; runs immediately by default.
   * A tick is skipped while the previous run is still going (slow polls never overlap).
   */
  every(ms, fn, { immediately = true } = {}) {
    let running = false;
    const tick = async () => {
      if (running) return;
      running = true;
      try { await fn(); } catch (e) { this.log.error(`periodic task failed: ${e?.stack ?? e}`); } finally { running = false; }
    };
    const t = setInterval(tick, ms);
    this._timers.add(t);
    if (immediately) tick();
    return t;
  }

  // ------------------------------------------------------------- JSON-RPC core

  request(method, params = {}, { timeout = this.requestTimeout, onResult } = {}) {
    const id = this._nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this._pending.delete(id);
        reject(new RpcError(`timeout waiting for hub reply to ${method}`));
      }, timeout);
      this._pending.set(id, { resolve, reject, timer, onResult });
      // A failed write (hub gone, stream closed) fails the request now, not after the timeout.
      this._send({ jsonrpc: '2.0', id, method, params }, (e) => {
        const p = this._pending.get(id);
        if (!p) return;
        this._pending.delete(id);
        clearTimeout(p.timer);
        reject(new RpcError(`cannot send ${method} to hub: ${e?.message ?? e}`));
      });
    });
  }

  notify(method, params = {}) {
    this._send({ jsonrpc: '2.0', method, params });
  }

  /** onError(e): the line could not be written (thrown, or reported by the stream later). */
  _send(msg, onError) {
    const cb = (e) => { if (e) onError?.(e); };
    try { this._write(JSON.stringify(msg) + '\n', cb); } catch (e) { cb(e); /* hub gone */ }
  }

  async _onLine(line) {
    let msg;
    try { msg = JSON.parse(line); } catch {
      this._send({ jsonrpc: '2.0', id: null, error: { code: -32700, message: 'parse error' } });
      return;
    }
    if (!msg || typeof msg !== 'object') return;
    if (msg.method !== undefined) {
      if (msg.id !== undefined && msg.id !== null) {
        const run = this._onRequest(msg.id, msg.method, msg.params ?? {}).finally(() => this._inflight.delete(msg.id));
        this._inflight.set(msg.id, run);
        return run;
      }
      return this._onNotification(msg.method, msg.params ?? {});
    }
    const p = this._pending.get(msg.id);
    if (!p) return;
    this._pending.delete(msg.id);
    clearTimeout(p.timer);
    if (msg.error) {
      p.reject(new RpcError(msg.error.message ?? 'error', msg.error.code ?? -32000, msg.error.data));
    } else {
      try { p.onResult?.(msg.result); } catch (e) { console.error(e); }
      p.resolve(msg.result);
    }
  }

  async _onRequest(id, method, params) {
    try {
      let result;
      switch (method) {
        case 'initialize': result = this._onInitialize(params); break;
        case 'call_service': result = await this._onCallService(params); break;
        case 'shutdown':
          this._send({ jsonrpc: '2.0', id, result: {} });
          await this._shutdown(0, id);
          return;
        case 'ping': result = {}; break;
        case 'setup_entry': result = await this._onSetupEntry(params); break;
        case 'unload_entry': result = await this._onUnloadEntry(params); break;
        case 'flow_start': {
          const flow = new Flow(params.flow_id ?? '', params.source, params.discovery, params.entries, params.entry);
          this._flows.set(flow.flow_id, flow);
          result = await this._runFlow(flow, params.step_id || 'user', null);
          break;
        }
        case 'flow_step': {
          const flow = this._flows.get(params.flow_id ?? '');
          if (!flow) throw new RpcError('unknown flow (plugin restarted?)', INVALID_PARAMS);
          if (params.entries) flow.entries = params.entries;
          result = await this._runFlow(flow, params.step_id ?? '', params.input ?? null);
          break;
        }
        case 'diagnostics': {
          const entry = this.entries.get(params.entry_id ?? '') ?? null;
          result = this._diagnostics ? await this._diagnostics(entry) : {};
          break;
        }
        default:
          throw new RpcError(`method not found: ${method}`, METHOD_NOT_FOUND);
      }
      this._send({ jsonrpc: '2.0', id, result: result ?? null });
    } catch (e) {
      if (!(e instanceof RpcError)) console.error(e);
      const err = e instanceof RpcError ? e.toJSON() : { code: -32000, message: `${e?.name ?? 'Error'}: ${e?.message ?? e}` };
      this._send({ jsonrpc: '2.0', id, error: err });
    }
  }

  async _onNotification(method, params) {
    try {
      if (method === 'event') {
        const h = this._subs.get(params.subscription);
        if (h) await h(params.event);
      } else if (method === 'flow_abort') {
        this._flows.delete(params.flow_id ?? '');
      } else if (method === 'config_updated') {
        this.config = params.config ?? {};
        for (const h of this._configHandlers) await h(this.config);
      }
    } catch (e) {
      if (!this._stopping) this.log.error(`error handling ${method}: ${e?.stack ?? e}`);
    }
  }

  _onInitialize(params) {
    this.config = params.config ?? {};
    this.hubApi = Number(params.api ?? 1) || 1;
    this.pluginId = params.plugin_id ?? null;
    this.hubVersion = params.hub_version ?? null;
    this.configDir = params.config_dir ?? null;
    // Answer first, then run the user's init (so registering entities in it never waits on
    // the hub accepting requests before the initialize response).
    if (this._init) {
      setImmediate(async () => {
        try { await this._init(this.config); } catch (e) {
          this.log.error(`onInit failed: ${e?.stack ?? e}`);
          await this._shutdown(1);
        }
      });
    }
    return { services: [...this._services.values()].filter((s) => s.announce).map((s) => s.desc) };
  }

  async _onSetupEntry(params) {
    if (!this._setupEntry) throw new RpcError('plugin has no onSetupEntry handler', METHOD_NOT_FOUND);
    const entry = new Entry(this, params.entry_id, params.title, params.options);
    const old = this.entries.get(entry.entry_id);
    if (old) await this._unload(old);
    this.entries.set(entry.entry_id, entry);
    try {
      await this._setupEntry(entry);
    } catch (e) {
      this.entries.delete(entry.entry_id);
      await this._unload(entry);
      throw e;
    }
    return {};
  }

  async _unload(entry) {
    for (const t of entry.timers) { clearInterval(t); this._timers.delete(t); }
    entry.timers.clear();
    if (this._unloadEntry) await this._unloadEntry(entry);
  }

  async _onUnloadEntry(params) {
    const entry = this.entries.get(params.entry_id ?? '');
    if (entry) {
      this.entries.delete(entry.entry_id);
      await this._unload(entry);
    }
    return {};
  }

  async _runFlow(flow, stepId, input) {
    const fn = this._flowSteps.get(stepId);
    if (!fn) {
      this._flows.delete(flow.flow_id);
      throw new RpcError(`unknown flow step: ${stepId}`, INVALID_PARAMS);
    }
    let r;
    try {
      r = await fn(flow, input);
      if (!r || typeof r !== 'object' || !r.type) throw new RpcError(`flow step ${stepId} must return Flow.form/menu/... (got ${JSON.stringify(r)})`);
    } catch (e) {
      // The hub aborts a flow whose step failed: forget it here too.
      this._flows.delete(flow.flow_id);
      throw e;
    }
    if (r.type === 'create_entry' || r.type === 'abort') this._flows.delete(flow.flow_id);
    return r;
  }

  async _onCallService(params) {
    const { domain = '', service = '' } = params;
    const entry = this._services.get(`${domain}.${service}`) ?? this._services.get(`${domain}.*`);
    if (!entry) throw new RpcError(`service not handled by plugin: ${domain}.${service}`, METHOD_NOT_FOUND);
    let ids = params.entity_ids ?? [];
    if (typeof ids === 'string') ids = [ids];
    return entry.fn({ domain, service, entity_ids: ids, data: params.data ?? {}, context: params.context ?? null });
  }

  async _shutdown(code = 0, selfId = undefined) {
    if (this._stopping) return;
    this._stopping = true;
    // Answer requests that arrived before the shutdown (and let onInit start).
    await new Promise((r) => setImmediate(r));
    await withTimeout(Promise.allSettled([...this._inflight].filter(([id]) => id !== selfId).map(([, run]) => run)), 4000);
    for (const t of this._timers) clearInterval(t);
    for (const h of this._shutdownHandlers) {
      try {
        await withTimeout(h(), 4000);
      } catch (e) { console.error(e); }
    }
    for (const p of this._pending.values()) { clearTimeout(p.timer); p.reject(new RpcError('shutting down')); }
    this._pending.clear();
    this._rl?.close();
    this._done?.(code);
    // Flush stdout before exiting.
    if (this._ownProcess) process.stdout.write('', () => process.exit(code));
  }

  /** Start reading the input. Resolves with the exit code on `shutdown` or EOF. */
  run() {
    const done = new Promise((r) => { this._done = r; });
    const rl = createInterface({ input: this._input, crlfDelay: Infinity });
    this._rl = rl;
    rl.on('line', (line) => { if (line.trim()) this._onLine(line); });
    rl.on('close', () => this._shutdown(0));
    if (this._ownProcess) {
      process.on('SIGTERM', () => this._shutdown(0));
      process.on('SIGINT', () => this._shutdown(0));
      process.stdout.on('error', () => this._shutdown(0)); // EPIPE: hub gone
      process.on('unhandledRejection', (e) => this.log.error(`unhandled rejection: ${e?.stack ?? e}`));
    }
    return done;
  }
}

export default Plugin;
