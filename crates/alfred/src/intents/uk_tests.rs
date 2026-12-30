//! Ukrainian commands: phrases, word forms, negatives, and the same permission gate as English.

use super::*;
use crate::core::storage::Storage;

async fn home() -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    for (domain, id, name, area, state, attrs) in [
        ("light", "chandelier", "Люстра", "Вітальня", "off", json!({})),
        ("light", "kitchen_light", "Підсвітка", "Кухня", "off", json!({ "aliases": ["лампа над столом"] })),
        ("light", "night", "Нічник", "Спальня", "on", json!({})),
        ("light", "night2", "Нічник", "Дитяча", "off", json!({})),
        ("switch", "tv", "Телевізор", "Вітальня", "off", json!({})),
        ("climate", "heat", "Обігрівач", "Ванна кімната", "heat", json!({ "unit_of_measurement": "°C" })),
        ("cover", "blinds", "Штори", "Спальня", "closed", json!({})),
        ("lock", "door", "Вхідні двері", "Коридор", "locked", json!({})),
        ("scene", "evening", "Вечір", "Вітальня", "unknown", json!({})),
        ("sensor", "t", "Температура повітря", "Вітальня", "21.5", json!({ "device_class": "temperature", "unit_of_measurement": "°C" })),
        ("binary_sensor", "win", "Вікно", "Кухня", "on", json!({ "device_class": "window" })),
        ("person", "petro", "Петро", "", "not_home", json!({})),
    ] {
        let eid = hub.register_entity("test", Some(id), domain, name, None, Some(area).filter(|a| !a.is_empty()), None);
        let mut a = attrs.as_object().cloned().unwrap();
        a.insert("friendly_name".into(), json!(name));
        hub.set_state(&eid, state, a, Context::new());
    }
    // Services that only record what they were asked.
    for (d, s) in [
        ("homeassistant", "turn_on"),
        ("homeassistant", "turn_off"),
        ("homeassistant", "toggle"),
        ("light", "turn_on"),
        ("climate", "set_temperature"),
        ("cover", "open_cover"),
        ("cover", "close_cover"),
        ("cover", "set_cover_position"),
        ("lock", "lock"),
        ("lock", "unlock"),
        ("scene", "turn_on"),
    ] {
        hub.register_service_access(crate::core::Access::Control, d, s, s, s, json!({}), Arc::new(|_, _| Box::pin(async { Ok(Value::Null) })));
    }
    (hub, d)
}

fn name_id(hub: &Arc<Hub>, name: &str, area: &str) -> String {
    hub.states
        .all()
        .into_iter()
        .find(|s| s.name() == name && hub.registry.entity_area(&s.entity_id).and_then(|a| hub.registry.area(&a)).is_some_and(|a| a.name == area))
        .unwrap_or_else(|| panic!("{name} / {area}"))
        .entity_id
}

