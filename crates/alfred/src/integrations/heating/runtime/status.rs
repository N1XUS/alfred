//! Published `climate.heating_<zone>` entities, glance status and the
//! climate service handler.

use super::*;

impl Runtime {
    // ------------------------------------------------------------------
    // Entities & status
    // ------------------------------------------------------------------

    pub(super) fn zone_state(&self, cfg: &HouseConfig, zi: usize, mode: Mode, l: &Live) -> (&'static str, Said) {
        let z = &cfg.zones[zi];
        let zl = l.zones.get(zi).cloned().unwrap_or_default();
        if mode == Mode::Off || l.persist.zones_off.contains(&z.id) {
            return ("off", Said::new(Msg::new("heating.zone.off")));
        }
        if zl.window_open {
            let m = Msg::new("heating.zone.window").p("why", zl.window_reason.unwrap_or("open")).p("drop", cfg.window_drop_c).p("min", cfg.window_drop_min);
            return ("window", Said::with_en(m, &[("drop", json!(format!("{:.1}", cfg.window_drop_c)))]));
        }
        if zl.sensor_failed {
            return ("idle", Said::new(Msg::new("heating.zone.sensors_failed").p("temp", cfg.frost_temp)));
        }
        if matches!(mode, Mode::Away | Mode::Vacation) {
            return (
                "away",
                if mode == Mode::Away {
                    Said::new(Msg::new("heating.zone.away").p("temp", z.eco_at_time(Utc::now(), self.tz())))
                } else {
                    Said::new(Msg::new("heating.zone.vacation"))
                },
            );
        }
        let cooling = cfg.zones[zi]
            .emitters
            .iter()
            .flat_map(|e| e.entities())
            .filter_map(|id| self.hub.states.get(id))
            .any(|s| s.attributes.get("hvac_action").and_then(Value::as_str) == Some("cooling"));
        if cooling {
            return ("cooling", Said::new(Msg::new("heating.zone.cooling")));
        }
        if zl.heating {
            return ("heating", zl.reason.clone());
        }
        ("idle", zl.reason.clone())
    }

    pub(super) fn zone_reasons(&self, cfg: &HouseConfig, l: &mut Live) {
        let Some(plan) = l.plan.clone() else { return };
        for (zi, z) in cfg.zones.iter().enumerate() {
            let d = plan.decisions.iter().find(|d| d.subject.contains(&z.name));
            let boost = l.persist.boost.get(&z.id).is_some_and(|t| Utc::now() < *t);
            let hold = !l.persist.disabled.iter().any(|d| d == "door_holdoff")
                && (l.zones[zi].door_closed_at.is_some_and(|c| Utc::now() < c + Duration::minutes(cfg.door_holdoff_min as i64)) || l.zones[zi].door_open);
            l.zones[zi].reason = if boost {
                Said::new(Msg::new("heating.zone.boost"))
            } else if hold {
                Said::new(Msg::new("heating.zone.door_hold"))
            } else if let Some(d) = d {
                Said::stored(&d.text, &d.i18n, "text")
            } else if l.zones[zi].heating {
                Said::new(Msg::new("heating.zone.heating"))
            } else {
                Said::new(Msg::new("heating.zone.in_band"))
            };
        }
    }

