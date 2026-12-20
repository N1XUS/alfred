// Node SDK tests: node --test sdk/node/test/   (no dependencies)
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { PassThrough, Writable } from 'node:stream';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { Plugin, Flow, AuthFailed, RpcError } from '../alfred-plugin.mjs';

/** In-process fake hub: talks to a Plugin over two streams. */
function fakeHub(plugin) {
  const toPlugin = new PassThrough();
  const fromPlugin = new PassThrough();
  const p = plugin(toPlugin, fromPlugin);
  const done = p.run();
  const queue = [];
  const waiters = [];
  let buf = '';
  fromPlugin.on('data', (chunk) => {
    buf += chunk;
    let i;
    while ((i = buf.indexOf('\n')) >= 0) {
      const msg = JSON.parse(buf.slice(0, i));
      buf = buf.slice(i + 1);
      const w = waiters.shift();
      if (w) w(msg); else queue.push(msg);
    }
  });
  const next = () => (queue.length ? Promise.resolve(queue.shift()) : new Promise((r) => waiters.push(r)));
  let id = 1000;
  const hub = {
    p,
    done,
    next,
    send: (msg) => toPlugin.write(JSON.stringify(msg) + '\n'),
    /** Hub → plugin request; answers hub-bound requests with `answer(msg)` meanwhile. */
    async call(method, params = {}, answer = () => ({})) {
      const rid = ++id;
      hub.send({ jsonrpc: '2.0', id: rid, method, params });
      for (;;) {
        const m = await next();
        if (m.id === rid && m.method === undefined) return m;
        if (m.method !== undefined && m.id !== undefined) {
          hub.requests.push(m);
          const r = await answer(m);
          if (r instanceof Error) hub.send({ jsonrpc: '2.0', id: m.id, error: { code: -32000, message: r.message } });
          else hub.send({ jsonrpc: '2.0', id: m.id, result: r });
        } else if (m.method !== undefined) hub.notes.push(m);
      }
    },
    requests: [],
    notes: [],
    close: () => toPlugin.end(),
  };
  return hub;
}

const mk = (setup) => fakeHub((input, output) => { const p = new Plugin({ input, output, requestTimeout: 2000 }); setup(p); return p; });

test('v2 entries: setup, entity v2 fields, setStates, unload, diagnostics', async () => {
  let ticks = 0;
  const hub = mk((p) => {
    p.onSetupEntry(async (entry) => {
      if (entry.options.host === 'bad') throw new Error('cannot reach bad');
      if (entry.options.host === 'locked') throw new AuthFailed('wrong key');
      const t = await entry.entity({ domain: 'sensor', unique_id: `${entry.entry_id}-t`, name: 'Temp', device_class: 'temperature', unit_of_measurement: '°C', state_class: 'measurement', has_entity_name: true, room: 'lab', state: 21.5 });
      await p.setStates([[t, 22], { entity_id: 'sensor.other', state: true, attributes: { a: 1 } }]);
      entry.every(5, () => { ticks += 1; }, { immediately: false });
    });
    p.onDiagnostics(async (entry) => ({ entry: entry?.title ?? null, entities: entry ? [...entry.entities.keys()] : [] }));
  });
  const init = await hub.call('initialize', { api: 2, plugin_id: 'demo', config: {} });
  assert.deepEqual(init.result, { services: [] });
  assert.equal(hub.p.hubApi, 2);

  const answer = (m) => (m.method === 'register_entity' ? { entity_id: 'sensor.temp' } : m.method === 'set_states' ? { count: m.params.states.length, errors: [] } : {});
  const ok = await hub.call('setup_entry', { entry_id: 'e1', title: 'Lab', options: { host: 'h' } }, answer);
  assert.deepEqual(ok.result, {});
  const reg = hub.requests.find((m) => m.method === 'register_entity');
  assert.equal(reg.params.entry_id, 'e1');
  assert.equal(reg.params.device_class, 'temperature');
  assert.equal(reg.params.unit_of_measurement, '°C');
  assert.equal(reg.params.has_entity_name, true);
  assert.equal(reg.params.state, '21.5');
  assert.deepEqual(reg.params.attributes, { room: 'lab' }, 'non-v2 keys stay attributes');
  const ss = hub.requests.find((m) => m.method === 'set_states');
  assert.deepEqual(ss.params.states, [{ entity_id: 'sensor.temp', state: '22' }, { entity_id: 'sensor.other', state: 'on', attributes: { a: 1 } }]);
  assert.deepEqual([...hub.p.entries.keys()], ['e1']);

  const bad = await hub.call('setup_entry', { entry_id: 'e2', title: 'X', options: { host: 'bad' } }, answer);
  assert.match(bad.error.message, /cannot reach bad/);
  const locked = await hub.call('setup_entry', { entry_id: 'e3', title: 'Y', options: { host: 'locked' } }, answer);
  assert.match(locked.error.message, /^reauth required: wrong key/);
  assert.deepEqual([...hub.p.entries.keys()], ['e1'], 'failed entries are not kept');

  const diag = await hub.call('diagnostics', { entry_id: 'e1' });
  assert.deepEqual(diag.result, { entry: 'Lab', entities: ['sensor.temp'] });
  await new Promise((r) => setTimeout(r, 30));
  assert.ok(ticks > 0, 'entry timer runs');
  await hub.call('unload_entry', { entry_id: 'e1' });
  const after = ticks;
  await new Promise((r) => setTimeout(r, 30));
  assert.equal(ticks, after, 'unload clears entry timers');
  assert.equal(hub.p.entries.size, 0);
  hub.close();
  assert.equal(await hub.done, 0);
});

