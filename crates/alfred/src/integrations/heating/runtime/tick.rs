//! The tick loop: run until shutdown, react to relevant state changes,
//! observe / learn / replan once a minute, and keep the model in shape.

use super::*;

impl Runtime {
    // ------------------------------------------------------------------
    // The tick
    // ------------------------------------------------------------------

    /// Run until shutdown: tick every minute and on relevant state changes.
    pub async fn run(self: Arc<Self>) {
        let mut rx = self.hub.bus.subscribe();
        let mut shutdown = self.hub.shutdown_signal();
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut watched = self.config().referenced_entities();
        let mut last_event_tick = std::time::Instant::now();
        loop {
            tokio::select! {
                _ = interval.tick() => {}
                _ = self.wake.notified() => { watched = self.config().referenced_entities(); }
                ev = crate::core::bus::recv(&mut rx) => {
                    let Some(ev) = ev else { return };
                    if !self.relevant(&ev, &watched) || last_event_tick.elapsed() < std::time::Duration::from_secs(5) {
                        continue;
                    }
                }
                _ = shutdown.wait_for(|v| *v) => { break }
            }
            last_event_tick = std::time::Instant::now();
            self.tick(Utc::now()).await;
        }
        self.save_learned();
        // Heat sources are switched off by main's shutdown sequence
        // (`release_heat`), before integrations unload: doing it here would race
        // the unload that aborts this task and the links that carry the command.
    }

    /// Heat-producing on/off outputs (boiler relays and stages, relay heaters,
    /// hot-water elements, buffer charging) that heating itself last switched
    /// on, plus a stage select it left above 0. Climate entities are left
    /// alone (they keep regulating on their own thermostat).
    pub fn commanded_heat(&self) -> (Vec<String>, Option<String>) {
        let cfg = self.config();
        let mut ents: Vec<&str> = vec![];
        let mut selects: Vec<&str> = vec![];
        for s in &cfg.sources {
            ents.extend(s.entity_id.as_deref());
            ents.extend(s.stage_entities.iter().map(String::as_str));
            selects.extend(s.stage_select.as_deref());
        }
        for z in &cfg.zones {
            ents.extend(z.emitters.iter().filter_map(|e| e.entity_id.as_deref()));
        }
        for d in &cfg.dhw {
            match (&d.element, d.control) {
                (Some(e), _) => ents.push(&e.entity_id),
                (None, DhwControl::Switch) => ents.extend(d.entity_id.as_deref()),
                _ => {}
            }
        }
        if let Some(b) = &cfg.buffer {
            ents.extend(b.charge_entity.as_deref());
        }
        let l = self.live.lock();
        let mut out: Vec<String> =
            ents.into_iter().filter(|e| !e.starts_with("climate.") && l.sent.get(*e).is_some_and(|s| s.value == "true")).map(str::to_owned).collect();
        out.sort();
        out.dedup();
        let sel = selects.into_iter().find(|e| l.sent.get(*e).is_some_and(|s| s.value != "0")).map(str::to_owned);
        (out, sel)
    }

    /// Graceful shutdown: switch off the heat sources heating commanded on
    /// (see [`Self::commanded_heat`]). A crash or power loss can't do this:
    /// device-side auto-off timers cover that (docs/heating.md).
    pub async fn release_heat(&self) {
        let (ents, sel) = self.commanded_heat();
        for e in ents {
            let domain = e.split('.').next().unwrap_or("switch");
            let (svc_domain, svc) = match crate::core::services::on_off_services(domain) {
                Some((_, off)) => (domain, off),
                None => ("homeassistant", "turn_off"),
            };
            match self.hub.call_service(svc_domain, svc, Target::entities([e.as_str()]), Map::new(), self.ctx()).await {
                Ok(_) => {
                    tracing::info!("heating: shutdown, switched off {e}");
                    self.live.lock().sent.insert(e, Sent { value: "false".into(), at: Utc::now() });
                }
                Err(err) => tracing::warn!("heating: shutdown, could not switch off {e}: {err:#}"),
            }
        }
        if let Some(sel) = sel {
            let domain = sel.split('.').next().unwrap_or("select").to_owned();
            let mut data = Map::new();
            data.insert("option".into(), json!("0"));
            if let Err(err) = self.hub.call_service(&domain, "select_option", Target::entities([sel.as_str()]), data, self.ctx()).await {
                tracing::warn!("heating: shutdown, could not set {sel} to 0: {err:#}");
            }
        }
    }

