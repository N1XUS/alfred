//! Learning from observed zone responses, energy / cost accounting
//! (today's totals, history) and weekly maintenance.

use super::*;

impl Runtime {
    pub(super) fn learn(&self, cfg: &HouseConfig, now: DateTime<Utc>, dt_h: f64, u: &[f64], outdoor: f64) {
        if self.live.lock().persist.disabled.iter().any(|d| d == "learning") {
            return;
        }
        let mut l = self.live.lock();
        let Some(house) = l.house.clone() else { return };
        let airs: Vec<Option<f64>> = l.zones.iter().map(|z| z.air).collect();
        let doors: Vec<f64> = l.zones.iter().map(|z| if z.door_open { 1.0 } else { 0.0 }).collect();
        let acc = &mut l.learn;
        if acc.start.is_none() || acc.u_dt.len() != u.len() {
            *acc = LearnAcc { start: Some(now), air0: airs, u_dt: vec![0.0; u.len()], door_dt: vec![0.0; doors.len()], dt_h: 0.0 };
            return;
        }
        for (i, v) in u.iter().enumerate() {
            acc.u_dt[i] += v * dt_h;
        }
        for (i, d) in doors.iter().enumerate() {
            acc.door_dt[i] += d * dt_h;
        }
        acc.dt_h += dt_h;
        if acc.dt_h < 10.0 / 60.0 {
            return;
        }
        let LearnAcc { air0, u_dt, door_dt, dt_h: span, .. } = std::mem::take(acc);
        acc.start = Some(now);
        acc.air0 = airs.clone();
        acc.u_dt = vec![0.0; u.len()];
        acc.door_dt = vec![0.0; doors.len()];
        let st = l.st.clone();
        drop(l);
        let hour = now.with_timezone(&self.tz()).hour();
        let mut learned = self.learned.lock();
        for (zi, z) in cfg.zones.iter().enumerate() {
            let (Some(a0), Some(a1)) = (air0.get(zi).copied().flatten(), airs[zi]) else { continue };
            let ue: Vec<f64> = house.emitters.iter().enumerate().filter(|(_, e)| e.zone == zi).map(|(i, _)| u_dt[i] / span).collect();
            let coupling: f64 = house.zones[zi].coupling.iter().filter_map(|(nb, ua)| air0.get(*nb).copied().flatten().map(|v| ua * (v - a0))).sum();
            learned.observe_zone(
                cfg,
                &z.id,
                &ZoneSample { dt_h: span, air0: a0, air1: a1, outdoor, door: door_dt[zi] / span, u: ue, coupling, hour: Some(hour) },
            );
            // Near-radiator sensors against the zone's other sensors.
            if let Some(st) = &st {
                let xz = house.emitters.iter().enumerate().filter(|(_, e)| e.zone == zi && e.thermostatic).map(|(i, _)| st.x[i]).fold(0.0, f64::max);
                let others: Vec<(SensorCfg, f64)> = z
                    .sensors
                    .iter()
                    .filter(|s| s.role != SensorRole::NearRadiator)
                    .filter_map(|s| num(&self.hub, &s.entity_id).map(|v| (s.clone(), v)))
                    .collect();
                if let Some(reference) = zone_air(&others, &learned, xz) {
                    for s in z.sensors.iter().filter(|s| s.role == SensorRole::NearRadiator) {
                        if let Some(v) = num(&self.hub, &s.entity_id) {
                            learned.observe_sensor(&s.entity_id, s.role, v, reference, xz);
                        }
                    }
                }
            }
            // global emitter index of each of the zone's emitters
            let zone_emitters: Vec<usize> = house.emitters.iter().enumerate().filter(|(_, x)| x.zone == zi).map(|(i, _)| i).collect();
            for (ei, e) in z.emitters.iter().enumerate() {
                let Some(ps) = e.power_sensor.as_deref() else { continue };
                if zone_emitters.get(ei).is_some_and(|g| u.get(*g).copied().unwrap_or(0.0) > 0.5) {
                    if let Some(w) = num(&self.hub, ps) {
                        learned.observe_power(&z.id, &e.id, w / 1000.0);
                    }
                }
            }
        }
        for s in &cfg.sources {
            if let Some(ps) = s.power_sensor.as_deref() {
                if let Some(w) = num(&self.hub, ps).filter(|w| *w > 50.0) {
                    let v = learned.sources.entry(s.id.clone()).or_insert(w / 1000.0);
                    *v = 0.9 * *v + 0.1 * w / 1000.0;
                }
            }
        }
        drop(learned);
        let save = {
            let mut l = self.live.lock();
            let due = l.last_learn_save.is_none_or(|t| now - t >= Duration::minutes(30));
            if due {
                l.last_learn_save = Some(now);
                // Pick up learned parameters at the next plan.
                l.need_replan = true;
            }
            due
        };
        if save {
            self.save_learned();
        }
    }

