//! Zone reading: corrected air / operative temperatures, TRV demand,
//! window and door detection (contacts, device flag, temperature drop) and presence.

use super::*;

impl Runtime {
    /// TRV-reported heating demand (`hvac_action`, `pi_heating_demand`, `valve_position`).
    pub(super) fn trv_demand(&self, cfg: &HouseConfig, emitter: &str) -> Option<bool> {
        let e = cfg.zones.iter().flat_map(|z| z.emitters.iter()).find(|e| e.id == emitter)?;
        let id = e.entity_id.as_deref()?;
        if !id.starts_with("climate.") {
            return None;
        }
        let s = self.hub.states.get(id).filter(|s| !s.is_unavailable())?;
        if let Some(a) = s.attributes.get("hvac_action").and_then(Value::as_str) {
            return Some(a == "heating");
        }
        for k in ["pi_heating_demand", "valve_position", "position"] {
            if let Some(v) = attr_f64(&s, k) {
                return Some(v > 5.0);
            }
        }
        None
    }

    pub(super) fn read_zones(&self, cfg: &HouseConfig, learned: &Learned, now: DateTime<Utc>, _dt_h: f64) {
        let mut l = self.live.lock();
        let (house, st) = (l.house.clone(), l.st.clone());
        let (Some(house), Some(mut st)) = (house, st) else { return };
        let felt = l.persist.felt_offset.clone();
        let windows_on = !l.persist.disabled.iter().any(|d| d == "window_detection");
        let paused = l.persist.paused.clone();
        // Air history kept per zone (≥ 10 min, for door-pulse detection) and the
        // window the temperature-drop peak is taken over.
        let keep_air = Duration::minutes(cfg.window_drop_min.max(10.0) as i64);
        let drop_window = Duration::minutes(cfg.window_drop_min as i64);
        for (zi, z) in cfg.zones.iter().enumerate() {
            let xz = house.emitters.iter().enumerate().filter(|(_, e)| e.zone == zi && e.thermostatic).map(|(i, _)| st.x[i]).fold(0.0, f64::max);
            let readings: Vec<(SensorCfg, f64)> = z.sensors.iter().filter_map(|s| num(&self.hub, &s.entity_id).map(|v| (s.clone(), v))).collect();
            let mut air = zone_air(&readings, learned, xz);
            if air.is_none() {
                // Fall back to the emitters' own sensors.
                let v: Vec<f64> = z
                    .emitters
                    .iter()
                    .filter_map(|e| e.entity_id.as_deref())
                    .filter_map(|id| self.hub.states.get(id))
                    .filter(|s| !s.is_unavailable())
                    .filter_map(|s| attr_f64(&s, "current_temperature"))
                    .collect();
                if !v.is_empty() {
                    air = Some(v.iter().sum::<f64>() / v.len() as f64 - 0.5);
                }
            }
            let floor = z.sensors.iter().find(|s| s.role == SensorRole::FloorSurface).and_then(|s| num(&self.hub, &s.entity_id));
            let zl = &mut l.zones[zi];
            zl.sensor_failed = air.is_none() && !z.sensors.is_empty();
            if let Some(a) = air {
                st.air[zi] = a;
            }
            zl.air = air;
            zl.floor = floor.or_else(|| house.floor_surface(&st, zi));
            zl.operative = air.map(|_| house.operative(&st, zi) + felt.get(&z.id).copied().unwrap_or(0.0));
            zl.humidity = z.humidity_sensor.as_deref().and_then(|h| num(&self.hub, h));
            // Window: contacts (with delay), device flag, temperature drop.
            let contact = z.windows.iter().any(|w| is_on(&self.hub, w) == Some(true));
            if contact {
                zl.window_contact_since.get_or_insert(now);
            } else {
                zl.window_contact_since = None;
            }
            let contact_open = zl.window_contact_since.is_some_and(|t| (now - t).num_seconds() as f64 >= z.window_delay_s);
            let device_open = matches!(z.window_detection, WindowDetection::Auto | WindowDetection::Device)
                && z.emitters
                    .iter()
                    .filter_map(|e| e.entity_id.as_deref())
                    .filter_map(|id| self.hub.states.get(id))
                    .any(|s| s.attributes.get("window_open").and_then(Value::as_bool) == Some(true));
            if let Some(a) = air {
                zl.recent_air.push_back((now, a));
                while zl.recent_air.front().is_some_and(|(t, _)| now - *t > keep_air) {
                    zl.recent_air.pop_front();
                }
                let peak = zl.recent_air.iter().filter(|(t, _)| now - *t <= drop_window).map(|(_, v)| *v).fold(f64::NEG_INFINITY, f64::max);
                let drop = peak - a;
                let ours = matches!(z.window_detection, WindowDetection::Auto | WindowDetection::Ours) && z.windows.is_empty();
                if cfg.window_temp_drop && ours && drop >= cfg.window_drop_c {
                    zl.window_hold_until = Some(now + Duration::minutes(cfg.window_hold_min as i64));
                } else if z.doors.is_empty() && !z.emitters.is_empty() && zl.recent_air.len() >= 4 && drop >= 0.5 && drop < cfg.window_drop_c {
                    // Door-like pulse (no door contact): short hold-off instead of chasing.
                    if zl.pulse_hold_until.is_none_or(|t| now > t + Duration::minutes(30)) {
                        zl.pulse_hold_until = Some(now + Duration::minutes(cfg.door_holdoff_min as i64));
                    }
                }
            }
            let drop_open = zl.window_hold_until.is_some_and(|t| now < t);
            // Built-in detection off ("take control" / toggled off): only automation pauses count.
            let (contact_open, device_open, drop_open) = (windows_on && contact_open, windows_on && device_open, windows_on && drop_open);
            let auto_paused = paused.contains(&z.id);
            zl.window_open = contact_open || device_open || drop_open || auto_paused;
            zl.window_reason = if auto_paused {
                Some("automation")
            } else if contact_open {
                Some("contact")
            } else if device_open {
                Some("trv")
            } else if drop_open {
                Some("drop")
            } else {
                None
            };
            // Doors.
            let door = z.doors.iter().any(|d| is_on(&self.hub, d) == Some(true));
            if zl.door_open && !door {
                zl.door_closed_at = Some(now);
            }
            zl.door_open = door;
        }
        l.st = Some(st);
    }

    pub(super) fn presence(&self, cfg: &HouseConfig, now: DateTime<Utc>) {
        if cfg.presence.is_empty() || !cfg.auto_away {
            self.live.lock().away_since = None;
            return;
        }
        let home = cfg.presence.iter().any(|p| is_on(&self.hub, p) != Some(false));
        let near = cfg.anticipate_arrival && cfg.proximity_entity.as_deref().and_then(|e| num(&self.hub, e)).is_some_and(|d| d <= cfg.anticipate_km);
        let mut l = self.live.lock();
        if home || near {
            if l.away_since.take().is_some() {
                l.need_replan = true;
            }
        } else if l.away_since.is_none() {
            l.away_since = Some(now);
            l.need_replan = true;
        }
    }
}
