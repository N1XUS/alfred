// Virtual thermostat example plugin: a `climate` entity that switches a heater
// `switch` based on a temperature sensor (bang-bang control with hysteresis).

// SDK lookup: vendored copy next to this file first, then the repo's sdk/.
let sdk;
try {
  sdk = await import('./alfred-plugin.mjs');
} catch (e) {
  if (e?.code !== 'ERR_MODULE_NOT_FOUND') throw e;
  sdk = await import('../../../sdk/node/alfred-plugin.mjs');
}
const { Plugin, RpcError } = sdk;

const p = new Plugin();
let climate;
let cfg;
const st = { mode: 'off', target: 20, current: null, heating: false };

const num = (v) => {
  const n = Number.parseFloat(v);
  return Number.isFinite(n) ? n : null;
};

async function publish() {
  const action = st.mode === 'off' ? 'off' : st.heating ? 'heating' : 'idle';
  await climate.set(st.mode, {
    current_temperature: st.current,
    temperature: st.target,
    hvac_action: action,
  });
}

async function setHeater(on) {
  if (on === st.heating) return;
  st.heating = on;
  p.log.info(`heater ${cfg.heater} -> ${on ? 'on' : 'off'} (current ${st.current}, target ${st.target})`);
  await p.callService(on ? 'switch.turn_on' : 'switch.turn_off', { entity_id: cfg.heater });
}

async function control() {
  if (st.mode === 'off' || st.current === null) {
    await setHeater(false);
  } else if (st.current <= st.target - cfg.cold_tolerance) {
    await setHeater(true);
  } else if (st.current >= st.target + cfg.hot_tolerance) {
    await setHeater(false);
  }
  await publish();
}

async function persist() {
  await p.store.set('state', { mode: st.mode, target: st.target });
}

p.onInit(async (config) => {
  cfg = { cold_tolerance: 0.3, hot_tolerance: 0.3, min_temp: 7, max_temp: 30, ...config };
  if (!cfg.sensor || !cfg.heater) throw new Error('config: sensor and heater entity_ids are required');

  Object.assign(st, (await p.store.get('state', {})) ?? {});

  climate = await p.entity({
    domain: 'climate',
    unique_id: `thermostat_${cfg.heater}`,
    name: cfg.name ?? 'Virtual thermostat',
    icon: 'thermostat',
    state: st.mode,
    hvac_modes: ['off', 'heat'],
    min_temp: cfg.min_temp,
    max_temp: cfg.max_temp,
    target_temp_step: 0.5,
    temperature_unit: '°C',
    supported_features: ['target_temperature'],
  });

  // Subscribe before reading the initial state so no change is missed.
  await p.subscribe('state_changed', async (event) => {
    const { entity_id, new_state } = event.data ?? {};
    if (entity_id === cfg.sensor) {
      st.current = num(new_state?.state);
      await control();
    } else if (entity_id === cfg.heater && new_state) {
      // Someone toggled the heater by hand: keep our view in sync.
      st.heating = new_state.state === 'on';
      await publish();
    }
  });

  const sensor = await p.getState(cfg.sensor);
  st.current = num(sensor?.state);
  const heater = await p.getState(cfg.heater);
  st.heating = heater?.state === 'on';
  if (!sensor) p.log.warn(`sensor ${cfg.sensor} not found (yet)`);
  await control();
});

p.service('climate', 'set_temperature', async (call) => {
  const t = num(call.data.temperature);
  if (t === null) throw new RpcError('temperature is required', -32602);
  st.target = Math.min(cfg.max_temp, Math.max(cfg.min_temp, t));
  if (call.data.hvac_mode) st.mode = call.data.hvac_mode;
  await persist();
  await control();
  return { temperature: st.target, hvac_mode: st.mode };
});

p.service('climate', 'set_hvac_mode', async (call) => {
  const mode = call.data.hvac_mode;
  if (!['off', 'heat'].includes(mode)) throw new RpcError(`unsupported hvac_mode: ${mode}`, -32602);
  st.mode = mode;
  await persist();
  await control();
  return { hvac_mode: st.mode };
});

p.service('climate', 'turn_on', async () => { st.mode = 'heat'; await persist(); await control(); });
p.service('climate', 'turn_off', async () => { st.mode = 'off'; await persist(); await control(); });

p.onShutdown(async () => {
  // Fail safe: never leave a heater running without its controller.
  if (st.heating) await setHeater(false).catch(() => {});
});

p.run();