test('v1 hub: v2 metadata becomes attributes, setStates falls back to set_state', async () => {
  const hub = mk((p) => p.onInit(async () => {
    const e = await p.entity({ domain: 'sensor', unique_id: 'u', name: 'U', device_class: 'power', entry_id: 'ignored' });
    await p.setStates([[e, 5]]);
  }));
  await hub.call('initialize', { config: {} });
  assert.equal(hub.p.hubApi, 1);
  const reg = await hub.next();
  assert.equal(reg.method, 'register_entity');
  assert.deepEqual(reg.params.attributes, { device_class: 'power' });
  assert.equal(reg.params.entry_id, undefined);
  hub.send({ jsonrpc: '2.0', id: reg.id, result: { entity_id: 'sensor.u' } });
  const set = await hub.next();
  assert.equal(set.method, 'set_state');
  assert.deepEqual([set.params.entity_id, set.params.state], ['sensor.u', '5']);
  hub.send({ jsonrpc: '2.0', id: set.id, result: {} });
  hub.close();
  await hub.done;
});

test('flows: user flow with context, entry flows start at their source, abort forgets', async () => {
  const hub = mk((p) => {
    p.flowStep('user', async (flow, input) => {
      if (!input) return Flow.form('user', { type: 'object', properties: { host: { type: 'string' } } });
      if (flow.configured('host', input.host)) return Flow.abort('already_configured');
      flow.context.host = input.host;
      return Flow.menu('user', { go: 'Go on' }, { title: 'How next', totalSteps: 2 });
    });
    p.flowStep('go', async (flow) => Flow.createEntry('Box', { host: flow.context.host }));
    p.flowStep('reconfigure', async (flow, input) => (input ? flow.updateEntry({ host: input.host }) : Flow.form('reconfigure', {}, { lastStep: true, description: `Now ${flow.entry.options.host}`, title: 'Address', totalSteps: 1 })));
  });
  await hub.call('initialize', { api: 2 });
  const f = await hub.call('flow_start', { flow_id: 'f1', source: 'user', entries: [{ entry_id: 'x', options: { host: 'taken' } }] });
  assert.equal(f.result.type, 'form');
  const dup = await hub.call('flow_step', { flow_id: 'f1', step_id: 'user', input: { host: 'taken' } });
  assert.equal(dup.result.reason, 'already_configured');
  const gone = await hub.call('flow_step', { flow_id: 'f1', step_id: 'user', input: {} });
  assert.equal(gone.error.code, -32602, 'aborted flows are forgotten');

  await hub.call('flow_start', { flow_id: 'f2', source: 'user' });
  const menu = await hub.call('flow_step', { flow_id: 'f2', step_id: 'user', input: { host: '10.0.0.9' } });
  assert.deepEqual(menu.result, { type: 'menu', step_id: 'user', options: { go: 'Go on' }, title: 'How next', total_steps: 2 });
  const made = await hub.call('flow_step', { flow_id: 'f2', step_id: 'go', input: null });
  assert.deepEqual(made.result, { type: 'create_entry', title: 'Box', data: { host: '10.0.0.9' } });

  const entry = { entry_id: 'e1', title: 'Box', options: { host: 'old' } };
  const rc = await hub.call('flow_start', { flow_id: 'f3', source: 'reconfigure', step_id: 'reconfigure', entry });
  assert.deepEqual(rc.result, { type: 'form', step_id: 'reconfigure', schema: {}, description: 'Now old', last_step: true, title: 'Address', total_steps: 1 });
  const saved = await hub.call('flow_step', { flow_id: 'f3', step_id: 'reconfigure', input: { host: 'new' } });
  assert.deepEqual(saved.result, { type: 'create_entry', title: 'Box', data: { host: 'new' } });

  await hub.call('flow_start', { flow_id: 'f4', source: 'user' });
  hub.send({ jsonrpc: '2.0', method: 'flow_abort', params: { flow_id: 'f4' } });
  const unknown = await hub.call('flow_step', { flow_id: 'f4', step_id: 'user', input: {} });
  assert.equal(unknown.error.code, -32602);
  const noStep = await hub.call('flow_start', { flow_id: 'f5', source: 'reauth', step_id: 'reauth', entry });
  assert.match(noStep.error.message, /unknown flow step: reauth/);
  hub.close();
  await hub.done;
});

