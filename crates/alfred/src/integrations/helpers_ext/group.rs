//! `group` helper (HA-compatible group config entries) and `min_max`.
//!
//! - Group of lights, switches, covers, fans, locks or binary sensors: one entity
//!   in that domain whose state combines the members (`all: true` = on only when
//!   every member is on) and whose services fan out to the members. Attribute
//!   `entity_id` lists the members.
//! - Sensor group / `min_max`: numeric aggregate of the members (`min`, `max`,
//!   `mean`, `median`, `last`, `range`, `sum`, `product`, `stdev`), with
//!   `min_entity_id` / `max_entity_id` / `last_entity_id` like HA.

use super::{base_attrs, fmt_round, opt_list, watch};
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, State, Target, STATE_UNAVAILABLE, STATE_UNKNOWN};
use anyhow::{bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

use crate::integrations::{Integration, Meta, SetupCtx};

pub const GROUP_TYPES: [&str; 7] = ["light", "switch", "cover", "fan", "lock", "binary_sensor", "sensor"];
pub const AGGREGATES: [&str; 9] = ["min", "max", "mean", "median", "last", "range", "sum", "product", "stdev"];

pub struct Group;

const GROUP_META: Meta = Meta::new("group", "Group", "Combine lights, switches, covers, fans, locks or sensors into one entity");

#[async_trait]
impl Integration for Group {
    fn meta(&self) -> &Meta {
        &GROUP_META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["group_type", "name", "entities"],
            "properties": {
                "group_type": { "type": "string", "title": "Group type", "enum": GROUP_TYPES, "default": "light" },
                "name": { "type": "string", "title": "Name" },
                "icon": { "type": "string", "title": "Icon" },
                "entities": { "type": ["array", "string"], "title": "Members", "format": "entities", "x-domain-from": "group_type" },
                "all": { "type": "boolean", "title": "On only when all members are on", "x-visible": { "group_type": ["light", "switch", "fan", "binary_sensor"] } },
                "type": { "type": "string", "title": "Sensor aggregate", "enum": AGGREGATES, "default": "mean", "x-visible": { "group_type": ["sensor"] } },
                "ignore_non_numeric": { "type": "boolean", "title": "Ignore members that are not numeric", "x-visible": { "group_type": ["sensor"] } },
                "unit_of_measurement": { "type": "string", "title": "Unit (sensor)", "x-visible": { "group_type": ["sensor"] } },
                "device_class": { "type": "string", "title": "Device class", "x-visible": { "group_type": ["sensor", "binary_sensor", "cover"] } },
                "state_class": { "type": "string", "title": "State class (sensor)", "enum": ["measurement", "total", "total_increasing"], "x-visible": { "group_type": ["sensor"] } }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let kind = ctx.opt_str("group_type").unwrap_or_else(|| "light".into());
        if !GROUP_TYPES.contains(&kind.as_str()) {
            bail!("unsupported group type '{kind}'");
        }
        let agg = ctx.opt_str("type").unwrap_or_else(|| "mean".into());
        if kind == "sensor" && !AGGREGATES.contains(&agg.as_str()) {
            bail!("unknown aggregate '{agg}'");
        }
        let cfg = Cfg {
            kind: kind.clone(),
            all: ctx.opt_bool("all").unwrap_or(false),
            agg,
            ignore_non_numeric: ctx.opt_bool("ignore_non_numeric").unwrap_or(false),
            round: None,
            unit: ctx.opt_str("unit_of_measurement"),
            device_class: ctx.opt_str("device_class"),
            state_class: ctx.opt_str("state_class"),
        };
        start(ctx, "group", &kind, opt_list(ctx, "entities"), cfg)
    }
}

pub struct MinMax;

const MIN_MAX_META: Meta =
    Meta::new("min_max", "Combine sensors (min/max/mean)", "A sensor with the minimum, maximum, mean, median, last, range or sum of other sensors");

#[async_trait]
impl Integration for MinMax {
    fn meta(&self) -> &Meta {
        &MIN_MAX_META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name", "entity_ids"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "icon": { "type": "string", "title": "Icon" },
                "entity_ids": { "type": ["array", "string"], "title": "Sensors", "format": "entities", "x-domains": ["sensor", "number", "input_number"] },
                "type": { "type": "string", "title": "Statistic", "enum": ["min", "max", "mean", "median", "last", "range", "sum"], "default": "max" },
                "round_digits": { "type": "integer", "title": "Decimals", "default": 2, "minimum": 0, "maximum": 6 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let agg = ctx.opt_str("type").unwrap_or_else(|| "max".into());
        if !AGGREGATES.contains(&agg.as_str()) {
            bail!("unknown type '{agg}'");
        }
        let cfg = Cfg {
            kind: "sensor".into(),
            all: false,
            agg,
            ignore_non_numeric: true,
            round: Some(ctx.opt_f64("round_digits").unwrap_or(2.0) as i32),
            unit: None,
            device_class: None,
            state_class: Some("measurement".into()),
        };
        start(ctx, "min_max", "sensor", opt_list(ctx, "entity_ids"), cfg)
    }
}

#[derive(Clone)]
struct Cfg {
    kind: String,
    all: bool,
    agg: String,
    ignore_non_numeric: bool,
    round: Option<i32>,
    unit: Option<String>,
    device_class: Option<String>,
    state_class: Option<String>,
}

fn start(ctx: &mut SetupCtx, uid: &str, domain: &str, members: Vec<String>, cfg: Cfg) -> Result<()> {
    if members.is_empty() {
        bail!("pick at least one member");
    }
    let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
    let controllable = !matches!(domain, "sensor" | "binary_sensor");
    let id = ctx.add_entity(uid, domain, &name, None, None, None);
    if members.contains(&id) {
        bail!("a group can't contain itself");
    }
    let rt = Arc::new(Rt {
        hub: ctx.hub.clone(),
        id: id.clone(),
        owner: format!("group:{}", ctx.entry.entry_id),
        members: members.clone(),
        base: base_attrs(&name, ctx.opt_str("icon")),
        cfg,
    });
    if controllable {
        ctx.hub.services.set_owner(&id, rt.clone());
    }
    rt.publish(&Context::new());
    let w = rt.clone();
    watch(ctx, members.into_iter().collect::<HashSet<_>>(), move |_, _, c| w.publish(c));
    Ok(())
}

struct Rt {
    hub: Arc<Hub>,
    id: String,
    owner: String,
    members: Vec<String>,
    base: Attributes,
    cfg: Cfg,
}

impl Rt {
    fn publish(&self, ctx: &Context) {
        let states: Vec<State> = self.members.iter().filter_map(|m| self.hub.states.get(m)).collect();
        let (st, extra) = combine(&self.cfg, &states);
        let mut a = self.base.clone();
        a.insert("entity_id".into(), json!(self.members));
        a.extend(extra);
        let child = Context { id: ulid::Ulid::new().to_string(), user_id: ctx.user_id.clone(), parent_id: Some(ctx.id.clone()) };
        self.hub.set_state(&self.id, &st, a, child);
    }
}

fn avail(s: &State) -> bool {
    s.state != STATE_UNAVAILABLE && s.state != STATE_UNKNOWN
}

/// Combined (state, attributes) of a group over its members' states.
fn combine(c: &Cfg, states: &[State]) -> (String, Attributes) {
    let mut a = Attributes::new();
    let live: Vec<&State> = states.iter().filter(|s| avail(s)).collect();
    if c.kind == "sensor" {
        return aggregate_sensor(c, states, &mut a);
    }
    if let Some(dc) = &c.device_class {
        a.insert("device_class".into(), json!(dc));
    }
    if live.is_empty() {
        let all_unknown = !states.is_empty() && states.iter().all(|s| s.state == STATE_UNKNOWN);
        return (if all_unknown { STATE_UNKNOWN } else { STATE_UNAVAILABLE }.into(), a);
    }
    let any = |f: &dyn Fn(&str) -> bool| live.iter().any(|s| f(&s.state));
    let mean = |k: &str, only_on: bool| -> Option<f64> {
        let v: Vec<f64> = live.iter().filter(|s| !only_on || s.state == "on").filter_map(|s| s.attributes.get(k).and_then(Value::as_f64)).collect();
        (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
    };
    let state = match c.kind.as_str() {
        "cover" => {
            if let Some(p) = mean("current_position", false) {
                a.insert("current_position".into(), json!(p.round() as i64));
            }
            if let Some(p) = mean("current_tilt_position", false) {
                a.insert("current_tilt_position".into(), json!(p.round() as i64));
            }
            if any(&|s| s == "opening") {
                "opening"
            } else if any(&|s| s == "closing") {
                "closing"
            } else if any(&|s| s == "open") {
                "open"
            } else {
                "closed"
            }
        }
        "lock" => {
            if any(&|s| s == "jammed") {
                "jammed"
            } else if any(&|s| s == "unlocking") {
                "unlocking"
            } else if any(&|s| s == "locking") {
                "locking"
            } else if any(&|s| s == "unlocked" || s == "open") {
                "unlocked"
            } else {
                "locked"
            }
        }
        _ => {
            let on = if c.all { live.iter().all(|s| s.state == "on") } else { any(&|s| s == "on") };
            if c.kind == "light" {
                if let Some(b) = mean("brightness", true) {
                    a.insert("brightness".into(), json!(b.round() as i64));
                }
                let mut modes: Vec<Value> = Vec::new();
                for s in &live {
                    for m in s.attributes.get("supported_color_modes").and_then(Value::as_array).into_iter().flatten() {
                        if !modes.contains(m) {
                            modes.push(m.clone());
                        }
                    }
                }
                if !modes.is_empty() {
                    a.insert("supported_color_modes".into(), Value::Array(modes));
                }
                if let Some(first) = live.iter().find(|s| s.state == "on") {
                    for k in ["color_mode", "color_temp_kelvin", "hs_color", "rgb_color", "xy_color"] {
                        if let Some(v) = first.attributes.get(k) {
                            a.insert(k.into(), v.clone());
                        }
                    }
                }
                for (k, f) in [("min_color_temp_kelvin", f64::min as fn(f64, f64) -> f64), ("max_color_temp_kelvin", f64::max)] {
                    if let Some(v) = live.iter().filter_map(|s| s.attributes.get(k).and_then(Value::as_f64)).reduce(f) {
                        a.insert(k.into(), json!(v));
                    }
                }
            }
            if c.kind == "fan" {
                if let Some(p) = mean("percentage", true) {
                    a.insert("percentage".into(), json!(p.round() as i64));
                }
                if live.iter().any(|s| s.attributes.get("oscillating") == Some(&json!(true))) {
                    a.insert("oscillating".into(), json!(true));
                }
            }
            if on {
                "on"
            } else {
                "off"
            }
        }
    };
    (state.into(), a)
}

fn aggregate_sensor(c: &Cfg, states: &[State], a: &mut Attributes) -> (String, Attributes) {
    let first_attr = |k: &str| states.iter().find_map(|s| s.attributes.get(k).cloned());
    if let Some(u) = c.unit.clone().map(Value::String).or_else(|| first_attr("unit_of_measurement")) {
        a.insert("unit_of_measurement".into(), u);
    }
    if let Some(dc) = c.device_class.clone().map(Value::String).or_else(|| first_attr("device_class")) {
        a.insert("device_class".into(), dc);
    }
    a.insert("state_class".into(), json!(c.state_class.clone().unwrap_or_else(|| "measurement".into())));
    let vals: Vec<(&State, f64)> = states.iter().filter_map(|s| s.as_f64().filter(|v| v.is_finite()).map(|v| (s, v))).collect();
    if vals.is_empty() || (!c.ignore_non_numeric && vals.len() < states.len()) {
        let all_unavailable = !states.is_empty() && states.iter().all(|s| s.state == STATE_UNAVAILABLE);
        return (if all_unavailable { STATE_UNAVAILABLE } else { STATE_UNKNOWN }.into(), a.clone());
    }
    let (v, extra) = aggregate(&c.agg, &vals);
    a.extend(extra);
    let s = match c.round {
        Some(d) => fmt_round(v, d),
        None => fmt_round(v, 6),
    };
    (s, a.clone())
}

/// Aggregate numeric member values; attributes name the min/max/last member.
pub fn aggregate(kind: &str, vals: &[(&State, f64)]) -> (f64, Attributes) {
    let mut a = Attributes::new();
    let nums: Vec<f64> = vals.iter().map(|(_, v)| *v).collect();
    let n = nums.len() as f64;
    let sum: f64 = nums.iter().sum();
    let min = vals.iter().min_by(|x, y| x.1.total_cmp(&y.1));
    let max = vals.iter().max_by(|x, y| x.1.total_cmp(&y.1));
    let last = vals.iter().max_by_key(|(s, _)| s.last_updated);
    let v = match kind {
        "min" => {
            a.insert("min_entity_id".into(), json!(min.map(|m| &m.0.entity_id)));
            min.map(|m| m.1).unwrap_or_default()
        }
        "max" => {
            a.insert("max_entity_id".into(), json!(max.map(|m| &m.0.entity_id)));
            max.map(|m| m.1).unwrap_or_default()
        }
        "last" => {
            a.insert("last_entity_id".into(), json!(last.map(|m| &m.0.entity_id)));
            last.map(|m| m.1).unwrap_or_default()
        }
        "median" => {
            let mut s = nums.clone();
            s.sort_by(f64::total_cmp);
            let m = s.len() / 2;
            if s.len() % 2 == 0 {
                (s[m - 1] + s[m]) / 2.0
            } else {
                s[m]
            }
        }
        "range" => max.map(|m| m.1).unwrap_or_default() - min.map(|m| m.1).unwrap_or_default(),
        "sum" => sum,
        "product" => nums.iter().product(),
        "stdev" => {
            if nums.len() < 2 {
                0.0
            } else {
                let mean = sum / n;
                (nums.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt()
            }
        }
        _ => sum / n,
    };
    (v, a)
}

#[async_trait]
impl EntityOwner for Rt {
    fn owner_name(&self) -> String {
        self.owner.clone()
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        // Fan out to the members of the group's own domain (others ignore the call).
        let domain = self.cfg.kind.as_str();
        let targets: Vec<String> = self.members.iter().filter(|m| m.split('.').next() == Some(domain)).cloned().collect();
        if targets.is_empty() {
            return Ok(Value::Null);
        }
        // As the caller: each member is checked on its own (scope, sensitive class such as
        // a garage door in a "Doors" group, step-up from away), not as the group.
        hub.call_service_by(call.actor.as_ref(), &call.domain, &call.service, Target::entities(targets), call.data.clone(), call.context.child()).await?;
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn light_group_state_and_fan_out() {
        let (h, _d) = hub();
        virtual_entity(&h, "light.a", "off", json!({"brightness": 0, "supported_color_modes": ["brightness"]}));
        virtual_entity(&h, "light.b", "on", json!({"brightness": 100, "supported_color_modes": ["color_temp"]}));
        let _c = setup(&h, &Group, "group", "g1", json!({"group_type": "light", "name": "Kitchen lights", "entities": ["light.a", "light.b"]})).await.unwrap();
        assert_eq!(state(&h, "light.kitchen_lights"), "on");
        assert_eq!(attr(&h, "light.kitchen_lights", "brightness"), json!(100));
        assert_eq!(attr(&h, "light.kitchen_lights", "entity_id"), json!(["light.a", "light.b"]));
        assert_eq!(attr(&h, "light.kitchen_lights", "supported_color_modes"), json!(["brightness", "color_temp"]));
        call(&h, "light", "turn_on", json!({"entity_id": "light.kitchen_lights", "brightness": 50})).await.unwrap();
        assert_eq!(state(&h, "light.a"), "on");
        assert_eq!(attr(&h, "light.a", "brightness"), json!(50));
        call(&h, "light", "toggle", json!({"entity_id": "light.kitchen_lights"})).await.unwrap();
        assert_eq!((state(&h, "light.a"), state(&h, "light.b")), ("off".into(), "off".into()));
        wait_for(|| state(&h, "light.kitchen_lights") == "off", "group off").await;
    }

    #[tokio::test]
    async fn all_option_cover_and_unavailable() {
        let (h, _d) = hub();
        virtual_entity(&h, "switch.a", "on", json!({}));
        virtual_entity(&h, "switch.b", "off", json!({}));
        let _c =
            setup(&h, &Group, "group", "g1", json!({"group_type": "switch", "name": "Both", "entities": "switch.a, switch.b", "all": true})).await.unwrap();
        assert_eq!(state(&h, "switch.both"), "off");
        set(&h, "switch.b", "on");
        wait_for(|| state(&h, "switch.both") == "on", "all on").await;
        set(&h, "switch.a", "unavailable");
        set(&h, "switch.b", "unavailable");
        wait_for(|| state(&h, "switch.both") == "unavailable", "all unavailable").await;

        virtual_entity(&h, "cover.l", "open", json!({"current_position": 100}));
        virtual_entity(&h, "cover.r", "closed", json!({"current_position": 0}));
        let _g = setup(&h, &Group, "group", "g2", json!({"group_type": "cover", "name": "Blinds", "entities": ["cover.l", "cover.r"]})).await.unwrap();
        assert_eq!(state(&h, "cover.blinds"), "open");
        assert_eq!(attr(&h, "cover.blinds", "current_position"), json!(50));
        call(&h, "cover", "close_cover", json!({"entity_id": "cover.blinds"})).await.unwrap();
        wait_for(|| state(&h, "cover.blinds") == "closed", "closed").await;
        assert!(setup(&h, &Group, "group", "g3", json!({"group_type": "media", "name": "x", "entities": ["a.b"]})).await.is_err());
    }

    #[tokio::test]
    async fn sensor_group_and_min_max() {
        let (h, _d) = hub();
        for (id, v) in [("sensor.t1", "20"), ("sensor.t2", "22.5"), ("sensor.t3", "unavailable")] {
            h.states.set(id, v, json!({"unit_of_measurement": "°C", "device_class": "temperature"}).as_object().cloned().unwrap(), false, Context::new());
        }
        let _a = setup(
            &h,
            &Group,
            "group",
            "g1",
            json!({"group_type": "sensor", "name": "Avg", "entities": ["sensor.t1", "sensor.t2", "sensor.t3"], "type": "mean"}),
        )
        .await
        .unwrap();
        assert_eq!(state(&h, "sensor.avg"), "unknown", "non-numeric member without ignore_non_numeric");
        let _b = setup(
            &h,
            &Group,
            "group",
            "g2",
            json!({"group_type": "sensor", "name": "Avg2", "entities": ["sensor.t1", "sensor.t2", "sensor.t3"], "type": "mean", "ignore_non_numeric": true}),
        )
        .await
        .unwrap();
        assert_eq!(state(&h, "sensor.avg2"), "21.25");
        assert_eq!(attr(&h, "sensor.avg2", "unit_of_measurement"), json!("°C"));
        let _m = setup(
            &h,
            &MinMax,
            "min_max",
            "m1",
            json!({"name": "Warmest", "entity_ids": ["sensor.t1", "sensor.t2", "sensor.t3"], "type": "max", "round_digits": 0}),
        )
        .await
        .unwrap();
        assert_eq!(state(&h, "sensor.warmest"), "23");
        assert_eq!(attr(&h, "sensor.warmest", "max_entity_id"), json!("sensor.t2"));
        set(&h, "sensor.t3", "30.4");
        wait_for(|| state(&h, "sensor.warmest") == "30", "max follows").await;
        wait_for(|| state(&h, "sensor.avg") == "24.3", "mean with all numeric").await;
    }

    #[test]
    fn aggregates() {
        let mk = |id: &str| State {
            entity_id: id.into(),
            state: "0".into(),
            attributes: Default::default(),
            last_changed: chrono::Utc::now(),
            last_updated: chrono::Utc::now(),
            context: Context::new(),
        };
        let (a, b, c) = (mk("sensor.a"), mk("sensor.b"), mk("sensor.c"));
        let v = [(&a, 1.0), (&b, 4.0), (&c, 7.0)];
        assert_eq!(aggregate("median", &v).0, 4.0);
        assert_eq!(aggregate("range", &v).0, 6.0);
        assert_eq!(aggregate("sum", &v).0, 12.0);
        assert_eq!(aggregate("product", &v).0, 28.0);
        assert_eq!(aggregate("stdev", &v).0, 3.0);
        assert_eq!(aggregate("last", &v).1["last_entity_id"], "sensor.c");
        assert_eq!(aggregate("min", &v).1["min_entity_id"], "sensor.a");
        assert_eq!(aggregate("median", &v[..2]).0, 2.5);
    }

    /// Fan-out runs as the caller: a member without the garage grant cannot open the
    /// garage door through a "Doors" cover group; an admin can.
    #[tokio::test]
    async fn fan_out_checks_each_member_as_the_caller() {
        use crate::auth::perm::Permissions;
        use crate::auth::{Actor, Principal, Role, Scope};
        let (h, _d) = hub();
        virtual_entity(&h, "cover.garage", "closed", json!({"device_class": "garage"}));
        virtual_entity(&h, "cover.blind", "closed", json!({"device_class": "blind"}));
        let _c = setup(
            &h,
            &Group,
            "group",
            "g1",
            json!({"group_type": "cover", "name": "Doors", "device_class": "blind", "entities": ["cover.garage", "cover.blind"]}),
        )
        .await
        .unwrap();
        let who = |role: Role| {
            let scope = Scope { all: true, ..Default::default() };
            Arc::new(Actor::new(Principal::new(Some("u".into()), "U".into(), role, Arc::new(Permissions::compile(role, &scope, Some(&h))))))
        };
        let member = who(Role::Member);
        // The group itself looks like a blind (not sensitive): only checking each member stops this.
        member.authorize(&h, "cover", "open_cover", &Target::entities(["cover.doors"]), &Default::default()).expect("the group alone is allowed");
        let r =
            h.call_service_by(Some(&member), "cover", "open_cover", Target::entities(["cover.doors"]), Default::default(), crate::core::Context::new()).await;
        assert!(r.is_err(), "the member may not open the garage");
        assert_eq!(state(&h, "cover.garage"), "closed");
        let admin = who(Role::Admin);
        h.call_service_by(Some(&admin), "cover", "open_cover", Target::entities(["cover.doors"]), Default::default(), crate::core::Context::new())
            .await
            .unwrap();
        wait_for(|| state(&h, "cover.garage") == "open", "garage opened by the admin").await;
    }
}