#[tokio::test]
async fn phrases() {
    let (h, _d) = home().await;
    for (text, intent, targets) in [
        ("Увімкни люстру", "turn_on", &[("Люстра", "Вітальня")][..]),
        ("ввімкни люстру, будь ласка", "turn_on", &[("Люстра", "Вітальня")]),
        ("Альфреде, вимкни люстру!", "turn_off", &[("Люстра", "Вітальня")]),
        ("включить люстру", "turn_on", &[("Люстра", "Вітальня")]),
        ("увімкни світло у вітальні", "turn_on", &[("Люстра", "Вітальня")]),
        ("вимкни світло в спальні", "turn_off", &[("Нічник", "Спальня")]),
        ("увімкни все світло на кухні", "turn_on", &[("Підсвітка", "Кухня")]),
        ("світло на кухні увімкни", "turn_on", &[("Підсвітка", "Кухня")]),
        ("увімкни лампу над столом", "turn_on", &[("Підсвітка", "Кухня")]),
        ("увімкни нічник у дитячій", "turn_on", &[("Нічник", "Дитяча")]),
        ("вимкни телевізор", "turn_off", &[("Телевізор", "Вітальня")]),
        ("перемкни телевізор", "toggle", &[("Телевізор", "Вітальня")]),
        ("постав люстру на п'ятдесят відсотків", "set_brightness", &[("Люстра", "Вітальня")]),
        ("встанови яскравість люстри на 30%", "set_brightness", &[("Люстра", "Вітальня")]),
        ("постав обігрівач на двадцять один градус", "set_temperature", &[("Обігрівач", "Ванна кімната")]),
        ("відкрий штори", "open_cover", &[("Штори", "Спальня")]),
        ("зачини штори", "close_cover", &[("Штори", "Спальня")]),
        ("постав штори на 40 відсотків", "set_position", &[("Штори", "Спальня")]),
        ("замкни вхідні двері", "lock", &[("Вхідні двері", "Коридор")]),
        ("відімкнути вхідні двері", "unlock", &[("Вхідні двері", "Коридор")]),
        ("активуй сцену вечір", "activate", &[("Вечір", "Вітальня")]),
        ("запусти вечір", "activate", &[("Вечір", "Вітальня")]),
    ] {
        let r = handle(&h, text, Context::new(), None).await.unwrap_or_else(|| panic!("not understood: {text}"));
        let want: Vec<String> = targets.iter().map(|(n, a)| name_id(&h, n, a)).collect();
        assert_eq!((r.intent.as_str(), r.entities), (intent, want), "{text}: {}", r.reply);
        assert!(lang::lang_of(&r.reply).code == "uk", "{text}: {}", r.reply);
    }
}

/// Names in one script, the sentence in the other.
#[tokio::test]
async fn mixed_scripts() {
    let (h, _d) = home().await;
    let id = h.register_entity("test", Some("sonos"), "media_player", "Sonos", None, None, None);
    h.set_state(&id, "off", json!({ "friendly_name": "Sonos" }).as_object().cloned().unwrap(), Context::new());
    for (text, name, reply) in [
        ("turn on the Люстра", "Люстра", "Turned on Люстра."),
        ("увімкни Sonos", "Sonos", "Увімкнено: Sonos."),
        ("Sonos увімкни", "Sonos", "Увімкнено: Sonos."),
        ("is the Люстра on", "Люстра", "No, Люстра is off."),
    ] {
        let r = handle(&h, text, Context::new(), None).await.unwrap_or_else(|| panic!("not understood: {text}"));
        assert_eq!(r.reply, reply);
        assert_eq!(h.states.get(&r.entities[0]).unwrap().name(), name);
    }
}

#[tokio::test]
async fn questions_answer_in_ukrainian() {
    let (h, _d) = home().await;
    for (text, reply) in [
        ("яке світло горить?", "Увімкнено: Нічник."),
        ("де горить світло", "Увімкнено: Нічник."),
        ("яка температура у вітальні", "Вітальня: 21.5 °C."),
        ("як тепло в кухні", "Не знаю температури тут: Кухня."),
        ("чи замкнено вхідні двері", "Так, Вхідні двері: замкнено."),
        ("чи відчинено вікно", "Так, Вікно: відкрито."),
        ("вікно закрите?", "Ні, Вікно: відкрито."),
        ("чи увімкнено телевізор", "Ні, Телевізор: вимкнено."),
        ("Петро вдома?", "Ні, Петро: не вдома."),
        ("Петро не вдома?", "Так, Петро: не вдома."),
        ("увімкни нічник", "Що саме: Нічник чи Нічник?"),
    ] {
        let r = handle(&h, text, Context::new(), None).await.unwrap_or_else(|| panic!("not understood: {text}"));
        assert_eq!(r.reply, reply, "{text}");
    }
    assert!(not_understood("заспівай", None).starts_with("Не вдалося"));
    assert!(not_understood("sing", None).starts_with("Sorry"));
}

#[tokio::test]
async fn negatives() {
    let (h, _d) = home().await;
    for text in [
        "не вмикай світло",
        "не вимкни люстру",
        "люстру не увімкни",
        "ні вимкни люстру",
        "заспівай пісню",
        "увімкни джакузі",
        "світло",
        "вітальня",
        "постав люстру",
        "відкрий люстру",
        "замкни штори",
        "розкажи про люстру",
        "сьогодні гарна погода",
    ] {
        let r = handle(&h, text, Context::new(), None).await;
        assert!(r.is_none(), "{text}: {r:?}");
    }
}