test('oauth2 tokens and reauth requests go through the hub', async () => {
  let flowToken;
  const hub = mk((p) => {
    p.flowStep('user', async (flow) => { flowToken = await p.oauth2Token(flow); return Flow.createEntry('Acct', {}); });
    p.onSetupEntry(async (entry) => { entry.data.token = await entry.oauth2Token(); });
    p.service('demo', 'refresh', async () => ({ token: await p.oauth2Token('e1', { forceRefresh: true }) }));
    p.service('demo', 'lost', async () => { await p.requestReauth(p.entries.get('e1'), '401 from cloud'); });
  });
  await hub.call('initialize', { api: 2 });
  const tokens = (m) => {
    if (m.method === 'request_reauth') return {};
    if (m.params.flow_id) return { access_token: 'flow-tok', token_type: 'Bearer' };
    return { access_token: m.params.force_refresh ? 'fresh' : 'tok', token_type: 'Bearer', expires_at: 1 };
  };
  await hub.call('flow_start', { flow_id: 'f1', source: 'user' }, tokens);
  assert.equal(flowToken, 'flow-tok');
  await hub.call('setup_entry', { entry_id: 'e1', title: 'Acct', options: {} }, tokens);
  assert.equal(hub.p.entries.get('e1').data.token, 'tok');
  const r = await hub.call('call_service', { domain: 'demo', service: 'refresh' }, tokens);
  assert.deepEqual(r.result, { token: 'fresh' });
  await hub.call('call_service', { domain: 'demo', service: 'lost' }, tokens);
  const asks = hub.requests.map((m) => [m.method, m.params]);
  assert.deepEqual(asks, [
    ['oauth2_token', { flow_id: 'f1' }],
    ['oauth2_token', { entry_id: 'e1' }],
    ['oauth2_token', { entry_id: 'e1', force_refresh: true }],
    ['request_reauth', { entry_id: 'e1', message: '401 from cloud' }],
  ]);
  // A hub error reaches the caller as RpcError.
  const failing = mk((p) => p.service('demo', 'x', async () => p.oauth2Token('nope')));
  await failing.call('initialize', { api: 2 });
  const err = await failing.call('call_service', { domain: 'demo', service: 'x' }, () => new Error('entry nope does not belong to this plugin'));
  assert.match(err.error.message, /does not belong/);
  assert.ok(new AuthFailed('x') instanceof RpcError);
  hub.close();
  failing.close();
  await Promise.all([hub.done, failing.done]);
});

