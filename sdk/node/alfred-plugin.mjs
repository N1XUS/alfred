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
// Protocol: JSON-RPC 2.0, one JSON object per line on stdin/stdout (docs/plugins.md).
// stdout is reserved for the protocol: console.log/info/debug are redirected to stderr.

import { createInterface } from 'node:readline';
import { format } from 'node:util';

export const ENTITY_DOMAINS = new Set(
  `light switch fan cover climate lock media_player sensor binary_sensor button number select
   input_boolean scene script automation camera weather sun person device_tracker siren vacuum
   water_heater humidifier text`.split(/\s+/),
);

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

export class Plugin {
  constructor({ requestTimeout = 30_000 } = {}) {
    this.requestTimeout = requestTimeout;
    this.config = {};
    this.pluginId = null;
    this.hubVersion = null;
    this.configDir = null;

    this._nextId = 1;
    this._pending = new Map(); // id -> { resolve, reject, timer, onResult }
    this._services = new Map(); // "domain.service" -> { fn, desc, announce }
    this._init = null;
    this._shutdownHandlers = [];
    this._configHandlers = [];
    this._subs = new Map(); // subscription -> handler
    this._entities = new Map();
    this._timers = new Set();
    this._stopping = false;

    const out = process.stdout;
    this._write = (line) => out.write(line);
    // Keep stdout clean for the protocol.
    for (const k of ['log', 'info', 'debug']) console[k] = (...a) => process.stderr.write(format(...a) + '\n');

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
   * Handle domain.service ('*' = any service of the domain). fn(call) where
   * call = { domain, service, entity_ids, data, context }; the return value is the response.
   * opts: { name, description, fields, register } — register defaults to true unless the
   * domain is a standard entity domain.
   */
  service(domain, service, fn, opts = {}) {
    const announce = opts.register ?? (!ENTITY_DOMAINS.has(domain) && service !== '*');
    const desc = {
      domain, service,
      name: opts.name ?? service.replace(/_/g, ' ').replace(/^./, (c) => c.toUpperCase()),
      description: opts.description ?? '',
      fields: opts.fields ?? {},
    };
    this._services.set(`${domain}.${service}`, { fn, desc, announce });
    return this;
  }

  // ------------------------------------------------------------- hub API

  /** Register an entity. spec: { domain, unique_id, name, entity_id?, icon?, device?, area?, state?, attributes? } */
  async entity(spec) {
    const { domain, unique_id, name, entity_id, icon, device, area, state, attributes, ...rest } = spec;
    const params = { unique_id, domain, name };
    if (entity_id) params.entity_id = entity_id;
    if (icon) params.icon = icon;
    if (device) params.device = device;
    if (area) params.area = area;
    const attrs = { ...rest, ...(attributes ?? {}) };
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

  /** callService('switch.turn_on', { data?, target?, entity_id? }) → { changed_states, response } */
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

  /** subscribe('state_changed', (event) => ...) — null event type = all. Returns subscription id. */
  async subscribe(eventType, handler) {
    const bind = (r) => this._subs.set(Number(typeof r === 'object' ? r.subscription : r), handler);
    const r = await this.request('subscribe_events', eventType ? { event_type: eventType } : {}, { onResult: bind });
    return Number(typeof r === 'object' ? r.subscription : r);
  }

  async registerService(domain, service, fn, opts = {}) {
    this.service(domain, service, fn, { ...opts, register: true });
    await this.request('register_service', this._services.get(`${domain}.${service}`).desc);
  }

  /** setInterval that is cleared on shutdown and logs errors; runs immediately by default. */
  every(ms, fn, { immediately = true } = {}) {
    const tick = async () => {
      try { await fn(); } catch (e) { this.log.error(`periodic task failed: ${e?.stack ?? e}`); }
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
      this._send({ jsonrpc: '2.0', id, method, params });
    });
  }

  notify(method, params = {}) {
    this._send({ jsonrpc: '2.0', method, params });
  }

  _send(msg) {
    try { this._write(JSON.stringify(msg) + '\n'); } catch { /* hub gone */ }
  }

  async _onLine(line) {
    let msg;
    try { msg = JSON.parse(line); } catch {
      this._send({ jsonrpc: '2.0', id: null, error: { code: -32700, message: 'parse error' } });
      return;
    }
    if (!msg || typeof msg !== 'object') return;
    if (msg.method !== undefined) {
      if (msg.id !== undefined && msg.id !== null) return this._onRequest(msg.id, msg.method, msg.params ?? {});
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
      if (method === 'initialize') {
        result = this._onInitialize(params);
      } else if (method === 'call_service') {
        result = await this._onCallService(params);
      } else if (method === 'shutdown') {
        this._send({ jsonrpc: '2.0', id, result: {} });
        await this._shutdown(0);
        return;
      } else if (method === 'ping') {
        result = {};
      } else {
        throw new RpcError(`method not found: ${method}`, -32601);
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

  async _onCallService(params) {
    const { domain = '', service = '' } = params;
    const entry = this._services.get(`${domain}.${service}`) ?? this._services.get(`${domain}.*`);
    if (!entry) throw new RpcError(`service not handled by plugin: ${domain}.${service}`, -32601);
    let ids = params.entity_ids ?? [];
    if (typeof ids === 'string') ids = [ids];
    return entry.fn({ domain, service, entity_ids: ids, data: params.data ?? {}, context: params.context ?? null });
  }

  async _shutdown(code = 0) {
    if (this._stopping) return;
    this._stopping = true;
    for (const t of this._timers) clearInterval(t);
    for (const h of this._shutdownHandlers) {
      try {
        await Promise.race([h(), new Promise((r) => setTimeout(r, 4000))]);
      } catch (e) { console.error(e); }
    }
    for (const p of this._pending.values()) { clearTimeout(p.timer); p.reject(new RpcError('shutting down')); }
    this._pending.clear();
    // Flush stdout before exiting.
    process.stdout.write('', () => process.exit(code));
  }

  /** Start reading stdin. Runs until `shutdown` or stdin EOF. */
  run() {
    const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
    rl.on('line', (line) => { if (line.trim()) this._onLine(line); });
    rl.on('close', () => this._shutdown(0));
    process.on('SIGTERM', () => this._shutdown(0));
    process.on('SIGINT', () => this._shutdown(0));
    process.stdout.on('error', () => this._shutdown(0)); // EPIPE: hub gone
    process.on('unhandledRejection', (e) => this.log.error(`unhandled rejection: ${e?.stack ?? e}`));
  }
}

export default Plugin;
