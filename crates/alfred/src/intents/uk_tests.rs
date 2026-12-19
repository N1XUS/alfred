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
        hub.register_service(d, s, s, s, json!({}), Arc::new(|_, _| Box::pin(async { Ok(Value::Null) })));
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
        let r = handle(&h, text, Context::new()).await.unwrap_or_else(|| panic!("not understood: {text}"));
        let want: Vec<String> = targets.iter().map(|(n, a)| name_id(&h, n, a)).collect();
        assert_eq!((r.intent.as_str(), r.entities), (intent, want), "{text}: {}", r.reply);
        assert!(lang::lang_of(&r.reply).code == "uk", "{text}: {}", r.reply);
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
        let r = handle(&h, text, Context::new()).await.unwrap_or_else(|| panic!("not understood: {text}"));
        assert_eq!(r.reply, reply, "{text}");
    }
    assert!(not_understood("заспівай").starts_with("Не вдалося"));
    assert!(not_understood("sing").starts_with("Sorry"));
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
        let r = handle(&h, text, Context::new()).await;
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
    let uk = GATE.scope(gate.clone(), handle(&h, "відімкни вхідні двері", Context::new())).await.unwrap();
    let en = GATE.scope(gate, handle(&h, "unlock the Вхідні двері", Context::new())).await;
    assert!(uk.changed.is_empty() && uk.msg.is_some());
    assert!(uk.reply.starts_with("Цю дію не можна"), "{}", uk.reply);
    assert_eq!(seen.lock()[0], format!("lock.unlock {:?}", vec![door]));
    // A sentence in two scripts is read as Ukrainian: it must not slip past the gate either.
    assert!(en.is_none() || seen.lock().len() == 2);
    let gate: Gate = Arc::new(|_: &str, _: &str, _: &[String]| Err("assistant control is disabled".into()));
    let r = GATE.scope(gate, handle(&h, "вимкни люстру", Context::new())).await.unwrap();
    assert_eq!(r.reply, "Це не дозволено.");
}