    pub(super) fn account(&self, cfg: &HouseConfig, now: DateTime<Utc>, dt_h: f64, tz: Tz) {
        let date = now.with_timezone(&tz).date_naive().to_string();
        let mut l = self.live.lock();
        if l.today.date != date {
            l.today = Today { date, ..Default::default() };
        }
        let Some(house) = l.house.clone() else { return };
        let price = l.price_now;
        let gas = cfg.tariff.gas_price.unwrap_or(cfg.tariff.price);
        let u = l.u.clone();
        // Sources: measured power, modulation × nominal, or stage share.
        let mut zone_w = vec![0.0; cfg.zones.len()];
        let mut zone_measured = vec![true; cfg.zones.len()];
        let mut emitter_w: BTreeMap<String, f64> = BTreeMap::new();
        let mut total_cost_rate = 0.0;
        let mut total_w = 0.0;
        let mut all_measured = true;
        for (si, s) in cfg.sources.iter().enumerate() {
            let stages = l.sources[si].stages;
            let modulation = s.modulation_entity.as_deref().and_then(|m| num(&self.hub, m));
            let burner = s.burner_entity.as_deref().and_then(|b| is_on(&self.hub, b));
            let measured = s.power_sensor.as_deref().and_then(|p| num(&self.hub, p));
            let nominal = self.learned.lock().source_power(&s.id).unwrap_or(s.power_kw) * 1000.0;
            let w = if let Some(m) = measured {
                m
            } else if let Some(m) = modulation {
                if burner == Some(false) {
                    0.0
                } else {
                    nominal * m / 100.0 * s.input_factor()
                }
            } else {
                nominal * stages as f64 / s.n_stages() as f64 * s.input_factor()
            };
            let w = if stages == 0 && measured.is_none() && modulation.is_none() { 0.0 } else { w };
            l.sources[si].power_w = w;
            l.sources[si].power_measured = measured.is_some();
            l.sources[si].modulation = modulation;
            all_measured &= measured.is_some() || w == 0.0;
            total_w += w;
            let p = if s.kind == SourceKind::GasBoiler { gas } else { price };
            total_cost_rate += w / 1000.0 * p;
            // Attribution: by valve demand × nominal output of the emitters on this source.
            let shares: Vec<(usize, f64)> = house
                .emitters
                .iter()
                .enumerate()
                .filter(|(_, e)| !e.direct && e.circuit.map(|c| house.circuits[c].source) == Some(si) || (!e.direct && e.circuit.is_none() && si == 0))
                .map(|(i, e)| (i, u.get(i).copied().unwrap_or(0.0) * e.power_kw))
                .collect();
            let tot: f64 = shares.iter().map(|x| x.1).sum();
            for (i, sh) in shares {
                if tot > 0.0 {
                    let ew = w * sh / tot;
                    zone_w[house.emitters[i].zone] += ew;
                    *emitter_w.entry(house.emitters[i].id.clone()).or_default() += ew;
                    zone_measured[house.emitters[i].zone] &= measured.is_some();
                }
            }
        }
        for (i, e) in house.emitters.iter().enumerate().filter(|(_, e)| e.direct) {
            let cfg_e = cfg.zones[e.zone].emitters.iter().find(|x| x.id == e.id);
            let measured = cfg_e.and_then(|c| c.power_sensor.as_deref()).and_then(|p| num(&self.hub, p));
            let on = u.get(i).copied().unwrap_or(0.0) > 0.5;
            let w = measured.unwrap_or(if on { e.power_kw * 1000.0 } else { 0.0 });
            zone_w[e.zone] += w;
            zone_measured[e.zone] &= measured.is_some();
            all_measured &= measured.is_some() || w == 0.0;
            *emitter_w.entry(e.id.clone()).or_default() += w;
            total_w += w;
            total_cost_rate += w / 1000.0 * price;
        }
        // Hot water: element heaters are their own loads; a priority coil charge takes its boiler's power.
        for (i, d) in cfg.dhw.iter().enumerate() {
            let x = l.dhw.get(i).cloned().unwrap_or_default();
            let w = match (&d.element, &d.source) {
                (Some(e), _) => {
                    all_measured &= e.power_sensor.is_some() || x.power_w == 0.0;
                    total_w += x.power_w;
                    total_cost_rate += x.power_w / 1000.0 * price;
                    x.power_w
                }
                (None, Some(src)) if x.want && d.priority => cfg.sources.iter().position(|s| &s.id == src).map_or(0.0, |si| l.sources[si].power_w),
                _ => 0.0,
            };
            *l.today.dhw_kwh.entry(d.id.clone()).or_default() += w / 1000.0 * dt_h;
        }
        l.today.kwh += total_w / 1000.0 * dt_h;
        l.today.cost += total_cost_rate * dt_h;
        let ratio = l.plan.as_ref().filter(|p| p.cost > 0.01).map(|p| (p.baseline_cost / p.cost).clamp(1.0, 3.0)).unwrap_or(1.0);
        l.today.baseline_cost += total_cost_rate * dt_h * ratio;
        for (zi, z) in cfg.zones.iter().enumerate() {
            let kwh = zone_w[zi] / 1000.0 * dt_h;
            *l.today.zone_kwh.entry(z.id.clone()).or_default() += kwh;
            let share = if total_w > 0.0 { zone_w[zi] / total_w } else { 0.0 };
            *l.today.zone_cost.entry(z.id.clone()).or_default() += total_cost_rate * dt_h * share;
            l.zones[zi].power_w = zone_w[zi];
            l.zones[zi].power_measured = zone_measured[zi] && zone_w[zi] > 0.0;
            l.zones[zi].heating = zone_w[zi] > 1.0 || house.emitters.iter().enumerate().any(|(i, e)| e.zone == zi && u.get(i).copied().unwrap_or(0.0) > 0.5);
        }
        for (id, w) in emitter_w {
            *l.today.emitter_kwh.entry(id).or_default() += w / 1000.0 * dt_h;
        }
        l.total_w = total_w;
        l.total_measured = all_measured;
        // 30-min history.
        for (zi, z) in cfg.zones.iter().enumerate() {
            let heating = if l.zones[zi].heating { 1.0 } else { 0.0 };
            let acc = l.hist_acc.entry(z.id.clone()).or_insert((0.0, 0.0));
            acc.0 += heating * dt_h;
            acc.1 += dt_h;
            let op = l.zones[zi].operative;
            let slot = now.with_timezone(&tz).minute() / 30;
            let hist = l.history.entry(z.id.clone()).or_default();
            let last_slot = hist.back().map(|(t, _, _)| (t.with_timezone(&tz).hour(), t.with_timezone(&tz).minute() / 30));
            if last_slot != Some((now.with_timezone(&tz).hour(), slot)) {
                let acc = l.hist_acc.remove(&z.id).unwrap_or((0.0, 0.0));
                let frac = if acc.1 > 0.0 { acc.0 / acc.1 } else { heating };
                let hist = l.history.entry(z.id.clone()).or_default();
                hist.push_back((now, op.map(r1), r2(frac)));
                while hist.len() > 48 {
                    hist.pop_front();
                }
            }
        }
    }

