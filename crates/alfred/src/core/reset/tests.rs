use super::*;
use crate::auth::{Auth, TokenKind};
use crate::core::storage::{HistoryPoint, LogbookEntry};
use crate::core::CoreConfig;

const SECRETS: &[&str] = &["sk-ant-SECRETKEY123", "hue-secret-pw", "backup-secret-pw", "password123"];

struct Seeded {
    dir: tempfile::TempDir,
    owner: String,
    u2: String,
    u3: String,
    /// (token id) of two owner sessions and one of u3.
    owner_t1: String,
    owner_t2: String,
}

fn db(dir: &Path) -> Storage {
    Storage::open(&dir.join(DB)).unwrap()
}

/// A hub's config dir with something in every category.
fn seed() -> Seeded {
    let dir = tempfile::tempdir().unwrap();
    let st = db(dir.path());
    let auth = Auth::new(st.clone());
    let owner = auth.onboard("olivia", "password123", "Olivia", None, true).unwrap().id;
    let u2 = auth.create_user("bob", "password123", "Bob", false).unwrap().id;
    let u3 = auth.create_user("carol", "password123", "Carol", false).unwrap().id;
    let t1 = auth.issue(&owner, "this browser", TokenKind::Session).unwrap();
    let t2 = auth.issue(&owner, "phone", TokenKind::Session).unwrap();
    auth.issue(&u3, "carol phone", TokenKind::Session).unwrap();
    let owner_t1 = auth.token_info(&t1).unwrap().id;
    let owner_t2 = auth.token_info(&t2).unwrap().id;
    let set = |k: &str, v: Value| st.set(k, &v).unwrap();
    set("auth/guest_links/g1", json!({ "id": "g1" }));
    set("oauth/clients/c1", json!({ "id": "c1" }));
    set("ai/config", json!({ "provider": "anthropic", "model": "x" }));
    set("ai/api_key", json!("sk-ant-SECRETKEY123"));
    set("ai/undo", json!([]));
    set("ai/audit/01A", json!({ "tool": "x" }));
    set("config_entries/e1", json!({ "entry_id": "e1", "domain": "hue", "title": "Hue", "data": { "password": "hue-secret-pw" } }));
    set("oauth2/tokens/e1", json!({ "access_token": "x" }));
    set("nordpool/e1", json!([1, 2]));
    set("registry/entities", json!({ "light.kitchen": { "entity_id": "light.kitchen", "platform": "hue", "area_id": "kitchen" } }));
    set("registry/devices", json!({ "d1": { "id": "d1", "name": "Bulb", "platform": "hue", "area_id": "kitchen", "identifiers": [] } }));
    set("core/states", json!([]));
    set("registry/areas", json!({ "kitchen": { "id": "kitchen", "name": "Kitchen" } }));
    set("house/plan", json!({ "rooms": [] }));
    set("automations/a1", json!({ "id": "a1", "actions": [{ "action": "light.turn_on", "target": { "entity_id": "light.kitchen" } }] }));
    set("automations/a2", json!({ "id": "a2", "actions": [{ "target": { "area_id": "kitchen" } }] }));
    set("scripts/s1", json!({ "id": "s1" }));
    set("blueprints/automation/x.yaml", json!({}));
    set("automation_runs/r1", json!({}));
    set("dashboards/d1", json!({ "id": "d1", "cards": [{ "entity": "light.kitchen" }] }));
    set("dashboard_resources/list", json!([{ "id": "r1", "name": "X card", "enabled": true }]));
    set("energy/config", json!({ "grid": "sensor.grid" }));
    set("savings/days", json!([]));
    set("heating/config", json!({}));
    set("learning/model", json!({}));
    set("ai/conv/c-owner", json!({ "id": "c-owner", "user_id": owner, "messages": [] }));
    set("ai/conv/c-carol", json!({ "id": "c-carol", "user_id": u3, "messages": [] }));
    set("core/notifications", json!([{ "notification_id": "n1" }]));
    set("access/audit/01OLD", json!({ "id": "01OLD", "kind": "sign_in", "outcome": "ok", "at": "2026-01-01T00:00:00Z" }));
    set("voice/pipelines/p1", json!({ "id": "p1", "conversation_engine": "assistant", "stt_engines": ["stt.whisper"] }));
    set("plugin_options/acme", json!({}));
    set("backups/config", json!({ "password": "backup-secret-pw" }));
    set("remote/config", json!({ "enabled": true }));
    set("auth/trusted_networks", json!(["192.168.1.0/24"]));
    st.set("core/config", &CoreConfig { location_name: "Maple House".into(), ..Default::default() }).unwrap();
    set("auth/security", json!({ "step_up": true }));
    set("core/initialized", json!(true));
    let now = Utc::now();
    st.history_append(&[("light.kitchen".into(), HistoryPoint { state: "on".into(), attributes: Default::default(), last_changed: now })]).unwrap();
    st.logbook_append(&[LogbookEntry { when: now, entity_id: None, name: "x".into(), message: "y".into(), domain: None, context_user_id: None }]).unwrap();
    st.stats_put(&[("sensor.grid".into(), 0, json!({ "sum": 1 }))]).unwrap();
    drop(auth);
    drop(st);
    let d = dir.path();
    for (rel, body) in [
        ("tls/ca.pem", "x"),
        (".backups/alfred-backup-20260101-000000.tar.gz", "x"),
        ("plugins/acme/plugin.toml", "x"),
        ("plugin_data/acme/state", "x"),
        ("media/snap.jpg", "x"),
        ("tts_cache/a.wav", "x"),
        ("voice/sentences/en.yaml", "x"),
        ("blueprints/automation/x.yaml", "x"),
        ("logs/alfred.log", "x"),
        ("www/cards/r1.js", "customElements.define('x-card', class extends HTMLElement {});"),
        ("alfred.toml", "[http]\n"),
        ("update/staged", "x"),
    ] {
        std::fs::create_dir_all(d.join(rel).parent().unwrap()).unwrap();
        std::fs::write(d.join(rel), body).unwrap();
    }
    Seeded { dir, owner, u2, u3, owner_t1, owner_t2 }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &to.join(e.file_name()));
        } else {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

fn keys(dir: &Path) -> Vec<String> {
    db(dir).keys("").unwrap()
}

fn run(dir: &Path, plan: &Plan) -> Outcome {
    stage(dir, plan).unwrap();
    let o = apply_pending(dir).expect("staged");
    assert!(!dir.join(PENDING).exists(), "plan removed after applying");
    o
}

fn plan_of(cats: &[Category]) -> Plan {
    let mut p = Plan::new(cats.iter().copied().collect());
    p.by = Some(Actor { id: "u".into(), name: "Olivia".into() });
    p
}

fn conv_user(st: &Storage, key: &str) -> Option<String> {
    st.get::<Value>(key).unwrap().and_then(|v| v["user_id"].as_str().map(str::to_owned))
}

#[test]
fn every_seeded_key_has_the_expected_category() {
    let cases = [
        ("auth/users/x", Some(C::Accounts)),
        ("auth/tokens/abc", Some(C::Sessions)),
        ("oauth/clients/c", Some(C::Sessions)),
        ("auth/guest_links/l", Some(C::Sessions)),
        ("auth/schema", None),
        ("core/initialized", None),
        ("ai/api_key", Some(C::Ai)),
        ("ai/conv/1", Some(C::Chats)),
        ("dashboard_resources/list", Some(C::Dashboards)),
        ("ai/audit/1", Some(C::AccessLog)),
        ("ai/audit_reads/1", Some(C::AccessLog)),
        ("access/audit/1", Some(C::AccessLog)),
        ("config_entries/e", Some(C::Integrations)),
        ("application_credentials/spotify", Some(C::Integrations)),
        ("oauth2/tokens/e", Some(C::Integrations)),
        ("voice/wyoming_info/e", Some(C::Integrations)),
        ("utility_meter/u1", Some(C::Integrations)),
        ("tuya/ir_codes/d", Some(C::Integrations)),
        ("voice/pipelines/p", Some(C::Voice)),
        ("registry/entities", Some(C::Devices)),
        ("registry/areas", Some(C::Rooms)),
        ("registry/floors", Some(C::Rooms)),
        ("house/plan", Some(C::Rooms)),
        ("climate_schedule/climate.x", Some(C::Automations)),
        ("automation_runs/r", Some(C::History)),
        ("smart_charge/sessions", Some(C::Energy)),
        ("smart_charge/config", Some(C::Learning)),
        ("brief/log", Some(C::Notifications)),
        ("plugin_store/acme/k", Some(C::Plugins)),
        ("plugins/registries", Some(C::Plugins)),
        ("backups/config", Some(C::Backups)),
        ("remote/config", Some(C::Network)),
        ("auth/trusted_networks", Some(C::Network)),
        ("auth/security", Some(C::Settings)),
        ("core/config", Some(C::Settings)),
        ("repairs/ignored", Some(C::Settings)),
    ];
    for (k, c) in cases {
        assert_eq!(category_of(k), c, "{k}");
    }
    for c in Category::ALL {
        assert_eq!(Category::parse(c.id()), Some(c));
        assert!(!c.label().is_empty() && !c.description().is_empty());
        assert!(c.label_key().starts_with("reset.category.") && c.description_key().ends_with(".description"));
    }
}

/// Erase one category at a time: exactly its keys, history and folders go, the rest stays.
#[test]
fn each_category_erases_only_its_own_data() {
    let template = seed();
    for c in Category::ALL {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        copy_dir(template.dir.path(), d);
        let before = keys(d);
        let o = run(d, &plan_of(&[c]));
        assert!(o.ok, "{c:?}: {:?}", o.error);
        assert_eq!(o.erased, vec![c]);
        let after = keys(d);
        for k in &before {
            let gone_expected =
                category_of(k) == Some(c) || (c == C::Accounts && k.starts_with("auth/tokens/")) || (c == C::Accounts && k.starts_with("ai/conv/"));
            assert_eq!(!after.contains(k), gone_expected, "{c:?}: key {k}");
        }
        // The reset's own entry is always there, even when the access log was erased.
        let audit: Vec<_> = after.iter().filter(|k| k.starts_with("access/audit/") && !k.ends_with("01OLD")).collect();
        assert_eq!(audit.len(), 1, "{c:?}");
        let (h, l, st) = db(d).bulk_counts().unwrap();
        if c == C::History {
            assert_eq!((h, l, st), (0, 0, 0));
        } else {
            assert_eq!((h, l, st), (1, 1, 1), "{c:?}");
        }
        for (name, cat) in FILES {
            assert_eq!(d.join(name).exists(), *cat != c, "{c:?}: {name}");
            assert_eq!(d.join(PRE_RESET_FILES).join(name).exists(), *cat == c, "{c:?}: copy of {name}");
        }
        // Never touched.
        assert!(d.join("alfred.toml").exists() && d.join("update/staged").exists());
        assert!(d.join(PRE_RESET_DB).exists(), "{c:?}: pre-reset copy kept");
        assert_eq!(Storage::open(&d.join(PRE_RESET_DB)).unwrap().keys("").unwrap().len(), before.len());
        assert!(o.copy_until.is_some());
    }
}

#[test]
fn keep_users_keeps_those_accounts_with_their_password_and_drops_the_rest_with_their_tokens_and_chats() {
    let s = seed();
    let d = s.dir.path();
    let mut p = plan_of(&[C::Accounts]);
    p.keep_users = vec![s.owner.clone(), s.u2.clone()];
    assert!(run(d, &p).ok);
    let st = db(d);
    let auth = Auth::new(st.clone());
    let ids: Vec<String> = auth.users().into_iter().map(|u| u.id).collect();
    assert!(ids.contains(&s.owner) && ids.contains(&s.u2) && !ids.contains(&s.u3));
    // Sessions box not ticked: the owner's sign-ins stay, carol's went with her account.
    assert_eq!(auth.tokens(&s.owner).len(), 2);
    assert!(auth.all_tokens().iter().all(|t| t.user_id != s.u3));
    // Kept accounts keep their password (and owner role).
    assert!(matches!(auth.login("olivia", "password123", "127.0.0.1", false), Ok(crate::auth::Login::Token(..))));
    assert!(matches!(auth.login("bob", "password123", "127.0.0.1", false), Ok(crate::auth::Login::Token(..))));
    assert_eq!(auth.owner().unwrap().id, s.owner);
    assert_eq!(conv_user(&st, "ai/conv/c-owner"), Some(s.owner.clone()));
    assert!(conv_user(&st, "ai/conv/c-carol").is_none());
    assert!(!p.onboarding());
}

#[test]
fn erasing_sessions_keeps_only_the_owners_current_sign_in() {
    let s = seed();
    let d = s.dir.path();
    let mut p = plan_of(&[C::Accounts, C::Sessions]);
    p.keep_users = vec![s.owner.clone()];
    p.keep_tokens = vec![s.owner_t1.clone()];
    assert!(run(d, &p).ok);
    let st = db(d);
    let auth = Auth::new(st.clone());
    let left: Vec<String> = auth.all_tokens().into_iter().map(|t| t.id).collect();
    assert_eq!(left, vec![s.owner_t1.clone()]);
    assert!(!left.contains(&s.owner_t2));
    assert_eq!(auth.users().len(), 1);
    assert!(st.get::<Value>("oauth/clients/c1").unwrap().is_none());
    assert!(st.get::<Value>("auth/guest_links/g1").unwrap().is_none());
}

#[test]
fn no_kept_account_means_onboarding() {
    let s = seed();
    let d = s.dir.path();
    let p = plan_of(&[C::Accounts, C::Sessions]);
    assert!(p.onboarding());
    assert!(run(d, &p).ok);
    let auth = Auth::new(db(d));
    assert!(auth.needs_onboarding());
    assert!(auth.all_tokens().is_empty());
}

#[test]
fn erasing_rooms_clears_room_assignments_of_kept_devices() {
    let s = seed();
    let d = s.dir.path();
    assert!(run(d, &plan_of(&[C::Rooms])).ok);
    let st = db(d);
    let e: Value = st.get("registry/entities").unwrap().unwrap();
    assert!(e["light.kitchen"]["area_id"].is_null());
    assert_eq!(e["light.kitchen"]["platform"], "hue");
    let dv: Value = st.get("registry/devices").unwrap().unwrap();
    assert!(dv["d1"]["area_id"].is_null());
    assert_eq!(dv["d1"]["name"], "Bulb");
}

#[test]
fn erase_everything_leaves_a_brand_new_hub_and_no_copies() {
    let s = seed();
    let d = s.dir.path();
    std::fs::write(d.join("alfred.redb.pre-restore"), "old").unwrap();
    let p = plan_of(&Category::ALL);
    assert!(p.everything() && !p.keep_copy());
    let o = run(d, &p);
    assert!(o.ok && o.copy_until.is_none() && o.warnings.is_empty(), "{o:?}");
    let left = keys(d);
    assert_eq!(left.len(), 1, "only the reset's log entry: {left:?}");
    assert!(left[0].starts_with("access/audit/"));
    assert_eq!(db(d).bulk_counts().unwrap(), (0, 0, 0));
    for name in [PRE_RESET_DB, PRE_RESET_FILES, "alfred.redb.pre-restore", ".backups", "tls", "plugins", "media"] {
        assert!(!d.join(name).exists(), "{name}");
    }
    assert!(d.join("alfred.toml").exists());
    assert!(Auth::new(db(d)).needs_onboarding());
}

#[test]
fn the_reset_log_entry_lists_categories_and_never_secrets() {
    let s = seed();
    let d = s.dir.path();
    let mut p = plan_of(&[C::AccessLog, C::Accounts, C::Ai, C::Integrations]);
    p.keep_users = vec![s.owner.clone()];
    p.by = Some(Actor { id: s.owner.clone(), name: "Olivia".into() });
    p.ip = Some("192.168.1.20".into());
    p.backup = Some("alfred-backup-20261210-101010.tar.gz".into());
    assert!(run(d, &p).ok);
    let log = crate::auth::audit::AccessLog::new(db(d));
    let (entries, _) = log.list(&Default::default());
    assert_eq!(entries.len(), 1, "the old log is gone; the reset is the first entry");
    let e = &entries[0];
    assert_eq!(e.kind, "factory_reset");
    assert_eq!(e.user_id.as_deref(), Some(s.owner.as_str()));
    assert_eq!(e.user.as_deref(), Some("Olivia"));
    assert_eq!(e.source.as_deref(), Some("local"));
    assert_eq!(e.action.as_deref(), Some("erased accounts (kept 1), ai, integrations, access_log"));
    assert!(e.reason.as_deref().unwrap().contains("alfred-backup-20261210-101010.tar.gz"));
    let all = serde_json::to_string(&entries).unwrap();
    for secret in SECRETS {
        assert!(!all.contains(secret), "{secret}");
    }
    // The staged plan itself holds no secrets either.
    let plan_json = serde_json::to_string(&p).unwrap();
    for secret in SECRETS {
        assert!(!plan_json.contains(secret));
    }
}

#[test]
fn a_failed_reset_leaves_the_database_intact_and_raises_a_repair() {
    let s = seed();
    let d = s.dir.path();
    let before = keys(d);
    // The new database cannot be created (a folder is in the way).
    std::fs::create_dir_all(d.join(NEW_DB).join("x")).unwrap();
    let o = run(d, &plan_of(&[C::Devices, C::History]));
    assert!(!o.ok);
    assert!(o.error.is_some());
    assert_eq!(keys(d), before, "database untouched");
    assert_eq!(db(d).bulk_counts().unwrap(), (1, 1, 1));
    assert!(d.join("media/snap.jpg").exists());
    assert!(!d.join(PRE_RESET_DB).exists());
    assert_eq!(last_outcome(d).map(|o| o.ok), Some(false));
    // A broken plan file is refused the same way.
    std::fs::write(d.join(PENDING), b"{ not json").unwrap();
    let o = apply_pending(d).unwrap();
    assert!(!o.ok && !d.join(PENDING).exists());
    assert_eq!(keys(d), before);
    // Unknown categories are refused too.
    std::fs::write(d.join(PENDING), br#"{"version":1,"created_at":"2026-12-10T00:00:00Z","erase":["everything_else"]}"#).unwrap();
    assert!(!apply_pending(d).unwrap().ok);
    assert_eq!(keys(d), before);
}

#[tokio::test]
async fn a_failed_reset_shows_in_repairs() {
    let s = seed();
    let d = s.dir.path();
    std::fs::write(d.join(PENDING), b"{ not json").unwrap();
    apply_pending(d).unwrap();
    let hub = Hub::new(db(d), d.to_owned()).unwrap();
    let r = crate::repairs::collect(&hub, None, None, None);
    let i = r.issues.iter().find(|i| i.id == "system:reset").expect("reset repair");
    assert_eq!(i.title, "The reset didn't finish");
    assert!(i.description.contains("Nothing was erased"));
}

#[test]
fn a_start_that_stopped_after_the_database_step_only_redoes_the_files() {
    let s = seed();
    let d = s.dir.path();
    let mut p = plan_of(&[C::Media]);
    assert!(run(d, &p).ok);
    let audit = keys(d).into_iter().filter(|k| k.starts_with("access/audit/")).count();
    // Pretend the hub died after swapping the database: the plan says db_done.
    std::fs::create_dir_all(d.join("media")).unwrap();
    std::fs::write(d.join("media/new.jpg"), "x").unwrap();
    p.db_done = true;
    run(d, &p);
    assert!(!d.join("media").exists());
    assert_eq!(keys(d).into_iter().filter(|k| k.starts_with("access/audit/")).count(), audit, "no second log entry");
}

#[test]
fn copies_are_removed_a_day_after_the_reset() {
    let s = seed();
    let d = s.dir.path();
    let o = run(d, &plan_of(&[C::Media]));
    let until = o.copy_until.unwrap();
    assert!(!cleanup(d, until - Duration::minutes(1)));
    assert!(d.join(PRE_RESET_DB).exists() && d.join(PRE_RESET_FILES).exists());
    assert!(cleanup(d, until + Duration::minutes(1)));
    assert!(!d.join(PRE_RESET_DB).exists() && !d.join(PRE_RESET_FILES).exists());
    assert!(last_outcome(d).is_none());
}

#[test]
fn request_checks() {
    let all = vec!["o".to_string(), "b".into()];
    let set = |c: &[Category]| c.iter().copied().collect::<BTreeSet<_>>();
    assert!(check_request(&set(&[]), &[], &all, "o", false).is_err());
    assert!(check_request(&set(&[C::History]), &[], &all, "o", true).is_ok());
    assert!(check_request(&set(&[C::Accounts]), &["b".into()], &all, "o", false).unwrap_err().to_string().contains("keep yours too"));
    assert!(check_request(&set(&[C::Accounts]), &["o".into(), "b".into()], &all, "o", false).is_ok());
    assert!(check_request(&set(&[C::Accounts]), &["zz".into(), "o".into()], &all, "o", false).is_err());
    assert!(check_request(&set(&[C::Backups]), &[], &all, "o", true).unwrap_err().to_string().contains("untick Backups"));
    assert!(parse_categories(&["history".into(), "nope".into()]).is_err());
}

#[tokio::test]
async fn plan_lists_categories_and_dependencies() {
    let s = seed();
    let d = s.dir.path();
    std::fs::write(d.join(".backups/alfred-backup-20260102-000000.tar.gz"), "x").unwrap();
    let hub = Hub::new(db(d), d.to_owned()).unwrap();
    let users = vec![PlanUser { id: s.owner.clone(), name: "Olivia".into(), username: "olivia".into(), role: "owner".into(), is_you: true }];
    let v = plan_view(&hub, &users, &s.owner).unwrap();
    assert_eq!(v["hub_name"], "Maple House");
    let cats = v["categories"].as_array().unwrap();
    assert_eq!(cats.len(), Category::ALL.len());
    let cat = |id: &str| cats.iter().find(|c| c["id"] == id).unwrap().clone();
    assert_eq!(cat("automations")["count"], 4, "{}", cat("automations"));
    assert_eq!(cat("integrations")["count"], 1);
    assert_eq!(cat("ai")["summary"], "Set up (anthropic)");
    // Every box carries its message keys; the English stays the exact erase description.
    let ai = cat("ai");
    assert_eq!(ai["i18n"]["label"], "reset.category.ai.label");
    assert_eq!(ai["i18n"]["description"], "reset.category.ai.description");
    assert_eq!(ai["i18n"]["summary"], "reset.summary.ai");
    assert_eq!(ai["i18n"]["params"]["provider"], "anthropic");
    assert_eq!(ai["description"], "The AI provider, model and API key the assistant uses.");
    assert_eq!(cat("history")["label"], "History and statistics");
    assert_eq!(cat("automations")["summary"], "2 automations, 1 script, 0 scenes, 1 blueprint", "{}", cat("automations"));
    assert_eq!(cat("automations")["i18n"]["params"]["automations"], 2);
    assert_eq!(cat("backups")["count"], 2);
    assert_eq!(cat("history")["count"], 3);
    assert!(cat("media")["bytes"].as_u64().unwrap() > 0);
    // No secret value in the plan.
    let text = v.to_string();
    for secret in SECRETS {
        assert!(!text.contains(secret), "{secret}");
    }
    let deps: Vec<Dependency> = serde_json::from_value::<Vec<Value>>(v["dependencies"].clone())
        .unwrap()
        .into_iter()
        .map(|d| Dependency {
            id: Box::leak(d["id"].as_str().unwrap().to_owned().into_boxed_str()),
            keep: Box::leak(d["keep"].as_str().unwrap().to_owned().into_boxed_str()),
            erase: Box::leak(d["erase"].as_str().unwrap().to_owned().into_boxed_str()),
            count: d["count"].as_u64().unwrap() as usize,
            message: d["message"].as_str().unwrap().to_owned(),
            i18n: Some(d["i18n"].clone()),
        })
        .collect();
    let by = |id: &str| deps.iter().find(|d| d.id == id).unwrap_or_else(|| panic!("{id} in {deps:?}"));
    assert_eq!(by("automations_devices").count, 1);
    assert!(by("automations_devices").message.starts_with("1 automation, script or scene uses devices you're erasing"));
    assert_eq!(by("backups_any").message, "2 kept backups still hold the data you're erasing; restoring one brings it back.");
    let i = by("backups_any").i18n.clone().unwrap();
    assert_eq!((i["message"].as_str(), i["params"]["n"].as_u64()), (Some("reset.dep.backups_any"), Some(2)));
    assert_eq!(by("automations_rooms").count, 1);
    assert_eq!(by("dashboards_devices").count, 1);
    assert_eq!(by("devices_integrations").count, 1);
    assert_eq!(by("devices_rooms").count, 2);
    assert_eq!(by("voice_ai").count, 1);
    assert_eq!(by("voice_integrations").count, 1);
    assert_eq!(by("energy_history").count, 1);
    assert_eq!(by("chats_accounts").count, 1);
    assert_eq!(by("backups_any").count, 2);

    let sel = |c: &[Category]| c.iter().copied().collect::<BTreeSet<_>>();
    let ids = |c: &[Category]| warnings_for(&deps, &sel(c)).into_iter().map(|d| d.id).collect::<Vec<_>>();
    // Keep automations, erase devices → warned (and backups still hold the data).
    let w = ids(&[C::Devices]);
    assert!(
        w.contains(&"automations_devices") && w.contains(&"dashboards_devices") && w.contains(&"integrations_devices") && w.contains(&"backups_any"),
        "{w:?}"
    );
    // Erasing both sides: nothing to warn about between them.
    let w = ids(&[C::Devices, C::Automations, C::Dashboards, C::Integrations, C::Learning, C::Backups]);
    assert!(!w.contains(&"automations_devices") && !w.contains(&"integrations_devices") && !w.contains(&"backups_any"), "{w:?}");
    // History only: energy charts lose numbers.
    assert_eq!(ids(&[C::History]), vec!["energy_history", "backups_any"]);
    assert!(ids(&[]).is_empty());
}