    /// Publish entities (`climate.heating_<zone>`, `select.heating_mode`, sensors).
    pub fn publish(&self, cfg: &HouseConfig, now: DateTime<Utc>) {
        let mode = self.effective_mode();
        let mut l = self.live.lock();
        self.zone_reasons(cfg, &mut l);
        let tz = self.tz();
        let ctx = || {
            let mut c = Context::new();
            c.id = format!("{CTX_PREFIX}{}", c.id);
            c
        };
        for (zi, z) in cfg.zones.iter().enumerate() {
            let id = zone_entity(&z.id);
            let zl = l.zones.get(zi).cloned().unwrap_or_default();
            let (state, reason) = self.zone_state(cfg, zi, mode, &l);
            let sched = self.schedule(&z.id);
            let ideal = sched.as_ref().and_then(|s| evaluate(s, tz, now).target.and_then(|x| x.temperature)).unwrap_or(z.ideal);
            let target = l.persist.overrides.get(&z.id).filter(|(_, u)| now < *u).map(|o| o.0).unwrap_or(ideal)
                + if l.persist.boost.get(&z.id).is_some_and(|t| now < *t) { cfg.boost_delta } else { 0.0 };
            let hvac_mode = if state == "off" { "off" } else { "heat" };
            let action = match state {
                "heating" => "heating",
                "cooling" => "cooling",
                "off" => "off",
                _ => "idle",
            };
            let preset = if l.persist.boost.get(&z.id).is_some_and(|t| now < *t) { "boost" } else { mode.as_str() };
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(format!("{} heating", z.name)));
            a.insert("current_temperature".into(), json!(zl.operative.map(r1)));
            a.insert("air_temperature".into(), json!(zl.air.map(r1)));
            a.insert("floor_temperature".into(), json!(zl.floor.map(r1)));
            a.insert("current_humidity".into(), json!(zl.humidity));
            a.insert("temperature".into(), json!(r1(target)));
            a.insert("target_temp_low".into(), json!(r1(target - z.band_below)));
            a.insert("target_temp_high".into(), json!(r1(target + z.band_above)));
            a.insert("hvac_action".into(), json!(action));
            a.insert("hvac_modes".into(), json!(["heat", "off"]));
            a.insert("preset_mode".into(), json!(preset));
            a.insert("preset_modes".into(), json!(["home", "away", "vacation", "boost"]));
            a.insert("min_temp".into(), json!(cfg.frost_temp));
            a.insert("max_temp".into(), json!(28));
            a.insert("target_temp_step".into(), json!(0.5));
            a.insert("window_open".into(), json!(zl.window_open));
            a.insert("reason".into(), json!(reason.en));
            a.insert("native_schedule".into(), json!(true));
            // When a manual change ends: stated, so nobody (user or assistant) has to guess.
            let local = |t: DateTime<Utc>| t.with_timezone(&tz).format("%a %H:%M").to_string();
            a.insert("schedule_temperature".into(), json!(r1(ideal)));
            match l.persist.overrides.get(&z.id).filter(|(_, u)| now < *u) {
                Some((t, until)) => {
                    a.insert("override_temperature".into(), json!(r1(*t)));
                    a.insert("override_until".into(), json!(until.to_rfc3339()));
                    a.insert("override_until_local".into(), json!(local(*until)));
                }
                None => {
                    a.insert("override_temperature".into(), Value::Null);
                    a.insert("override_until".into(), Value::Null);
                }
            }
            if let Some(b) = l.persist.boost.get(&z.id).filter(|t| now < **t) {
                a.insert("boost_until_local".into(), json!(local(*b)));
            }
            if let Some((at, sp)) = self.next_change(&z.id, now) {
                a.insert("next_schedule_change".into(), json!({ "at": at.to_rfc3339(), "local": local(at), "temperature": sp.map(r1) }));
            }
            if let Some(s) = &sched {
                a.insert("schedule".into(), json!(s));
            }
            a.insert("power_w".into(), json!(zl.power_w.round()));
            a.insert("today_kwh".into(), json!(r2(l.today.zone_kwh.get(&z.id).copied().unwrap_or(0.0))));
            a.insert("supported_features".into(), json!(17 | 2));
            self.hub.set_state(&id, hvac_mode, a, ctx());
        }
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!("Heating mode"));
        a.insert("options".into(), json!(["home", "away", "vacation", "off"]));
        a.insert("icon".into(), json!("mdi:home-thermometer"));
        a.insert("effective_mode".into(), json!(mode.as_str()));
        self.hub.set_state("select.heating_mode", l.persist.mode.as_str(), a, ctx());
        if !cfg.is_configured() {
            return;
        }
        let total_w = l.total_w;
        let sensor = |id: &str, name: &str, v: Value, unit: &str, dc: &str, extra: Value| {
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!(name));
            if !unit.is_empty() {
                a.insert("unit_of_measurement".into(), json!(unit));
            }
            if !dc.is_empty() {
                a.insert("device_class".into(), json!(dc));
            }
            if let Some(m) = extra.as_object() {
                a.extend(m.clone());
            }
            let s = match &v {
                Value::String(s) => s.clone(),
                Value::Null => "unknown".into(),
                v => v.to_string(),
            };
            self.hub.set_state(id, &s, a, ctx());
        };
        sensor("sensor.heating_power", "Heating power", json!(total_w.round()), "W", "power", json!({"state_class": "measurement"}));
        sensor("sensor.heating_energy_today", "Heating energy today", json!(r2(l.today.kwh)), "kWh", "energy", json!({"state_class": "total_increasing"}));
        sensor(
            "sensor.heating_cost_today",
            "Heating cost today",
            json!(r2(l.today.cost)),
            &cfg.tariff.unit.replace("/kWh", ""),
            "monetary",
            json!({"baseline": r2(l.today.baseline_cost)}),
        );
        let level = tariff::level(l.price_now, &l.prices);
        sensor("sensor.heating_price", "Heating energy price", json!(l.price_now), &cfg.tariff.unit, "", json!({"level": level}));
        let demand = l.sources.iter().any(|s| s.stages > 0);
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!("Heating demand"));
        a.insert("device_class".into(), json!("heat"));
        self.hub.set_state("binary_sensor.heating_demand", if demand { "on" } else { "off" }, a, ctx());
        self.publish_tanks(cfg, &l, now);
        if let Some(p) = &l.plan {
            sensor(
                "sensor.heating_plan_cost",
                "Heating plan cost (24 h)",
                json!(p.cost),
                &cfg.tariff.unit.replace("/kWh", ""),
                "monetary",
                json!({"baseline_cost": p.baseline_cost, "headline": p.headline}),
            );
        }
    }

    /// Full glance status (`GET /api/heating`, `heating.status`).
    pub fn status(&self) -> Value {
        let cfg = self.config();
        let now = Utc::now();
        let tz = self.tz();
        let mode = self.effective_mode();
        let l = self.live.lock();
        if !cfg.is_configured() {
            let headline = Said::new(Msg::new("heating.headline.not_set_up"));
            return json!({ "configured": false, "mode": l.persist.mode.as_str(), "effective_mode": mode.as_str(), "headline": headline.en, "i18n": headline.i18n("headline"), "price": {"current": cfg.tariff.price, "unit": cfg.tariff.unit}, "tariff": {"price": cfg.tariff.price, "level": "normal", "unit": cfg.tariff.unit}, "power_w": 0, "power_measured": false, "today": {"kwh": 0, "cost": 0, "baseline_cost": 0, "saved": 0}, "sources": [], "zones": [], "plan": null, "dhw": [], "buffer": null, "starts_today": 0 });
        }
        let house = l.house.clone();
        let mut gi = 0usize;
        let mut zones = vec![];
        let total_w = l.total_w;
        let measured_all = l.total_measured;
        for (zi, z) in cfg.zones.iter().enumerate() {
            let zl = l.zones.get(zi).cloned().unwrap_or_default();
            let (state, reason) = self.zone_state(&cfg, zi, mode, &l);
            let sched = self.schedule(&z.id);
            let ideal = sched.as_ref().and_then(|s| evaluate(s, tz, now).target.and_then(|x| x.temperature)).unwrap_or(z.ideal);
            let target = l.persist.overrides.get(&z.id).filter(|(_, u)| now < *u).map(|o| o.0).unwrap_or(ideal)
                + if l.persist.boost.get(&z.id).is_some_and(|t| now < *t) { cfg.boost_delta } else { 0.0 };
            let next = self.next_change(&z.id, now).map(|(t, sp)| json!({"at": t.to_rfc3339(), "temperature": sp.unwrap_or(ideal)}));
            let mut emitters = vec![];
            for e in &z.emitters {
                let i = gi;
                gi += 1;
                let u = l.u.get(i).copied().unwrap_or(0.0);
                let x = l.st.as_ref().and_then(|s| s.x.get(i).copied()).unwrap_or(0.0);
                let p = house.as_ref().and_then(|h| h.emitters.get(i));
                let measured = e.power_sensor.as_deref().and_then(|ps| num(&self.hub, ps));
                let pw = measured.unwrap_or(if u > 0.5 { p.map(|p| p.power_kw).unwrap_or(e.nominal_power()) * 1000.0 } else { 0.0 });
                emitters.push(json!({
                    "id": e.id, "name": if e.name.is_empty() { e.id.clone() } else { e.name.clone() }, "kind": e.kind, "entity_id": e.entity_id, "extra_valves": e.extra_valves,
                    "on": u > 0.5, "level": r2(if p.is_some_and(|p| !p.thermostatic) { x.max(u * 0.2) } else { u }),
                    "power_w": pw.round(), "power_measured": measured.is_some(),
                    "today_kwh": r2(l.today.emitter_kwh.get(&e.id).copied().unwrap_or(0.0)),
                }));
            }
            let hist = l.history.get(&z.id).map(|h| json!({"times": h.iter().map(|x| x.0.to_rfc3339()).collect::<Vec<_>>(), "temp": h.iter().map(|x| x.1).collect::<Vec<_>>(), "heating": h.iter().map(|x| x.2).collect::<Vec<_>>()}));
            let mut lines: Vec<Said> = vec![];
            if let Some(f) = zl.floor {
                lines.push(Said::with_en(Msg::new("heating.zone.floor").p("temp", r1(f)), &[("temp", json!(format!("{f:.1}")))]));
            }
            for e in z.emitters.iter().filter(|e| !e.extra_valves.is_empty()) {
                let missing = e.entities().filter(|id| self.hub.states.get(id).is_none_or(|s| s.is_unavailable())).count();
                if missing > 0 {
                    lines.push(Said::new(
                        Msg::new("heating.zone.valves_missing").p("name", e.name.clone()).p("missing", missing).p("total", e.entities().count()),
                    ));
                }
            }
            if let Some(lz) = self.learned.lock().zone(&z.id) {
                if lz.loss_confidence < 0.5 {
                    lines.push(Said::new(Msg::new("heating.zone.learning_pct").p("pct", (lz.loss_confidence * 100.0).round())));
                }
            } else {
                lines.push(Said::new(Msg::new("heating.zone.learning")));
            }
            zones.push(json!({
                "id": z.id, "name": z.name, "entity_id": zone_entity(&z.id), "area_id": z.area_id,
                "operative": zl.operative.map(r1), "air": zl.air.map(r1), "floor_surface": zl.floor.map(r1),
                "target": r1(target), "band": {"min": r1(target - z.band_below), "ideal": r1(target), "max": r1(target + z.band_above)},
                "humidity": zl.humidity, "hvac_action": match state { "heating" => "heating", "cooling" => "cooling", "off" => "off", _ => "idle" },
                "state": state, "window_open": zl.window_open, "reason": reason.en, "i18n": reason.i18n("reason"), "next_change": next,
                "status_lines": lines.iter().map(|x| x.en.clone()).collect::<Vec<_>>(), "status_i18n": Said::list(&lines),
                "emitters": emitters, "power_w": zl.power_w.round(), "power_measured": zl.power_measured,
                "today_kwh": r2(l.today.zone_kwh.get(&z.id).copied().unwrap_or(0.0)), "today_cost": r2(l.today.zone_cost.get(&z.id).copied().unwrap_or(0.0)),
                "history": hist,
            }));
        }
        let sources: Vec<Value> = cfg
            .sources
            .iter()
            .enumerate()
            .map(|(si, s)| {
                let sl = l.sources.get(si).cloned().unwrap_or_default();
                json!({"id": s.id, "name": s.name, "kind": s.kind, "on": sl.stages > 0, "stages_on": sl.stages, "stages": s.n_stages(), "modulation": sl.modulation, "flow_temp": sl.flow_temp, "power_w": sl.power_w.round(), "power_measured": sl.power_measured, "starts_today": l.today.starts.get(&s.id).copied().unwrap_or(0)})
            })
            .collect();
        let level = tariff::level(l.price_now, &l.prices);
        let plan = l.plan.as_ref().map(|p| {
            json!({"times": p.times, "price": p.price, "heat_kw": p.heat_kw, "zones": p.zones.iter().map(|z| json!({"id": z.id, "operative": z.operative, "min": z.min, "max": z.max})).collect::<Vec<_>>(), "decisions": p.decisions, "cost": p.cost, "baseline_cost": p.baseline_cost, "buffer": p.buffer, "starts": p.starts})
        });
        let (headline, headline_i18n) = match l.plan.as_ref() {
            Some(p) => (p.headline.clone(), p.i18n.clone()),
            None => {
                let s = Said::new(Msg::new("heating.headline.planning"));
                (s.en.clone(), s.i18n("headline"))
            }
        };
        let midnight = now
            .with_timezone(&tz)
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .and_then(|t| t.and_local_timezone(tz).earliest())
            .map_or(now - Duration::hours(24), |t| t.with_timezone(&Utc));
        let done_today: Vec<Value> =
            crate::moves::between(&self.hub, midnight, now + Duration::minutes(1), Some("heating")).iter().map(|m| crate::moves::to_json(m, tz)).collect();
        json!({
            "configured": true, "mode": l.persist.mode.as_str(), "effective_mode": mode.as_str(), "headline": headline, "i18n": headline_i18n,
            "price": {"current": l.price_now, "unit": cfg.tariff.unit}, "tariff": {"price": l.price_now, "level": level, "unit": cfg.tariff.unit},
            "power_w": total_w.round(), "power_measured": measured_all,
            "today": {"date": l.today.date, "kwh": r2(l.today.kwh), "cost": r2(l.today.cost), "baseline_cost": r2(l.today.baseline_cost), "saved": r2((l.today.baseline_cost - l.today.cost).max(0.0)), "decisions": done_today},
            "sources": sources, "zones": zones, "plan": plan,
            "outdoor": l.outdoor,
            "dhw": self.dhw_status(&cfg, &l, now), "buffer": self.buffer_status(&cfg, &l), "starts_today": l.today.starts.values().sum::<u32>(),
        })
    }

    /// Compact per-room render data (`GET /api/heating/live`).
    pub fn live_view(&self) -> Value {
        let s = self.status();
        let zones: Vec<Value> = s["zones"]
            .as_array()
            .map(|zs| {
                zs.iter()
                    .map(|z| {
                        json!({"id": z["id"], "name": z["name"], "area_id": z["area_id"], "operative": z["operative"], "target": z["target"], "band": z["band"], "state": z["state"], "power_w": z["power_w"], "power_measured": z["power_measured"],
                        "emitters": z["emitters"].as_array().map(|es| es.iter().map(|e| json!({"id": e["id"], "kind": e["kind"], "on": e["on"], "level": e["level"], "power_w": e["power_w"], "entity_id": e["entity_id"], "extra_valves": e["extra_valves"]})).collect::<Vec<_>>()).unwrap_or_default()})
                    })
                    .collect()
            })
            .unwrap_or_default();
        let sources: Vec<Value> = s["sources"].as_array().map(|ss| ss.iter().map(|x| json!({"id": x["id"], "on": x["on"], "power_w": x["power_w"], "stages_on": x["stages_on"], "stages": x["stages"], "flow_temp": x["flow_temp"]})).collect()).unwrap_or_default();
        let dhw: Vec<Value> = s["dhw"].as_array().map(|d| d.iter().map(|x| json!({"id": x["id"], "entity_id": x["entity_id"], "area_id": x["area_id"], "temperature": x["temperature"], "charging": x["charging"], "charge_level": x["charge_level"], "state": x["state"]})).collect()).unwrap_or_default();
        json!({"zones": zones, "sources": sources, "power_w": s["power_w"], "dhw": dhw, "buffer": s["buffer"], "updated": Utc::now().to_rfc3339()})
    }

    /// Handle `climate.*` services on `climate.heating_<zone>`.
    pub async fn handle_climate(&self, service: &str, entity: &str, data: &Map<String, Value>) -> anyhow::Result<()> {
        let cfg = self.config();
        let Some(z) = cfg.zones.iter().find(|z| zone_entity(&z.id) == entity) else { anyhow::bail!("{entity} is not a heating zone") };
        let now = Utc::now();
        {
            let mut l = self.live.lock();
            match service {
                "set_temperature" => {
                    let t = data.get("temperature").and_then(Value::as_f64).ok_or_else(|| anyhow::anyhow!("temperature required"))?;
                    drop(l);
                    let until = self.next_change(&z.id, now).map(|(t, _)| t).unwrap_or(now + Duration::hours(4));
                    l = self.live.lock();
                    l.persist.overrides.insert(z.id.clone(), (t.clamp(cfg.frost_temp, 28.0), until));
                    l.persist.zones_off.retain(|x| x != &z.id);
                }
                "set_hvac_mode" | "turn_on" | "turn_off" => {
                    let off = service == "turn_off" || data.get("hvac_mode").and_then(Value::as_str) == Some("off");
                    l.persist.zones_off.retain(|x| x != &z.id);
                    if off {
                        l.persist.zones_off.push(z.id.clone());
                    }
                }
                "set_preset_mode" => match data.get("preset_mode").and_then(Value::as_str).unwrap_or("") {
                    "boost" => {
                        l.persist.boost.insert(z.id.clone(), now + Duration::minutes(cfg.boost_minutes as i64));
                    }
                    p => {
                        l.persist.boost.remove(&z.id);
                        l.persist.overrides.remove(&z.id);
                        if let Some(m) = Mode::parse(p) {
                            if m != Mode::Home {
                                l.persist.mode = m;
                            }
                        }
                    }
                },
                _ => anyhow::bail!("climate.{service} is not supported by heating zones"),
            }
            l.need_replan = true;
        }
        self.save_persist();
        self.tick(now).await;
        Ok(())
    }
}