    pub(super) async fn maintenance(&self, cfg: &HouseConfig, now: DateTime<Utc>, tz: Tz) {
        // Weekly valve exercise: open every TRV fully for 5 minutes.
        let local = now.with_timezone(&tz);
        let day = crate::core::climate_schedule::DAYS[chrono::Datelike::weekday(&local).num_days_from_monday() as usize];
        let key = local.date_naive().to_string();
        if cfg.valve_exercise && day == cfg.exercise_day && !self.live.lock().persist.disabled.iter().any(|d| d == "valve_exercise") {
            if let Some(t) = hhmm(&cfg.exercise_time) {
                let m = local.hour() * 60 + local.minute();
                if m >= t && m < t + 5 && self.live.lock().exercised.as_deref() != Some(&key) {
                    self.live.lock().exercised = Some(key.clone());
                    for z in &cfg.zones {
                        for e in z.emitters.iter().filter(|e| e.kind == EmitterKind::Trv) {
                            if let Some(id) = e.entity_id.as_deref() {
                                self.set_number(id, 30.0, 0).await;
                            }
                        }
                    }
                    tracing::info!("heating: weekly valve exercise");
                }
            }
        }
        // Battery warnings once a day per device.
        for z in &cfg.zones {
            for e in &z.emitters {
                for id in e.entities() {
                    let Some(st) = self.hub.states.get(id) else { continue };
                    let batt = attr_f64(&st, "battery").or_else(|| {
                        self.sibling_entities(id).iter().find(|s| s.starts_with("sensor.") && s.ends_with("_battery")).and_then(|s| num(&self.hub, s))
                    });
                    if let Some(b) = batt.filter(|b| *b < cfg.battery_threshold) {
                        let warned = self.live.lock().battery_warned.get(id).cloned();
                        if warned.as_deref() != Some(&key) {
                            self.live.lock().battery_warned.insert(id.to_owned(), key.clone());
                            self.hub.notify_msg(
                                Msg::new("heating.notify.battery.title"),
                                Msg::new("heating.notify.battery.message").p("device", e.name.clone()).p("zone", z.name.clone()).p("level", b.round()),
                            );
                        }
                    }
                }
            }
        }
    }
}