    pub(super) fn relevant(&self, ev: &Event, watched: &HashSet<String>) -> bool {
        if ev.event_type != crate::core::EVENT_STATE_CHANGED || ev.context.id.starts_with(CTX_PREFIX) {
            return false;
        }
        let Some(id) = ev.data.get("entity_id").and_then(Value::as_str) else { return false };
        if !watched.contains(id) {
            return false;
        }
        // Windows, doors and presence react immediately; temperatures wait for the minute tick.
        id.starts_with("binary_sensor.") || id.starts_with("person.") || id.starts_with("device_tracker.")
    }

    /// One control step at `now`.
    pub async fn tick(&self, now: DateTime<Utc>) {
        let _g = self.tick_lock.lock().await;
        let cfg = self.config();
        if !cfg.is_configured() {
            self.publish(&cfg, now);
            return;
        }
        let tz = self.tz();
        let learned = self.learned.lock().clone();
        self.ensure_model(&cfg, &learned);
        let dt_h = {
            let l = self.live.lock();
            l.last_tick.map(|t| ((now - t).num_seconds() as f64 / 3600.0).clamp(0.0, 0.5)).unwrap_or(0.0)
        };
        let outdoor =
            cfg.outdoor_sensor.as_deref().and_then(|e| num(&self.hub, e).or_else(|| self.hub.states.get(e).and_then(|s| attr_f64(&s, "temperature"))));
        self.read_zones(&cfg, &learned, now, dt_h);
        self.read_tanks(&cfg, now, dt_h);
        self.presence(&cfg, now);
        let mode = self.effective_mode();

        // Prices.
        let step_h = (cfg.step_min / 60.0).clamp(0.25, 2.0);
        let steps = (cfg.horizon_h / step_h).round().max(1.0) as usize;
        let price_entity = cfg.tariff.entity_id.as_deref().and_then(|e| self.hub.states.get(e));
        let prices = tariff::forecast(&cfg.tariff, tz, step_start(now, step_h), step_h, steps, price_entity.as_ref());
        let out_t = outdoor.unwrap_or(5.0);

        // Horizon with live overrides.
        let mut hz = self.horizon(&cfg, &learned, tz, now, step_h, &prices, out_t, mode);

        // Replan when due.
        let due = {
            let l = self.live.lock();
            l.need_replan || l.plan_at.is_none_or(|t| now - t >= Duration::minutes(cfg.replan_min.max(1.0) as i64))
        };
        if due {
            let (house, st, warm) = {
                let l = self.live.lock();
                (l.house.clone(), l.st.clone(), l.plan.as_ref().and_then(|p| planner::shift_slots(p, &hz)))
            };
            if let (Some(h), Some(s)) = (house, st) {
                // Hot water first: its load and boiler priority shape the space-heating plan.
                let (cyls, dhw_plans) = self.plan_dhw(&cfg, &learned, &mut hz, tz, mode, now);
                // The optimiser is CPU-bound (seconds on a Pi 2): keep it off the async workers.
                let hz_plan = hz.clone();
                match tokio::task::spawn_blocking(move || planner::plan(&h, &s, &hz_plan, warm, tz, now)).await {
                    Ok(mut p) => {
                        for (c, d) in cyls.iter().zip(&dhw_plans) {
                            p.decisions.extend(super::super::dhw::describe(c, d, &hz, tz, &cfg.tariff.unit));
                        }
                        p.decisions.sort_by(|a, b| a.from.cmp(&b.from));
                        p.dhw = dhw_plans;
                        let mut l = self.live.lock();
                        l.plan = Some(p);
                        l.plan_at = Some(now);
                        l.need_replan = false;
                    }
                    // keep the previous plan; the next tick retries
                    Err(e) => tracing::error!("heating: planner failed: {e}"),
                }
            }
        }

        self.record_started(&cfg, now);

        // Decide inputs at step 0.
        self.dhw_decide(&cfg, now, mode);
        let inputs = self.tank_inputs(&cfg, &hz);
        let (u, setpoints, flow) = {
            let mut l = self.live.lock();
            let (Some(house), Some(mut st)) = (l.house.clone(), l.st.clone()) else { return };
            let (vars, slots) = l.plan.as_ref().map(|p| (p.vars.clone(), planner::shift_slots(p, &hz).unwrap_or_default())).unwrap_or_default();
            // House planner off: plain thermostats on the comfort band, no cost optimisation.
            let policy = if l.persist.disabled.iter().any(|d| d == "house_planner") { Policy::Baseline } else { Policy::Planned };
            let mut u = planner::request(&house, &mut st, &hz, 0, &vars, &slots, policy);
            let setpoints: Vec<Option<f64>> =
                house.emitters.iter().map(|e| e.thermostatic.then(|| planner::trv_setpoint(&house, &hz, e.zone, 0, policy))).collect();
            // Real TRVs report their own demand.
            for (i, e) in house.emitters.iter().enumerate() {
                if e.thermostatic {
                    if let Some(real) = self.trv_demand(&cfg, &e.id) {
                        u[i] = if real { 1.0 } else { 0.0 };
                    }
                }
            }
            let door: Vec<f64> = l.zones.iter().map(|z| if z.door_open { 1.0 } else { 0.0 }).collect();
            let mut tmp = st.clone();
            let flow = house.advance_with(&mut tmp, &u, &inputs, out_t, &door, 1.0 / 60.0);
            // Observer: advance the charge states over the elapsed time with the previous inputs.
            if dt_h > 0.0 && l.u.len() == u.len() {
                let prev = l.u.clone();
                let mut obs = st.clone();
                house.advance_with(&mut obs, &prev, &l.inputs, out_t, &door, dt_h);
                st.x = obs.x;
                if l.buffer.t_avg.is_none() {
                    st.buffer_t = obs.buffer_t;
                }
                for (zi, z) in l.zones.iter().enumerate() {
                    if z.air.is_none() {
                        st.air[zi] = obs.air[zi];
                    }
                }
            }
            l.st = Some(st);
            l.u = u.clone();
            l.inputs = inputs.clone();
            l.setpoints = setpoints.clone();
            l.prices = prices.clone();
            l.price_now = prices.first().copied().unwrap_or(cfg.tariff.price);
            l.outdoor = outdoor;
            (u, setpoints, flow)
        };

        self.learn(&cfg, now, dt_h, &u, out_t);
        self.execute(&cfg, now, &u, &setpoints, &flow, out_t, mode, &hz).await;
        self.execute_tanks(&cfg, now, &u, out_t).await;
        self.account(&cfg, now, dt_h, tz);
        self.maintenance(&cfg, now, tz).await;
        self.live.lock().last_tick = Some(now);
        self.publish(&cfg, now);
        self.notify_changed();
    }