test('real process: stdout carries only protocol, console.log goes to stderr, shutdown exits 0', async () => {
  const sdk = fileURLToPath(new URL('../alfred-plugin.mjs', import.meta.url));
  const src = `import { Plugin } from ${JSON.stringify(sdk)};
const p = new Plugin();
p.onInit(() => console.log('hello from init'));
p.service('demo', 'echo', async (c) => c.data);
p.run();`;
  const child = spawn(process.execPath, ['--input-type=module', '-e', src], { stdio: ['pipe', 'pipe', 'pipe'] });
  let out = '';
  let err = '';
  child.stdout.on('data', (d) => { out += d; });
  child.stderr.on('data', (d) => { err += d; });
  const write = (m) => child.stdin.write(JSON.stringify(m) + '\n');
  write({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { api: 2 } });
  write({ jsonrpc: '2.0', id: 2, method: 'call_service', params: { domain: 'demo', service: 'echo', data: { a: 1 } } });
  write({ jsonrpc: '2.0', id: 3, method: 'shutdown', params: {} });
  const code = await new Promise((r) => child.on('exit', r));
  assert.equal(code, 0);
  const lines = out.trim().split('\n').map((l) => JSON.parse(l));
  assert.deepEqual(lines.find((l) => l.id === 1).result.services.map((s) => s.service), ['echo']);
  assert.deepEqual(lines.find((l) => l.id === 2).result, { a: 1 });
  assert.ok(lines.every((l) => l.jsonrpc === '2.0'));
  assert.match(err, /hello from init/);
});

test('every: a slow async poll never overlaps itself', async () => {
  const hub = mk(() => {});
  await hub.call('initialize', { api: 2 });
  let running = 0;
  let maxRunning = 0;
  let runs = 0;
  const t = hub.p.every(5, async () => {
    running += 1;
    runs += 1;
    maxRunning = Math.max(maxRunning, running);
    await new Promise((r) => setTimeout(r, 30));
    running -= 1;
  });
  await new Promise((r) => setTimeout(r, 100));
  clearInterval(t);
  assert.equal(maxRunning, 1, 'ticks during a run are skipped');
  assert.ok(runs >= 2, 'later ticks run again once the previous run finished');
  hub.close();
  await hub.done;
});

test('request: a failed write rejects at once instead of waiting for the timeout', async () => {
  const output = new Writable({ write(_chunk, _enc, cb) { cb(new Error('EPIPE')); } });
  output.on('error', () => {});
  const p = new Plugin({ input: new PassThrough(), output, requestTimeout: 10_000 });
  const started = Date.now();
  await assert.rejects(p.request('get_state', { entity_id: 'x' }), (e) => e instanceof RpcError && /cannot send get_state/.test(e.message));
  // A synchronous throw from the writer is handled the same way.
  p._write = () => { throw new Error('gone'); };
  await assert.rejects(p.getState('y'), /cannot send get_state to hub: gone/);
  assert.ok(Date.now() - started < 1000, 'no full-timeout wait');
  assert.equal(p._pending.size, 0, 'nothing left pending');
});

test('flows: a step that throws is forgotten', async () => {
  const hub = mk((p) => {
    p.flowStep('user', async (_flow, input) => {
      if (input?.boom) throw new Error('step crashed');
      return Flow.form('user', {});
    });
    p.flowStep('bad', async () => 'not a result');
  });
  await hub.call('initialize', { api: 2 });
  const crashed = await hub.call('flow_start', { flow_id: 'f1', source: 'user' });
  assert.equal(crashed.result.type, 'form');
  const err = await hub.call('flow_step', { flow_id: 'f1', step_id: 'user', input: { boom: true } });
  assert.match(err.error.message, /step crashed/);
  const gone = await hub.call('flow_step', { flow_id: 'f1', step_id: 'user', input: {} });
  assert.equal(gone.error.code, -32602, 'flow removed after the throw');
  const invalid = await hub.call('flow_start', { flow_id: 'f2', source: 'user', step_id: 'bad' });
  assert.match(invalid.error.message, /must return/);
  const unknown = await hub.call('flow_start', { flow_id: 'f3', source: 'reauth', step_id: 'reauth' });
  assert.match(unknown.error.message, /unknown flow step/);
  assert.equal(hub.p._flows.size, 0, 'no flow leaks');
  hub.close();
  await hub.done;
});

test('shutdown: wait timers are cleared, nothing keeps the process alive', async () => {
  const timeouts = () => process.getActiveResourcesInfo().filter((r) => r === 'Timeout').length;
  const before = timeouts();
  let stopped = false;
  const hub = mk((p) => p.onShutdown(async () => { stopped = true; }));
  await hub.call('initialize', { api: 2 });
  hub.close();
  assert.equal(await hub.done, 0);
  assert.ok(stopped);
  // Fewer is fine: a timer of an earlier test may run out meanwhile.
  assert.ok(timeouts() <= before, 'no 4 s race timers left behind');
});
