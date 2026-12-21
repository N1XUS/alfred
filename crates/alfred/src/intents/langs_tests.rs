//! The languages besides English and Ukrainian: one home per language with names in it, the
//! common commands and questions, which table answers, and the text folding they rely on.

use super::*;
use crate::core::storage::Storage;
use std::collections::HashMap;

/// Keys of the test entities, in the order of the names given to [`home`].
const KEYS: [&str; 10] = ["ceiling", "kitchen", "tv", "heater", "blinds", "door", "evening", "temp", "window", "person"];

/// Names of the ten entities ([`KEYS`]) and of the five rooms: living room, kitchen, bedroom,
/// bathroom, hall.
struct Home {
    code: &'static str,
    names: [&'static str; 10],
    areas: [&'static str; 5],
    /// Sentence, intent, keys of the entities it resolves to.
    commands: &'static [(&'static str, &'static str, &'static [&'static str])],
    /// Sentence, exact reply.
    replies: &'static [(&'static str, &'static str)],
}

async fn home(h: &Home) -> (Arc<Hub>, tempfile::TempDir, HashMap<&'static str, String>) {
    let (s, d) = Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    let [living, kitchen, bedroom, bathroom, hall] = h.areas;
    let rows: [(&str, &str, Option<&str>, &str, Value); 10] = [
        ("light", h.names[0], Some(living), "off", json!({})),
        ("light", h.names[1], Some(kitchen), "off", json!({})),
        ("switch", h.names[2], Some(living), "off", json!({})),
        ("climate", h.names[3], Some(bathroom), "heat", json!({ "unit_of_measurement": "°C" })),
        ("cover", h.names[4], Some(bedroom), "closed", json!({})),
        ("lock", h.names[5], Some(hall), "locked", json!({})),
        ("scene", h.names[6], Some(living), "unknown", json!({})),
        ("sensor", h.names[7], Some(living), "21.5", json!({ "device_class": "temperature", "unit_of_measurement": "°C" })),
        ("binary_sensor", h.names[8], Some(kitchen), "on", json!({ "device_class": "window" })),
        ("person", h.names[9], None, "not_home", json!({})),
    ];
    let mut ids = HashMap::new();
    for (key, (domain, name, area, state, attrs)) in KEYS.iter().zip(rows) {
        let eid = hub.register_entity("test", Some(key), domain, name, None, area, None);
        let mut a = attrs.as_object().cloned().unwrap();
        a.insert("friendly_name".into(), json!(name));
        hub.set_state(&eid, state, a, Context::new());
        ids.insert(*key, eid);
    }
    // Services that only record that they were called: states stay as set above.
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
    (hub, d, ids)
}

const HOMES: &[Home] = &[
    Home {
        code: "es",
        names: [
            "Lámpara de techo",
            "Luz de cocina",
            "Televisor",
            "Calefactor",
            "Persianas",
            "Puerta principal",
            "Noche",
            "Temperatura del aire",
            "Ventana",
            "Pedro",
        ],
        areas: ["Salón", "Cocina", "Dormitorio", "Baño", "Pasillo"],
        commands: &[
            ("Enciende la lámpara de techo", "turn_on", &["ceiling"]),
            ("Apaga las luces de la cocina", "turn_off", &["kitchen"]),
            ("enciende la luz del salon", "turn_on", &["ceiling"]),
            ("Apaga el televisor, por favor", "turn_off", &["tv"]),
            ("Pon la lámpara de techo al 40%", "set_brightness", &["ceiling"]),
            ("Pon el calefactor a 21 grados", "set_temperature", &["heater"]),
            ("Abre las persianas", "open_cover", &["blinds"]),
            ("Cierra las persianas", "close_cover", &["blinds"]),
            ("Cierra la puerta principal con llave", "lock", &["door"]),
            ("Desbloquea la puerta principal", "unlock", &["door"]),
            ("Activa la escena noche", "activate", &["evening"]),
            ("¿Qué temperatura hace en el salón?", "get_temperature", &["temp"]),
            ("¿Qué luces están encendidas?", "list_lights_on", &[]),
            ("¿La ventana está abierta?", "query_state", &["window"]),
        ],
        replies: &[
            ("Apaga el televisor", "Apagado: Televisor."),
            ("¿Qué temperatura hace en el salón?", "Salón: 21.5 °C."),
            ("¿La ventana está abierta?", "Sí, Ventana: abierto."),
            ("¿Está Pedro en casa?", "No, Pedro: fuera."),
        ],
    },
    Home {
        code: "pt",
        names: ["Candeeiro de teto", "Luz da cozinha", "Televisão", "Aquecedor", "Estores", "Porta da frente", "Noite", "Temperatura do ar", "Janela", "Pedro"],
        areas: ["Sala", "Cozinha", "Quarto", "Casa de banho", "Corredor"],
        commands: &[
            ("Liga o candeeiro de teto", "turn_on", &["ceiling"]),
            ("Acende as luzes da cozinha", "turn_on", &["kitchen"]),
            ("Desliga a televisão", "turn_off", &["tv"]),
            ("Põe o candeeiro de teto a 40%", "set_brightness", &["ceiling"]),
            ("Põe o aquecedor a 21 graus", "set_temperature", &["heater"]),
            ("Abre os estores", "open_cover", &["blinds"]),
            ("Fecha os estores", "close_cover", &["blinds"]),
            ("Tranca a porta da frente", "lock", &["door"]),
            ("Destranca a porta da frente", "unlock", &["door"]),
            ("Ativa a cena noite", "activate", &["evening"]),
            ("Qual é a temperatura na sala?", "get_temperature", &["temp"]),
            ("Que luzes estão acesas?", "list_lights_on", &[]),
            ("A janela está aberta?", "query_state", &["window"]),
        ],
        replies: &[
            ("Desliga a televisão", "Desligado: Televisão."),
            ("Qual é a temperatura na sala?", "Sala: 21.5 °C."),
            ("A janela está aberta?", "Sim, Janela: aberto."),
        ],
    },
    Home {
        code: "it",
        names: ["Plafoniera", "Luce cucina", "Televisore", "Termosifone", "Tapparelle", "Porta d'ingresso", "Sera", "Temperatura aria", "Finestra", "Pietro"],
        areas: ["Soggiorno", "Cucina", "Camera da letto", "Bagno", "Ingresso"],
        commands: &[
            ("Accendi la plafoniera", "turn_on", &["ceiling"]),
            ("Spegni le luci della cucina", "turn_off", &["kitchen"]),
            ("Spegni il televisore", "turn_off", &["tv"]),
            ("Imposta la plafoniera al 40%", "set_brightness", &["ceiling"]),
            ("Imposta il termosifone a 21 gradi", "set_temperature", &["heater"]),
            ("Apri le tapparelle", "open_cover", &["blinds"]),
            ("Chiudi le tapparelle", "close_cover", &["blinds"]),
            ("Chiudi a chiave la porta d'ingresso", "lock", &["door"]),
            ("Sblocca la porta d'ingresso", "unlock", &["door"]),
            ("Attiva la scena sera", "activate", &["evening"]),
            ("Che temperatura c'è in soggiorno?", "get_temperature", &["temp"]),
            ("Quali luci sono accese?", "list_lights_on", &[]),
            ("La finestra è aperta?", "query_state", &["window"]),
        ],
        replies: &[
            ("Spegni il televisore", "Spento: Televisore."),
            ("Che temperatura c'è in soggiorno?", "Soggiorno: 21.5 °C."),
            ("La finestra è aperta?", "Sì, Finestra: aperto."),
        ],
    },
    Home {
        code: "pl",
        names: [
            "Lampa sufitowa",
            "Światło kuchenne",
            "Telewizor",
            "Grzejnik",
            "Rolety",
            "Drzwi wejściowe",
            "Wieczór",
            "Temperatura powietrza",
            "Okno",
            "Piotr",
        ],
        areas: ["Salon", "Kuchnia", "Sypialnia", "Łazienka", "Przedpokój"],
        commands: &[
            ("Włącz lampę sufitową", "turn_on", &["ceiling"]),
            ("Wyłącz światła w kuchni", "turn_off", &["kitchen"]),
            ("Wylacz telewizor", "turn_off", &["tv"]),
            ("Ustaw lampę sufitową na 40%", "set_brightness", &["ceiling"]),
            ("Ustaw grzejnik na 21 stopni", "set_temperature", &["heater"]),
            ("Otwórz rolety", "open_cover", &["blinds"]),
            ("Zamknij rolety", "close_cover", &["blinds"]),
            ("Zamknij drzwi wejściowe na klucz", "lock", &["door"]),
            ("Odblokuj drzwi wejściowe", "unlock", &["door"]),
            ("Uruchom scenę wieczór", "activate", &["evening"]),
            ("Jaka jest temperatura w salonie?", "get_temperature", &["temp"]),
            ("Które światła są włączone?", "list_lights_on", &[]),
            ("Czy okno jest otwarte?", "query_state", &["window"]),
        ],
        replies: &[
            ("Wyłącz telewizor", "Wyłączono: Telewizor."),
            ("Jaka jest temperatura w salonie?", "Salon: 21.5 °C."),
            ("Czy okno jest otwarte?", "Tak, Okno: otwarte."),
        ],
    },
    Home {
        code: "ro",
        names: ["Lustră", "Lumina bucătăriei", "Televizor", "Calorifer", "Jaluzele", "Ușa de la intrare", "Seară", "Temperatura aerului", "Fereastră", "Petru"],
        areas: ["Sufragerie", "Bucătărie", "Dormitor", "Baie", "Hol"],
        commands: &[
            ("Aprinde lustra", "turn_on", &["ceiling"]),
            ("Stinge luminile din bucătărie", "turn_off", &["kitchen"]),
            ("Oprește televizorul", "turn_off", &["tv"]),
            ("Setează lustra la 40%", "set_brightness", &["ceiling"]),
            ("Setează caloriferul la 21 grade", "set_temperature", &["heater"]),
            ("Deschide jaluzele", "open_cover", &["blinds"]),
            ("Închide jaluzele", "close_cover", &["blinds"]),
            ("Încuie ușa de la intrare", "lock", &["door"]),
            ("Descuie ușa de la intrare", "unlock", &["door"]),
            ("Activează scena seară", "activate", &["evening"]),
            ("Ce temperatură este în sufragerie?", "get_temperature", &["temp"]),
            ("Ce lumini sunt aprinse?", "list_lights_on", &[]),
            ("Este fereastra deschisă?", "query_state", &["window"]),
        ],
        replies: &[
            ("Oprește televizorul", "Oprit: Televizor."),
            ("Ce temperatură este în sufragerie?", "Sufragerie: 21.5 °C."),
            ("Este fereastra deschisă?", "Da, Fereastră: deschis."),
        ],
    },
    Home {
        code: "ru",
        names: ["Люстра", "Подсветка", "Телевизор", "Обогреватель", "Шторы", "Входная дверь", "Вечер", "Температура воздуха", "Окно", "Пётр"],
        areas: ["Гостиная", "Кухня", "Спальня", "Ванная", "Прихожая"],
        commands: &[
            ("Включи люстру", "turn_on", &["ceiling"]),
            ("Выключи свет на кухне", "turn_off", &["kitchen"]),
            ("свет на кухне включи", "turn_on", &["kitchen"]),
            ("Выключи телевизор", "turn_off", &["tv"]),
            ("Поставь люстру на 40%", "set_brightness", &["ceiling"]),
            ("Поставь обогреватель на 21 градус", "set_temperature", &["heater"]),
            ("Открой шторы", "open_cover", &["blinds"]),
            ("Закрой шторы", "close_cover", &["blinds"]),
            ("Запри входную дверь", "lock", &["door"]),
            ("Отопри входную дверь", "unlock", &["door"]),
            ("Запусти сцену вечер", "activate", &["evening"]),
            ("Какая температура в гостиной?", "get_temperature", &["temp"]),
            ("Какой свет горит?", "list_lights_on", &[]),
            ("Окно открыто?", "query_state", &["window"]),
        ],
        replies: &[
            ("Выключи телевизор", "Выключено: Телевизор."),
            ("Какая температура в гостиной?", "Гостиная: 21.5 °C."),
            ("Окно открыто?", "Да, Окно: открыто."),
            ("Пётр дома?", "Нет, Пётр: не дома."),
        ],
    },
    Home {
        code: "zh-CN",
        names: ["吊灯", "厨房灯", "电视", "暖气", "窗帘", "前门", "晚上", "空气温度", "窗户", "小明"],
        areas: ["客厅", "厨房", "卧室", "浴室", "走廊"],
        commands: &[
            ("打开吊灯", "turn_on", &["ceiling"]),
            ("关闭厨房的灯", "turn_off", &["kitchen"]),
            ("请把电视关掉", "turn_off", &["tv"]),
            ("把吊灯亮度调到40%", "set_brightness", &["ceiling"]),
            ("把暖气调到21度", "set_temperature", &["heater"]),
            ("打开窗帘", "open_cover", &["blinds"]),
            ("关上窗帘", "close_cover", &["blinds"]),
            ("锁上前门", "lock", &["door"]),
            ("解锁前门", "unlock", &["door"]),
            ("启动场景晚上", "activate", &["evening"]),
            ("客厅的温度是多少？", "get_temperature", &["temp"]),
            ("哪些灯开着？", "list_lights_on", &[]),
            ("窗户开着吗", "query_state", &["window"]),
        ],
        replies: &[("关掉电视", "已关闭电视。"), ("客厅的温度是多少？", "客厅的温度是21.5°C。"), ("窗户开着吗", "是的，窗户：打开。")],
    },
    Home {
        code: "zh-TW",
        names: ["吊燈", "廚房燈", "電視", "暖氣", "窗簾", "前門", "晚上", "空氣溫度", "窗戶", "小明"],
        areas: ["客廳", "廚房", "臥室", "浴室", "走廊"],
        commands: &[
            ("打開吊燈", "turn_on", &["ceiling"]),
            ("關閉廚房的燈", "turn_off", &["kitchen"]),
            ("把暖氣調到21度", "set_temperature", &["heater"]),
            ("打開窗簾", "open_cover", &["blinds"]),
            ("鎖上前門", "lock", &["door"]),
            ("客廳的溫度是多少", "get_temperature", &["temp"]),
            ("哪些燈開著", "list_lights_on", &[]),
        ],
        replies: &[("打開吊燈", "已開啟吊燈。"), ("客廳的溫度是多少", "客廳的溫度是21.5°C。")],
    },
    Home {
        code: "ja",
        names: ["シーリングライト", "キッチンの照明", "テレビ", "ヒーター", "カーテン", "玄関ドア", "夜", "室温", "窓", "太郎"],
        areas: ["リビング", "キッチン", "寝室", "浴室", "玄関"],
        commands: &[
            ("シーリングライトをつけて", "turn_on", &["ceiling"]),
            ("キッチンの照明を消してください", "turn_off", &["kitchen"]),
            ("テレビを消して", "turn_off", &["tv"]),
            ("シーリングライトの明るさを40%にして", "set_brightness", &["ceiling"]),
            ("ヒーターを21度にして", "set_temperature", &["heater"]),
            ("カーテンを開けて", "open_cover", &["blinds"]),
            ("カーテンを閉めて", "close_cover", &["blinds"]),
            ("玄関ドアに鍵をかけて", "lock", &["door"]),
            ("玄関ドアの鍵を開けて", "unlock", &["door"]),
            ("夜のシーンを実行して", "activate", &["evening"]),
            ("リビングの温度は？", "get_temperature", &["temp"]),
            ("どの照明がついている？", "list_lights_on", &[]),
            ("窓は開いていますか", "query_state", &["window"]),
        ],
        replies: &[
            ("テレビを消して", "テレビを消しました。"),
            ("リビングの温度は？", "リビングの温度は21.5°Cです。"),
            ("窓は開いていますか", "はい、窓：開いています。"),
        ],
    },
    Home {
        code: "he",
        names: ["מנורת תקרה", "אור מטבח", "טלוויזיה", "מחמם", "תריסים", "דלת כניסה", "ערב", "טמפרטורת אוויר", "חלון", "דני"],
        areas: ["סלון", "מטבח", "חדר שינה", "אמבטיה", "מסדרון"],
        commands: &[
            ("הדלק את מנורת התקרה", "turn_on", &["ceiling"]),
            ("כבה את האורות במטבח", "turn_off", &["kitchen"]),
            ("כבה את הטלוויזיה", "turn_off", &["tv"]),
            ("קבע את מנורת התקרה ל-40%", "set_brightness", &["ceiling"]),
            ("כוון את המחמם ל-21 מעלות", "set_temperature", &["heater"]),
            ("פתח את התריסים", "open_cover", &["blinds"]),
            ("סגור את התריסים", "close_cover", &["blinds"]),
            ("נעל את דלת הכניסה", "lock", &["door"]),
            ("שחרר את דלת הכניסה", "unlock", &["door"]),
            ("הפעל את הסצנה ערב", "activate", &["evening"]),
            ("מה הטמפרטורה בסלון?", "get_temperature", &["temp"]),
            ("אילו אורות דולקים?", "list_lights_on", &[]),
            ("האם החלון פתוח?", "query_state", &["window"]),
        ],
        replies: &[("כבה את הטלוויזיה", "כובה: טלוויזיה."), ("מה הטמפרטורה בסלון?", "סלון: 21.5 °C."), ("האם החלון פתוח?", "כן, חלון: פתוח.")],
    },
    Home {
        code: "ar",
        names: ["ضوء السقف", "ضوء المطبخ", "التلفاز", "المدفأة", "الستائر", "الباب الأمامي", "المساء", "حرارة الهواء", "النافذة", "أحمد"],
        areas: ["غرفة المعيشة", "المطبخ", "غرفة النوم", "الحمام", "الممر"],
        commands: &[
            ("شغّل ضوء السقف", "turn_on", &["ceiling"]),
            ("أطفئ أضواء المطبخ", "turn_off", &["kitchen"]),
            ("أطفئ التلفاز من فضلك", "turn_off", &["tv"]),
            ("اضبط ضوء السقف على 40%", "set_brightness", &["ceiling"]),
            ("اضبط المدفأة على 21 درجة", "set_temperature", &["heater"]),
            ("افتح الستائر", "open_cover", &["blinds"]),
            ("أغلق الستائر", "close_cover", &["blinds"]),
            ("اقفل الباب الأمامي", "lock", &["door"]),
            ("افتح قفل الباب الأمامي", "unlock", &["door"]),
            ("شغّل مشهد المساء", "activate", &["evening"]),
            ("ما درجة الحرارة في غرفة المعيشة؟", "get_temperature", &["temp"]),
            ("ما الأضواء المضاءة؟", "list_lights_on", &[]),
            ("هل النافذة مفتوحة؟", "query_state", &["window"]),
        ],
        replies: &[
            ("أطفئ التلفاز", "تم الإطفاء: التلفاز."),
            ("ما درجة الحرارة في غرفة المعيشة؟", "غرفة المعيشة: 21.5 °C."),
            ("هل النافذة مفتوحة؟", "نعم، النافذة: مفتوح."),
        ],
    },
    Home {
        code: "hi",
        names: ["छत की लाइट", "रसोई की लाइट", "टीवी", "हीटर", "पर्दे", "मुख्य दरवाज़ा", "शाम", "हवा का तापमान", "खिड़की", "राहुल"],
        areas: ["बैठक", "रसोई", "शयनकक्ष", "बाथरूम", "गलियारा"],
        commands: &[
            ("छत की लाइट चालू करो", "turn_on", &["ceiling"]),
            ("रसोई की बत्तियाँ बुझा दो", "turn_off", &["kitchen"]),
            ("रसोई की लाइट बंद करो", "turn_off", &["kitchen"]),
            ("कृपया टीवी बंद कर दो", "turn_off", &["tv"]),
            ("छत की लाइट को 40% पर सेट करो", "set_brightness", &["ceiling"]),
            ("हीटर को २१ डिग्री पर सेट करो", "set_temperature", &["heater"]),
            ("पर्दे खोलो", "open_cover", &["blinds"]),
            ("पर्दे बंद करो", "close_cover", &["blinds"]),
            ("मुख्य दरवाज़ा लॉक करो", "lock", &["door"]),
            ("मुख्य दरवाज़े का ताला खोलो", "unlock", &["door"]),
            ("शाम का सीन चलाओ", "activate", &["evening"]),
            ("बैठक में तापमान क्या है?", "get_temperature", &["temp"]),
            ("कौन सी लाइटें जल रही हैं?", "list_lights_on", &[]),
            ("क्या खिड़की खुली है?", "query_state", &["window"]),
        ],
        replies: &[
            ("टीवी बंद कर दो", "बंद किया: टीवी।"),
            ("बैठक में तापमान क्या है?", "बैठक: 21.5 °C।"),
            ("क्या खिड़की खुली है?", "हां, खिड़की: खुला।"),
            ("क्या राहुल घर पर है?", "नहीं, राहुल: बाहर।"),
        ],
    },
];

/// Every language, with the caller's language set as the app sets it.
#[tokio::test]
async fn commands_and_questions_in_every_language() {
    for h in HOMES {
        let (hub, _d, ids) = home(h).await;
        for (text, intent, keys) in h.commands {
            let r = handle(&hub, text, Context::new(), Some(h.code)).await.unwrap_or_else(|| panic!("{}: not understood: {text}", h.code));
            let want: Vec<String> = keys.iter().map(|k| ids[k].clone()).collect();
            assert_eq!((r.intent.as_str(), &r.entities), (*intent, &want), "{}: {text}: {}", h.code, r.reply);
        }
        for (text, reply) in h.replies {
            let r = handle(&hub, text, Context::new(), Some(h.code)).await.unwrap_or_else(|| panic!("{}: not understood: {text}", h.code));
            assert_eq!(r.reply, *reply, "{}: {text}", h.code);
        }
    }
}

/// Without the caller's language the letters decide; with it, it is tried first.
#[tokio::test]
async fn which_language_answers() {
    let (hub, _d, _) = home(&HOMES[0]).await;
    // Spanish and Portuguese both say "apaga".
    let es = handle(&hub, "apaga el televisor", Context::new(), Some("es")).await.unwrap();
    let pt = handle(&hub, "apaga el televisor", Context::new(), Some("pt-BR")).await.unwrap();
    assert_eq!((es.reply.as_str(), pt.reply.as_str()), ("Apagado: Televisor.", "Desligado: Televisor."));
    // A caller language with no table changes nothing.
    assert_eq!(handle(&hub, "turn off the Televisor", Context::new(), Some("de")).await.unwrap().reply, "Turned off Televisor.");

    let ru = &HOMES[5];
    let (hub, _d, _) = home(ru).await;
    // "ы" makes it Russian; without a Russian letter Cyrillic means Ukrainian.
    assert_eq!(handle(&hub, "выключи телевизор", Context::new(), None).await.unwrap().reply, "Выключено: Телевизор.");
    assert_eq!(handle(&hub, "вимкни люстру", Context::new(), None).await.unwrap().reply, "Вимкнено: Люстра.");

    for (code, lang) in [("zh-TW", "zh-TW"), ("zh_TW", "zh-TW"), ("zh-HK", "zh-CN"), ("pt-BR", "pt"), ("uk-UA", "uk"), ("he-IL", "he")] {
        assert_eq!(lang::lang(code).map(|l| l.code), Some(lang), "{code}");
    }
    for (text, code) in [
        ("выключи свет", "ru"),
        ("вимкни світло", "uk"),
        ("включи свет", "uk"),
        ("Włącz światło", "pl"),
        ("Enciende la luz, señor", "es"),
        ("turn on the lights", "en"),
        ("キッチンの照明", "ja"),
        ("照明をつけて", "ja"),
        ("開燈", "zh-TW"),
        ("开灯", "zh-CN"),
        ("הדלק את האור", "he"),
        ("شغّل الضوء", "ar"),
        ("लाइट चालू करो", "hi"),
    ] {
        assert_eq!(lang::lang_of(text).code, code, "{text}");
    }
}

#[test]
fn not_understood_in_the_callers_language() {
    let mut seen = HashSet::new();
    for l in LANGS {
        let t = not_understood("???", Some(l.code));
        assert_eq!(t, l.replies.not_understood);
        assert!(seen.insert(t), "{}: same text as another language", l.code);
    }
    assert_eq!(not_understood("заспівай", None), lang::lang("uk").unwrap().replies.not_understood);
    assert_eq!(not_understood("sing", Some("fr")), lang::lang("en").unwrap().replies.not_understood);
}

#[test]
fn folding() {
    for (text, folded) in [
        ("¿Qué temperatura hace en el Salón?", "que temperatura hace en el salon"),
        ("Che temperatura c'è in soggiorno?", "che temperatura c e in soggiorno"),
        ("Accendi la luce dell'ingresso", "accendi la luce dell ingresso"),
        ("What's on?", "whats on"),
        ("Włącz światło w łazience", "wlacz swiatlo w lazience"),
        ("Aprinde lumina în bucătărie", "aprinde lumina in bucatarie"),
        ("Пётр дома?", "петр дома"),
        ("打开 客厅 的 灯", "打开客厅的灯"),
        ("打开 Sonos", "打开 sonos"),
        ("把暖气调到２１度", "把暖气调到21度"),
        ("הַדְלֵק אֶת הָאוֹר", "הדלק את האור"),
        ("أطفئ الضوءَ، من فضلك", "اطفئ الضوء"),
        ("ما درجة الحرارة؟", "ما درجه الحراره"),
        ("दरवाज़ा बन्द करो।", "दरवाजा बन्द करो"),
        ("बत्तियाँ ५० % पर", "बत्तियां 50 % पर"),
        ("Alfred, por favor, enciende la luz", "enciende la luz"),
    ] {
        assert_eq!(normalize(text), folded, "{text}");
    }
}

/// Small talk is no command in any language.
#[tokio::test]
async fn small_talk_is_not_a_command() {
    for h in HOMES {
        let (hub, _d, _) = home(h).await;
        for text in [
            "sing me a song",
            "сьогодні гарна погода",
            "сегодня хорошая погода",
            "hoy hace buen tiempo",
            "oggi è una bella giornata",
            "dzisiaj jest ładna pogoda",
            "今天天气很好",
            "明日は晴れです",
            "מזג האוויר יפה היום",
            "الطقس جميل اليوم",
            "आज मौसम अच्छा है",
        ] {
            let r = handle(&hub, text, Context::new(), Some(h.code)).await;
            assert!(r.is_none(), "{}: {text}: {r:?}", h.code);
        }
    }
}

/// "Don't" in front of a command that is understood on its own.
#[tokio::test]
async fn a_negated_command_does_nothing() {
    for (code, bare, negated) in [
        ("ru", "выключи телевизор", "не выключи телевизор"),
        // Without the negation check these two would switch the TV off.
        ("ru", "телевизор выключи", "телевизор не выключи"),
        ("es", "apaga el televisor", "apaga no el televisor"),
        ("es", "apaga el televisor", "no apaga el televisor"),
        ("pl", "wyłącz telewizor", "nie wyłącz telewizor"),
        ("it", "spegnere il televisore", "non spegnere il televisore"),
        ("pt", "desliga a televisão", "não desliga a televisão"),
        ("ro", "oprește televizorul", "nu oprește televizorul"),
        ("he", "תכבה את הטלוויזיה", "אל תכבה את הטלוויזיה"),
        ("zh-CN", "关掉电视", "不要关掉电视"),
        ("hi", "टीवी बंद करो", "टीवी बंद मत करो"),
    ] {
        let h = HOMES.iter().find(|h| h.code == code).unwrap();
        let (hub, _d, _) = home(h).await;
        assert!(handle(&hub, bare, Context::new(), Some(code)).await.is_some(), "{code}: {bare}");
        let r = handle(&hub, negated, Context::new(), Some(code)).await;
        assert!(r.is_none(), "{code}: {negated}: {r:?}");
    }
}

/// A command for something the hub does not have says so, in the command's language; gibberish
/// still gets "didn't understand".
#[test]
fn missing_targets_are_named_not_misunderstood() {
    assert_eq!(
        not_found("turn on the lights", Some("uk")).as_deref(),
        Some("I couldn't find “lights” on this hub. Add the device in Integrations, or check its name.")
    );
    assert_eq!(
        not_found("set temperature to 20", None).as_deref(),
        Some("I couldn't find “temperature” on this hub. Add the device in Integrations, or check its name.")
    );
    assert!(not_found("вимкни люстру", None).unwrap().contains("«люстру»"));
    assert_eq!(not_found("sing me a song", None), None);
    for l in LANGS {
        assert!(l.replies.not_found.contains("{w}"), "{}", l.code);
        assert!(!l.replies.not_understood.contains("→ AI") && !l.replies.not_understood.contains("→ IA"), "{}", l.code);
    }
}
