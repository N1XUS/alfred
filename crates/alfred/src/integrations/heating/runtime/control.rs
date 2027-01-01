//! Commands to devices (deduped sends, switches, numbers), the planning
//! horizon and execution of the plan: sources, emitters, TRV feeds.

use super::*;

impl Runtime {
    // ------------------------------------------------------------------
    // Commands
    // ------------------------------------------------------------------

    pub(super) fn ctx(&self) -> Context {
        let mut c = Context::new();
        c.id = format!("{CTX_PREFIX}{}", c.id);
        c
    }

    /// Send a command unless the same value was sent recently and the
    /// device already reflects it. `in_sync` is whether the device's current
    /// state already equals `value` (`None`: unknown / unavailable).
    ///
    /// The dedupe only holds while the device agrees: after a power blip or a
    /// lost command (device state differs from what was sent) the command is
    /// repeated, at most every [`RESEND_MISMATCH_S`] so a device that never
    /// applies it is not spammed.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn send(
        &self,
        key: &str,
        value: String,
        domain: &str,
        service: &str,
        entity: &str,
        data: Value,
        force_after_s: i64,
        in_sync: Option<bool>,
    ) {
        let now = Utc::now();
        {
            let l = self.live.lock();
            if let Some(s) = l.sent.get(key) {
                if s.value == value && !should_resend((now - s.at).num_seconds(), force_after_s, in_sync) {
                    return;
                }
            }
        }
        let data = data.as_object().cloned().unwrap_or_default();
        match self.hub.call_service(domain, service, Target::entities([entity]), data, self.ctx()).await {
            Ok(_) => {
                self.live.lock().sent.insert(key.to_owned(), Sent { value, at: now });
            }
            Err(e) => tracing::warn!("heating: {domain}.{service} on {entity}: {e:#}"),
        }
    }

    pub(super) async fn switch(&self, entity: &str, on: bool) {
        let domain = entity.split('.').next().unwrap_or("switch");
        if !crate::integrations::heat_source(entity) {
            tracing::warn!("heating: {entity} is not a device heating may switch");
            return;
        }
        if is_on(&self.hub, entity) == Some(on) && self.live.lock().sent.get(entity).is_some_and(|s| s.value == on.to_string()) {
            return;
        }
        match domain {
            "climate" => {
                let mode = if on { "heat" } else { "off" };
                self.send(
                    entity,
                    on.to_string(),
                    "climate",
                    "set_hvac_mode",
                    entity,
                    json!({"hvac_mode": mode}),
                    600,
                    is_on(&self.hub, entity).map(|c| c == on),
                )
                .await;
            }
            "select" | "input_select" => {}
            _ => {
                let (on_s, off_s) = crate::core::services::on_off_services(domain).unwrap_or(("turn_on", "turn_off"));
                let svc_domain = if crate::core::services::on_off_services(domain).is_some() { domain } else { "homeassistant" };
                self.send(entity, on.to_string(), svc_domain, if on { on_s } else { off_s }, entity, json!({}), 600, is_on(&self.hub, entity).map(|c| c == on))
                    .await;
            }
        }
    }

    pub(super) async fn set_number(&self, entity: &str, v: f64, force_after_s: i64) {
        let domain = entity.split('.').next().unwrap_or("number");
        let (svc_domain, svc, data) = match domain {
            "climate" => ("climate", "set_temperature", json!({"temperature": v})),
            "input_number" => ("input_number", "set_value", json!({"value": v})),
            _ => ("number", "set_value", json!({"value": v})),
        };
        let cur = num(&self.hub, entity).or_else(|| self.hub.states.get(entity).and_then(|s| attr_f64(&s, "temperature")));
        if cur.is_some_and(|c| (c - v).abs() < 0.05) && self.live.lock().sent.get(entity).is_some_and(|s| s.value == format!("{v:.2}")) {
            return;
        }
        self.send(entity, format!("{v:.2}"), svc_domain, svc, entity, data, force_after_s, cur.map(|c| (c - v).abs() < 0.05)).await;
    }

    /// Planning horizon with modes, boosts, overrides, windows and doors applied.
    #[allow(clippy::too_many_arguments)]
    pub fn horizon(&self, cfg: &HouseConfig, learned: &Learned, tz: Tz, now: DateTime<Utc>, step_h: f64, prices: &[f64], outdoor: f64, mode: Mode) -> Horizon {
        let l = self.live.lock();
        let persist = l.persist.clone();
        let zones = l.zones.clone();
        drop(l);
        let schedules = |zid: &str| self.schedule(zid);
        let over = |zi: usize, k: usize, t: DateTime<Utc>, zl: &mut ZoneLine| {
            let z = &cfg.zones[zi];
            let live = zones.get(zi);
            let off = mode == Mode::Off || persist.zones_off.contains(&z.id);
            let eco = z.eco_at_time(t, tz);
            if off || (k == 0 && live.is_some_and(|l| l.window_open || l.sensor_failed)) {
                zl.frost[k] = true;
            }
            match mode {
                Mode::Away => {
                    zl.ideal[k] = eco;
                    zl.min[k] = eco - 1.0;
                    zl.max[k] = eco + 1.5;
                    zl.floor_target[k] = None;
                }
                Mode::Vacation => {
                    zl.ideal[k] = cfg.frost_temp + 5.0;
                    zl.min[k] = cfg.frost_temp + 3.0;
                    zl.max[k] = cfg.frost_temp + 7.0;
                    zl.floor_target[k] = None;
                }
                _ => {}
            }
            // Room empty for a while during comfort time → eco now (occupancy from Wi-Fi sensing / mmWave).
            // Sleep rooms count only with an explicit occupancy sensor or eco blocks (the user chose the night eco).
            if k == 0 && mode == Mode::Home && z.vacant_eco_min > 0.0 && zl.ideal[k] > eco {
                if let Some((e, explicit)) = z.occupancy() {
                    if let Some((empty_s, sleep)) = vacant_for(&self.hub, &e, now) {
                        if (explicit || !sleep || !z.eco_blocks.is_empty()) && empty_s >= z.vacant_eco_min * 60.0 {
                            zl.ideal[k] = eco;
                            zl.min[k] = eco - 1.0;
                        }
                    }
                }
            }
            if let Some((target, until)) = persist.overrides.get(&z.id) {
                if t < *until {
                    let d = target - zl.ideal[k];
                    zl.ideal[k] += d;
                    zl.min[k] += d;
                    zl.max[k] = zl.max[k].max(zl.ideal[k] + 0.5);
                }
            }
            if let Some(until) = persist.boost.get(&z.id) {
                if t < *until {
                    zl.ideal[k] += cfg.boost_delta;
                    zl.min[k] = zl.ideal[k] - 0.3;
                    zl.max[k] = zl.max[k].max(zl.ideal[k] + 1.0);
                    zl.frost[k] = false;
                }
            }
            if k == 0 && !persist.disabled.iter().any(|d| d == "door_holdoff") {
                if let Some(lz) = live {
                    let hold = lz.door_open
                        || lz.door_closed_at.is_some_and(|c| now < c + Duration::minutes(cfg.door_holdoff_min as i64))
                        || lz.pulse_hold_until.is_some_and(|p| now < p);
                    zl.door_hold[k] = hold;
                    zl.topup[k] =
                        !hold && lz.door_closed_at.is_some_and(|c| now < c + Duration::minutes(cfg.door_holdoff_min as i64 + super::super::sim::TOPUP_MIN));
                    if lz.door_open {
                        zl.door[k] = 1.0;
                    }
                }
            }
        };
        horizon_for(cfg, learned, tz, step_start(now, step_h), step_h, cfg.horizon_h, &|_| outdoor, prices, &schedules, &over)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn execute(
        &self,
        cfg: &HouseConfig,
        now: DateTime<Utc>,
        u: &[f64],
        setpoints: &[Option<f64>],
        flow: &super::super::model::Flow,
        outdoor: f64,
        mode: Mode,
        hz: &Horizon,
    ) {
        let Some(house) = self.live.lock().house.clone() else { return };
        let zones = self.live.lock().zones.clone();
        // Emitters.
        let mut gi = 0;
        for (zi, z) in cfg.zones.iter().enumerate() {
            for e in &z.emitters {
                let i = gi;
                gi += 1;
                let p = &house.emitters[i];
                // Several valves of one heated floor follow the same decision; one that fails does not hold up the others.
                for entity in e.entities() {
                    if p.thermostatic && entity.starts_with("climate.") {
                        let sp = setpoints[i].unwrap_or(cfg.frost_temp);
                        self.knob_check(cfg, zi, entity, now);
                        let room = zones[zi].air;
                        let sent_sp = self.feed(e, entity, sp, room).await;
                        self.set_number(entity, r1(sent_sp * 2.0) / 2.0, 3600).await;
                    } else if p.thermostatic {
                        // Relay heater / IR panel without own thermostat: we are the thermostat.
                        self.switch(entity, u[i] > 0.5).await;
                    } else {
                        let on = u[i] > 0.5 && flow.emitter_kw.get(i).copied().unwrap_or(0.0) > 0.0;
                        if entity.starts_with("climate.") {
                            // Floor thermostat: high target when on, frost when off.
                            let t = if on { hz.zones[zi].floor_target[0].unwrap_or(p.max_floor.unwrap_or(28.0)) } else { cfg.frost_temp };
                            self.set_number(entity, t, 3600).await;
                        } else {
                            self.switch(entity, on).await;
                        }
                    }
                }
            }
        }
        // Circuits (closed while their boiler serves a hot-water coil with priority, unless fed by the buffer).
        let (coil, busy) = self.coil_demand(cfg);
        for (ci, c) in cfg.circuits.iter().enumerate() {
            let Some(act) = c.actuator.as_deref() else { continue };
            let held = cfg.sources.iter().position(|s| s.id == c.source).is_some_and(|si| busy[si]) && !cfg.buffer.as_ref().is_some_and(|b| b.draws(c));
            let on = !held && house.emitters.iter().enumerate().any(|(i, e)| e.circuit == Some(ci) && u[i] > 0.5);
            self.switch(act, on).await;
        }
        // Sources.
        for (si, s) in cfg.sources.iter().enumerate() {
            let want_stages = if mode == Mode::Off && zones.iter().all(|z| z.air.is_none_or(|a| a > cfg.frost_temp)) {
                0
            } else {
                flow.source_stages.get(si).copied().unwrap_or(0)
            };
            // A charging hot-water coil needs the boiler (enough stages for the coil, COIL_MAX_KW at most).
            // Unknown boiler power (0): one stage.
            let coil_stages = coil[si].map_or(0, |_| {
                if s.power_kw > 0.0 {
                    ((s.power_kw.min(COIL_MAX_KW) / (s.power_kw / s.n_stages() as f64)) - 1e-9).ceil().max(1.0) as u32
                } else {
                    1
                }
            });
            let want_stages = self.guard_source(cfg, si, want_stages.max(coil_stages), now);
            let on = want_stages > 0;
            let target = cfg.zones.iter().map(|z| z.ideal).fold(0.0, f64::max).max(18.0);
            match s.control {
                Control::Relay => {
                    if let Some(e) = s.entity_id.as_deref() {
                        self.switch(e, on).await;
                    }
                }
                Control::Stages => {
                    if let Some(sel) = s.stage_select.as_deref() {
                        let opt = want_stages.to_string();
                        let in_sync = self.hub.states.get(sel).filter(|st| !st.is_unavailable()).map(|st| st.state == opt);
                        self.send(sel, opt.clone(), sel.split('.').next().unwrap_or("select"), "select_option", sel, json!({"option": opt}), 600, in_sync)
                            .await;
                    }
                    for (k, e) in s.stage_entities.iter().enumerate() {
                        self.switch(e, (k as u32) < want_stages).await;
                    }
                    if let Some(e) = s.entity_id.as_deref() {
                        self.switch(e, on).await;
                    }
                }
                Control::Opentherm | Control::EmsEsp => {
                    // A coil charge needs flow well above the cylinder target.
                    let ft = coil[si].map_or(flow_temp(s, outdoor, target), |g| flow_temp(s, outdoor, target).max(g + 15.0).min(s.flow_max));
                    if let Some(f) = s.flow_entity.as_deref() {
                        self.set_number(f, if on { r1(ft) } else { s.flow_min.min(20.0).max(s.flow_min) }, 1800).await;
                    }
                    if let Some(e) = s.entity_id.as_deref() {
                        self.switch(e, on).await;
                    }
                    self.live.lock().sources[si].flow_temp = on.then_some(r1(ft));
                }
                Control::Climate => {
                    if let Some(e) = s.entity_id.as_deref() {
                        if on {
                            self.switch(e, true).await;
                            self.set_number(e, target + 1.0, 3600).await;
                        } else {
                            self.set_number(e, cfg.frost_temp, 3600).await;
                        }
                    }
                }
            }
            if let Some(p) = s.pump.as_deref() {
                let pump_on = {
                    let mut l = self.live.lock();
                    if on {
                        l.sources[si].pump_until = Some(now + Duration::minutes(s.overrun_min as i64));
                    }
                    on || l.sources[si].pump_until.is_some_and(|t| now < t)
                };
                self.switch(p, pump_on).await;
            }
        }
    }

    /// Minimum on/off times and the continuous-burn watchdog.
    pub(super) fn guard_source(&self, cfg: &HouseConfig, si: usize, want: u32, now: DateTime<Utc>) -> u32 {
        let s = &cfg.sources[si];
        let mut l = self.live.lock();
        let sl = &mut l.sources[si];
        if sl.watchdog_until.is_some_and(|t| now < t) {
            return 0;
        }
        let was_on = sl.stages > 0;
        let mut stages = want;
        if was_on && want == 0 && sl.on_since.is_some_and(|t| now - t < Duration::minutes(s.min_on_min as i64)) {
            stages = 1;
        }
        if !was_on && want > 0 && sl.off_since.is_some_and(|t| now - t < Duration::minutes(s.min_off_min as i64)) {
            stages = 0;
        }
        if stages > 0 && sl.on_since.is_some_and(|t| now - t >= Duration::minutes((cfg.burn_watchdog_h * 60.0) as i64)) {
            tracing::warn!("heating: {} ran {}h continuously, forcing a 10 min pause", s.name, cfg.burn_watchdog_h);
            sl.watchdog_until = Some(now + Duration::minutes(10));
            sl.on_since = None;
            sl.off_since = Some(now);
            sl.stages = 0;
            drop(l);
            self.hub.notify_msg(
                Msg::new("heating.notify.watchdog.title"),
                Msg::new("heating.notify.watchdog.message").p("source", s.name.clone()).p("hours", cfg.burn_watchdog_h),
            );
            return 0;
        }
        if stages > 0 && !was_on {
            sl.on_since = Some(now);
        }
        if stages == 0 && was_on {
            sl.off_since = Some(now);
            sl.on_since = None;
        }
        sl.stages = stages;
        if stages > 0 && !was_on {
            *l.today.starts.entry(s.id.clone()).or_default() += 1;
        }
        stages
    }

    /// Knob override: the user turned the TRV.
    pub(super) fn knob_check(&self, cfg: &HouseConfig, zi: usize, entity: &str, now: DateTime<Utc>) {
        if cfg.knob_override == KnobPolicy::Ignore || cfg.knob_override == KnobPolicy::Revert {
            return;
        }
        let Some(st) = self.hub.states.get(entity) else { return };
        let Some(actual) = attr_f64(&st, "temperature") else { return };
        let mut l = self.live.lock();
        let Some(sent) = l.sent.get(entity).cloned() else { return };
        let Ok(sent_v) = sent.value.parse::<f64>() else { return };
        if (actual - sent_v).abs() < 0.4 || (now - sent.at).num_seconds() < 90 || st.last_updated <= sent.at || st.context.id.starts_with(CTX_PREFIX) {
            return;
        }
        let z = &cfg.zones[zi];
        let until = self.next_change(&z.id, now).map(|(t, _)| t).unwrap_or(now + Duration::hours(3));
        l.persist.overrides.insert(z.id.clone(), (actual, until));
        l.sent.insert(entity.to_owned(), Sent { value: format!("{actual:.2}"), at: now });
        l.need_replan = true;
        drop(l);
        self.save_persist();
        tracing::info!("heating: {} knob turned to {actual}° — holding until {until}", z.name);
    }

    /// External room sensor feed / offset / compensation. Returns the setpoint to send.
    pub(super) async fn feed(&self, e: &EmitterCfg, trv: &str, sp: f64, room: Option<f64>) -> f64 {
        let Some(room) = room else { return sp };
        if e.feed == FeedMode::None {
            return sp;
        }
        let trv_state = self.hub.states.get(trv);
        let local = trv_state.as_ref().and_then(|s| attr_f64(s, "current_temperature"));
        let target = if matches!(e.feed, FeedMode::Auto | FeedMode::External | FeedMode::Offset) { find_feed(trv, &self.sibling_entities(trv)) } else { None };
        let target = match (e.feed, target) {
            (FeedMode::External, Some(t @ (FeedTarget::Danfoss(_) | FeedTarget::External(_)))) => Some(t),
            (FeedMode::Offset, Some(t @ FeedTarget::Calibration(_))) => Some(t),
            (FeedMode::Auto, t) => t,
            _ => None,
        };
        let now = Utc::now();
        if let Some(t) = target {
            let (FeedTarget::Danfoss(id) | FeedTarget::External(id) | FeedTarget::Calibration(id)) = &t;
            let cur = num(&self.hub, id).unwrap_or(0.0);
            if let Some(v) = feed_value(&t, room, local, cur) {
                let last = self.live.lock().feed.get(id).cloned();
                // Danfoss wants a refresh at least every 30 min (≤3 h timeout); others on change.
                let stale = last.as_ref().is_none_or(|(lv, at, _)| {
                    (lv - v).abs() >= if matches!(t, FeedTarget::Danfoss(_)) { 10.0 } else { 0.2 } || now - *at >= Duration::minutes(25)
                });
                if stale {
                    self.set_number(id, v, 0).await;
                    self.live.lock().feed.insert(id.clone(), (v, now, 0.0));
                }
            }
            return sp;
        }
        // Compensation PI on the setpoint (not while parked at frost / far above target).
        if room > sp + 1.0 {
            self.live.lock().feed.remove(trv);
            return sp;
        }
        let mut l = self.live.lock();
        let entry = l.feed.entry(trv.to_owned()).or_insert((sp, now, 0.0));
        let dt_h = ((now - entry.1).num_seconds() as f64 / 3600.0).clamp(0.0, 0.5);
        let mut integral = entry.2;
        let out = compensate(sp, room, local, &mut integral, dt_h);
        *entry = (out, now, integral);
        out
    }

    /// Next schedule change of a zone.
    pub fn next_change(&self, zone: &str, now: DateTime<Utc>) -> Option<(DateTime<Utc>, Option<f64>)> {
        let s = self.schedule(zone)?;
        let tz = self.tz();
        let t = evaluate(&s, tz, now).next_change?;
        Some((t, evaluate(&s, tz, t).target.and_then(|x| x.temperature)))
    }
}