    /// Fire `heating_updated` (payload = `GET /api/heating`) when the plan or a
    /// zone's visible state changed, so clients need not poll.
    pub fn notify_changed(&self) {
        let st = self.status();
        let digest = {
            let zones: Vec<String> = st["zones"]
                .as_array()
                .map(|z| {
                    z.iter().map(|z| format!("{}|{}|{}|{}|{}|{}", z["id"], z["state"], z["operative"], z["target"], z["power_w"], z["window_open"])).collect()
                })
                .unwrap_or_default();
            let src: Vec<String> =
                st["sources"].as_array().map(|s| s.iter().map(|s| format!("{}|{}|{}", s["on"], s["stages_on"], s["power_w"])).collect()).unwrap_or_default();
            let dhw: Vec<String> =
                st["dhw"].as_array().map(|d| d.iter().map(|d| format!("{}|{}|{}", d["state"], d["temperature"], d["mode"])).collect()).unwrap_or_default();
            format!(
                "{}#{}#{}#{}#{}#{}#{}",
                st["mode"],
                st["effective_mode"],
                st["headline"],
                zones.join(","),
                src.join(","),
                dhw.join(","),
                st["buffer"]["charge_pct"]
            )
        };
        {
            let mut l = self.live.lock();
            if l.last_digest == digest {
                return;
            }
            l.last_digest = digest;
        }
        self.hub.bus.fire(Event::new(EVENT_HEATING_UPDATED, st, self.ctx()));
    }

    pub(super) fn ensure_model(&self, cfg: &HouseConfig, learned: &Learned) {
        let mut l = self.live.lock();
        if l.house.is_none() || l.need_replan {
            let h = House::from_config(cfg, learned);
            let st = match l.st.take() {
                Some(s) if s.air.len() == h.zones.len() && s.x.len() == h.emitters.len() => s,
                _ => h.initial_state(20.0),
            };
            l.st = Some(st);
            l.house = Some(h);
        }
        if l.zones.len() != cfg.zones.len() {
            l.zones = vec![ZoneLive::default(); cfg.zones.len()];
        }
        if l.sources.len() != cfg.sources.len() {
            l.sources = vec![SourceLive::default(); cfg.sources.len()];
        }
        if l.dhw.len() != cfg.dhw.len() {
            l.dhw = vec![DhwLive::default(); cfg.dhw.len()];
        }
    }
}