/// The gate sees the same calls in both languages, and a refusal is spoken in the caller's.
#[tokio::test]
async fn same_gate_as_english() {
    let (h, _d) = home().await;
    let door = name_id(&h, "Вхідні двері", "Коридор");
    let seen: Arc<parking_lot::Mutex<Vec<String>>> = Default::default();
    let log = seen.clone();
    let gate: Gate = Arc::new(move |d: &str, s: &str, ids: &[String]| {
        log.lock().push(format!("{d}.{s} {ids:?}"));
        Err(Refusal::msg(crate::i18n::Msg::new("voice.sensitive_use_app")))
    });
    let uk = GATE.scope(gate.clone(), handle(&h, "відімкни вхідні двері", Context::new(), None)).await.unwrap();
    let en = GATE.scope(gate, handle(&h, "unlock the Вхідні двері", Context::new(), None)).await.unwrap();
    assert!(uk.changed.is_empty() && uk.msg.is_some());
    assert!(uk.reply.starts_with("Цю дію не можна"), "{}", uk.reply);
    let call = format!("lock.unlock {:?}", vec![door]);
    assert_eq!(*seen.lock(), [call.clone(), call]);
    assert!(en.changed.is_empty() && en.reply.contains("sensitive"), "{}", en.reply);
    let gate: Gate = Arc::new(|_: &str, _: &str, _: &[String]| Err("assistant control is disabled".into()));
    let r = GATE.scope(gate, handle(&h, "вимкни люстру", Context::new(), None)).await.unwrap();
    assert_eq!(r.reply, "Це не дозволено.");
}

/// A voice panel says "turn off the lights" and means its room, never its own screen.
#[tokio::test]
async fn a_panel_means_its_own_room() {
    use crate::auth::{Actor, Principal};
    let (h, _d) = home().await;
    let room = h.registry.areas().into_iter().find(|a| a.name == "Дитяча").unwrap().id;
    let board = h
        .registry
        .upsert_device(crate::core::registry::Device { id: "board".into(), name: "Панель".into(), area_id: Some(room.clone()), ..Default::default() })
        .id;
    for (domain, name) in [("light", "Екран панелі"), ("assist_satellite", "Панель")] {
        let id = h.register_entity("esphome", Some(name), domain, name, Some(board.clone()), None, None);
        h.set_state(&id, "on", json!({ "friendly_name": name }).as_object().cloned().unwrap(), Context::new());
    }
    let (mine, other) = (name_id(&h, "Нічник", "Дитяча"), name_id(&h, "Нічник", "Спальня"));
    let who = Principal::satellite(&h, "assist_satellite.panel", Some(room));
    let cfg = crate::ai::AiConfig { allow_control: true, ..Default::default() };
    let caller = crate::ai::Caller::user(who.clone());
    let say = |text: &'static str| {
        scoped(crate::voice::gate_for(&h, &cfg, &caller), Some(Arc::new(Actor::new(who.clone()))), handle(&h, text, Context::new(), Some("uk")))
    };

    let r = say("вимкни світло").await.unwrap();
    assert_eq!((r.intent.as_str(), &r.entities), ("turn_off", &vec![mine.clone()]), "{}", r.reply);
    assert!(!r.reply.contains("не дозволено"), "{}", r.reply);
    // Two lamps have this name: the one here.
    assert_eq!(say("вимкни нічник").await.unwrap().entities, vec![mine]);
    // Another room is still refused.
    let r = say("вимкни світло в спальні").await.unwrap();
    assert_eq!((r.reply.as_str(), &r.entities), ("Це не дозволено.", &vec![other]));
    // For someone who may control the whole home, it is the whole home, without the panel's screen.
    let all = handle(&h, "вимкни світло", Context::new(), None).await.unwrap().entities;
    assert_eq!(all.len(), 4, "{all:?}");
    // By name the screen can still be switched off.
    assert_eq!(say("вимкни екран панелі").await.unwrap().entities.len(), 1);
}
