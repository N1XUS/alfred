//! Ukrainian tables (see [`super::lang`]). Texts are matched after [`super::normalize`], so words
//! here have no apostrophes ("пять"); spoken sentence templates keep them ("п'ять").

use super::lang::{spell_with, tpl, Case, Kind, Lang, Replies, Want};

const N: [&str; 20] = [
    "нуль",
    "один",
    "два",
    "три",
    "чотири",
    "п'ять",
    "шість",
    "сім",
    "вісім",
    "дев'ять",
    "десять",
    "одинадцять",
    "дванадцять",
    "тринадцять",
    "чотирнадцять",
    "п'ятнадцять",
    "шістнадцять",
    "сімнадцять",
    "вісімнадцять",
    "дев'ятнадцять",
];
const TENS: [&str; 8] = ["двадцять", "тридцять", "сорок", "п'ятдесят", "шістдесят", "сімдесят", "вісімдесят", "дев'яносто"];

fn spell(n: u32) -> String {
    spell_with(n, &N, &TENS, "сто")
}

fn spell_degrees(n: u32) -> String {
    let unit = match (n % 10, n % 100) {
        (_, 11..=14) => "градусів",
        (1, _) => "градус",
        (2..=4, _) => "градуси",
        _ => "градусів",
    };
    format!("{} {unit}", spell(n))
}

/// Case endings, longest first.
const ENDINGS: &[&str] = &[
    "ього", "ьому", "ями", "ами", "ими", "іми", "ого", "ому", "ові", "еві", "єві", "ій", "ий", "ої", "ою", "ею", "єю", "ах", "ях", "ам", "ям", "ів", "їв",
    "их", "іх", "їх", "ей", "ем", "єм", "ом", "им", "ім", "а", "я", "о", "е", "є", "у", "ю", "и", "і", "ї", "й", "ь",
];

/// Words whose root changes too much for the rules.
const IRREGULAR: &[(&str, &str)] = &[("дому", "дім"), ("домі", "дім"), ("двору", "двір"), ("дворі", "двір"), ("столу", "стіл"), ("столі", "стіл")];

/// Word root: case endings off (the root keeps at least three letters), the vowel that comes and
/// goes ("будинок" / "будинку") out, and the consonants that change before "і" merged
/// ("поверх" / "поверсі", "підлога" / "підлозі").
fn stem(w: &str) -> String {
    if let Some((_, s)) = IRREGULAR.iter().find(|(f, _)| *f == w) {
        return (*s).to_owned();
    }
    let mut s: Vec<char> = w.chars().map(|c| if c == 'ґ' { 'г' } else { c }).collect();
    let ends = |s: &[char], e: &str| {
        let n = e.chars().count();
        (s.len() >= n + 3 && s[s.len() - n..].iter().copied().eq(e.chars())).then_some(n)
    };
    while let Some(n) = ENDINGS.iter().find_map(|e| ends(&s, e)) {
        s.truncate(s.len() - n);
    }
    let n = s.len();
    if n >= 4 && matches!((s[n - 2], s[n - 1]), ('о', 'к') | ('е', 'ц')) {
        s.remove(n - 2);
    }
    if let Some(l) = s.last_mut() {
        *l = match *l {
            'ц' | 'ч' => 'к',
            'з' | 'ж' => 'г',
            'с' | 'ш' => 'х',
            c => c,
        };
    }
    s.into_iter().collect()
}

const VOWELS: &str = "аеєиіїоуюя";

fn is_uk(w: &str) -> bool {
    w.chars().any(is_cyrillic)
}

fn is_cyrillic(c: char) -> bool {
    ('\u{0400}'..='\u{052f}').contains(&c)
}

/// "люстра" → "люстру"; only feminine words change when a thing is the object.
fn object(w: &str) -> Vec<String> {
    let f = |cut: char, add: &str| w.strip_suffix(cut).filter(|s| is_uk(s)).map(|s| vec![format!("{s}{add}")]);
    f('а', "у").or_else(|| f('я', "ю")).unwrap_or_else(|| vec![w.to_owned()])
}

/// Place forms. Nouns and adjectives look alike ("ванна"), so several may come back; the speech
/// model's dictionary drops the ones that are not words.
fn place(w: &str) -> Vec<String> {
    match w {
        "дім" => return vec!["домі".into()],
        "двір" => return vec!["дворі".into()],
        "двері" => return vec!["дверях".into()],
        _ => {}
    }
    if !is_uk(w) {
        return vec![w.to_owned()];
    }
    let chars: Vec<char> = w.chars().collect();
    let Some(&last) = chars.last() else { return vec![] };
    let root: String = chars[..chars.len() - 1].iter().collect();
    let prev = chars.len().checked_sub(2).map(|i| chars[i]).unwrap_or(' ');
    // к / г / х soften before "і".
    let soft = |s: &str| match s.chars().last() {
        Some('к') => format!("{}ці", &s[..s.len() - 'к'.len_utf8()]),
        Some('г' | 'ґ') => format!("{}зі", &s[..s.len() - 'г'.len_utf8()]),
        Some('х') => format!("{}сі", &s[..s.len() - 'х'.len_utf8()]),
        _ => format!("{s}і"),
    };
    let add = |e: &[&str]| e.iter().map(|e| format!("{root}{e}")).collect::<Vec<_>>();
    match last {
        'а' if root.ends_with("ськ") || root.ends_with("цьк") => add(&["ій"]),
        'а' if matches!(prev, 'н' | 'в' | 'ч' | 'ш' | 'щ' | 'л') => vec![soft(&root), format!("{root}ій")],
        'а' => vec![soft(&root)],
        'я' if VOWELS.contains(prev) || prev == '\'' => add(&["ї"]),
        'я' => add(&["і", "ій"]),
        'о' => vec![soft(&root), format!("{root}у")],
        'е' => add(&["ому", "і"]),
        'є' => add(&["ьому"]),
        'й' => {
            let base: String = chars[..chars.len() - 2].iter().collect();
            match prev {
                'и' => vec![format!("{base}ому")],
                'і' => vec![format!("{base}ьому"), format!("{base}ої")],
                _ => add(&["ї", "ю"]),
            }
        }
        'и' => add(&["ах"]),
        'і' => add(&["ях", "ах", "іх", "их"]),
        'ь' => add(&["і", "ю"]),
        // "будинок" → "будинку"
        'к' if prev == 'о' && chars.len() > 4 => vec![format!("{}ку", chars[..chars.len() - 2].iter().collect::<String>()), format!("{w}у")],
        'к' => vec![format!("{w}у")],
        c if VOWELS.contains(c) => vec![w.to_owned()],
        _ => vec![soft(w), format!("{w}у")],
    }
}

/// Most forms kept per name.
const MAX_FORMS: usize = 6;

/// Forms of a whole name. In "настільна лампа" every word changes, in "лампа кухні" only the
/// first, so both readings are produced.
fn forms(name: &str, case: Case) -> Vec<String> {
    let one = |w: &str| match case {
        Case::Plain => vec![w.to_owned()],
        Case::Object => object(w),
        Case::Place => place(w),
    };
    let words: Vec<&str> = name.split(' ').collect();
    let mut all = vec![String::new()];
    for w in &words {
        let f = one(w);
        all = all.iter().flat_map(|a| f.iter().map(move |f| if a.is_empty() { f.clone() } else { format!("{a} {f}") })).take(MAX_FORMS).collect();
    }
    if words.len() > 1 {
        let rest = words[1..].join(" ");
        all.extend(one(words[0]).into_iter().map(|f| format!("{f} {rest}")));
    }
    let mut seen = std::collections::HashSet::new();
    all.retain(|f| seen.insert(f.clone()));
    all.truncate(MAX_FORMS);
    all
}

fn in_area(name: &str, area: &str) -> Vec<String> {
    let places = forms(area, Case::Place);
    forms(name, Case::Object).iter().take(2).flat_map(|n| places.iter().take(3).flat_map(move |a| ["у", "на"].map(|p| format!("{n} {p} {a}")))).collect()
}

pub static LANG: Lang = Lang {
    code: "uk",
    is_script: is_cyrillic,
    marks: |c| matches!(c, 'і' | 'ї' | 'є' | 'ґ'),
    prefixes: &["гей ", "окей ", "слухай ", "альфреде ", "альфред ", "будь ласка ", "прошу ", "чи можеш ти ", "чи можеш ", "можеш ", "будь ласка "],
    suffixes: &[" альфреде", " альфред", " будь ласка", " прошу"],
    stopwords: &["у", "в", "на", "мій", "моя", "моє", "мою", "мої", "моїй"],
    negations: &["не", "ні"],
    numbers: &[
        ("нуль", 0),
        ("нуля", 0),
        ("один", 1),
        ("одна", 1),
        ("одне", 1),
        ("одного", 1),
        ("два", 2),
        ("дві", 2),
        ("двох", 2),
        ("три", 3),
        ("трьох", 3),
        ("чотири", 4),
        ("чотирьох", 4),
        ("пять", 5),
        ("пяти", 5),
        ("шість", 6),
        ("шести", 6),
        ("сім", 7),
        ("семи", 7),
        ("вісім", 8),
        ("восьми", 8),
        ("девять", 9),
        ("девяти", 9),
        ("десять", 10),
        ("десяти", 10),
        ("одинадцять", 11),
        ("одинадцяти", 11),
        ("дванадцять", 12),
        ("дванадцяти", 12),
        ("тринадцять", 13),
        ("тринадцяти", 13),
        ("чотирнадцять", 14),
        ("чотирнадцяти", 14),
        ("пятнадцять", 15),
        ("пятнадцяти", 15),
        ("шістнадцять", 16),
        ("шістнадцяти", 16),
        ("сімнадцять", 17),
        ("сімнадцяти", 17),
        ("вісімнадцять", 18),
        ("вісімнадцяти", 18),
        ("девятнадцять", 19),
        ("девятнадцяти", 19),
        ("двадцять", 20),
        ("двадцяти", 20),
        ("тридцять", 30),
        ("тридцяти", 30),
        ("сорок", 40),
        ("сорока", 40),
        ("пятдесят", 50),
        ("пятдесяти", 50),
        ("шістдесят", 60),
        ("шістдесяти", 60),
        ("сімдесят", 70),
        ("сімдесяти", 70),
        ("вісімдесят", 80),
        ("вісімдесяти", 80),
        ("девяносто", 90),
        ("девяноста", 90),
        ("сто", 100),
        ("ста", 100),
    ],
    half: &[" з половиною"],
    words: &[
        (
            "on",
            &[
                "увімкни",
                "ввімкни",
                "увімкніть",
                "ввімкніть",
                "увімкнути",
                "ввімкнути",
                "вмикай",
                "умикай",
                "включи",
                "включіть",
                "включити",
                "включить",
                "засвіти",
                "засвітіть",
                "запали",
                "запаліть",
            ],
        ),
        (
            "off",
            &["вимкни", "вимкніть", "вимкнути", "вимикай", "виключи", "виключіть", "виключити", "виключить", "погаси", "погасіть", "погасити", "загаси", "загасіть"],
        ),
        ("toggle", &["перемкни", "перемкніть", "перемкнути", "переключи", "переключіть"]),
        ("open", &["відкрий", "відкрийте", "відкрити", "відчини", "відчиніть", "відчинити", "підніми", "підніміть", "підняти"]),
        ("close", &["закрий", "закрийте", "закрити", "зачини", "зачиніть", "зачинити", "опусти", "опустіть", "опустити"]),
        ("lock", &["замкни", "замкніть", "замкнути", "заблокуй", "заблокуйте", "заблокувати"]),
        ("unlock", &["відімкни", "відімкніть", "відімкнути", "розблокуй", "розблокуйте", "розблокувати"]),
        ("activate", &["активуй", "активуйте", "активувати", "запусти", "запустіть", "запустити", "виконай", "виконайте", "виконати"]),
        (
            "set",
            &[
                "встанови",
                "установи",
                "встановіть",
                "установіть",
                "встановити",
                "постав",
                "поставте",
                "поставити",
                "зроби",
                "зробіть",
                "зміни",
                "змініть",
                "збільш",
                "збільште",
                "зменш",
                "зменште",
                "підніми",
                "опусти",
                "вистав",
                "виставте",
            ],
        ),
        ("in", &["у", "в", "на"]),
        ("lamps", &["світло", "лампи", "лампочки", "світильники", "вогні"]),
        ("is_on", &["увімкнен[а-яіїє]*", "ввімкнен[а-яіїє]*", "включен[а-яіїє]*", "горить", "горять", "світиться", "світяться", "працює", "працюють"]),
        ("is_off", &["вимкнен[а-яіїє]*", "виключен[а-яіїє]*"]),
        ("is_open", &["відкрит[а-яіїє]*", "відчинен[а-яіїє]*"]),
        ("is_closed", &["закрит[а-яіїє]*", "зачинен[а-яіїє]*"]),
        ("is_locked", &["замкнен[а-яіїє]*", "замкнут[а-яіїє]*", "заблокован[а-яіїє]*"]),
        ("is_unlocked", &["відімкнен[а-яіїє]*", "відімкнут[а-яіїє]*", "незамкнен[а-яіїє]*", "розблокован[а-яіїє]*"]),
        ("percent", &["%", "відсот[а-яіїє]*", "процент[а-яіїє]*"]),
        ("degree", &["градус[а-яіїє]*", "degrees"]),
    ],
    patterns: &[
        (Kind::LightsOn, r"^(?:які|котрі|яке|котре) <lamps> (?:зараз )?<is_on>(?: зараз)?$"),
        (Kind::LightsOn, r"^де (?:зараз )?(?:<is_on> світло|світло <is_on>)$"),
        (Kind::LightsOn, r"^чи (?:десь )?<is_on> (?:десь )?світло$"),
        (Kind::TempIn, r"^(?:яка|скільки) (?:зараз )?(?:температура|градусів)(?: зараз)? <in> (?P<t>.+)$"),
        (Kind::TempIn, r"^(?:як|наскільки|чи) (?:зараз )?(?:тепло|холодно|жарко|прохолодно)(?: зараз)? <in> (?P<t>.+)$"),
        (Kind::ActivateScene, r"^(?:<on>|<activate>) сцену (?P<t>.+)$"),
        (Kind::ActivateScript, r"^(?:<on>|<activate>) скрипт (?P<t>.+)$"),
        (Kind::Activate, r"^(?:<on>|<activate>) сценарій (?P<t>.+)$"),
        (Kind::On, r"^<on> (?P<t>.+)$"),
        (Kind::Off, r"^<off> (?P<t>.+)$"),
        (Kind::Toggle, r"^<toggle> (?P<t>.+)$"),
        (Kind::Brightness, r"^<set> яскравість (?P<t>.+?) (?:на|до) (?P<n>\d+(?:\.\d+)?)(?: ?<percent>)?$"),
        (Kind::Brightness, r"^<set> (?P<t>.+?) (?:на|до) (?P<n>\d+(?:\.\d+)?) ?<percent>$"),
        (Kind::Degrees, r"^<set> (?:температуру )?(?P<t>.+?) (?:на|до) (?P<n>\d+(?:\.\d+)?) ?<degree>(?: (?:c|с|цельсія))?$"),
        (Kind::Degrees, r"^<set> температуру (?P<t>.+?) (?:на|до) (?P<n>\d+(?:\.\d+)?)$"),
        (Kind::SetPlain, r"^<set> (?P<t>.+?) (?:на|до) (?P<n>\d+(?:\.\d+)?)$"),
        (Kind::Open, r"^<open> (?P<t>.+)$"),
        (Kind::Close, r"^<close> (?P<t>.+)$"),
        (Kind::Lock, r"^<lock> (?P<t>.+)$"),
        (Kind::Unlock, r"^<unlock> (?P<t>.+)$"),
        (Kind::Activate, r"^<activate> (?P<t>.+)$"),
        // "світло на кухні увімкни"
        (Kind::On, r"^(?P<t>.+) <on>$"),
        (Kind::Off, r"^(?P<t>.+) <off>$"),
        (Kind::Is(Want::Away), r"^(?:чи )?(?P<t>.+) не (?:вдома|дома)$"),
        (Kind::Is(Want::Home), r"^(?:чи )?(?P<t>.+) (?:вдома|дома)$"),
        (Kind::Is(Want::Home), r"^чи (?:вдома|дома) (?P<t>.+)$"),
        (Kind::Is(Want::On), r"^(?:чи )?<is_on> (?P<t>.+)$"),
        (Kind::Is(Want::Off), r"^(?:чи )?<is_off> (?P<t>.+)$"),
        (Kind::Is(Want::Open), r"^(?:чи )?<is_open> (?P<t>.+)$"),
        (Kind::Is(Want::Closed), r"^(?:чи )?<is_closed> (?P<t>.+)$"),
        (Kind::Is(Want::Locked), r"^(?:чи )?<is_locked> (?P<t>.+)$"),
        (Kind::Is(Want::Unlocked), r"^(?:чи )?<is_unlocked> (?P<t>.+)$"),
        (Kind::Is(Want::On), r"^(?:чи )?(?P<t>.+) <is_on>$"),
        (Kind::Is(Want::Off), r"^(?:чи )?(?P<t>.+) <is_off>$"),
        (Kind::Is(Want::Open), r"^(?:чи )?(?P<t>.+) <is_open>$"),
        (Kind::Is(Want::Closed), r"^(?:чи )?(?P<t>.+) <is_closed>$"),
        (Kind::Is(Want::Locked), r"^(?:чи )?(?P<t>.+) <is_locked>$"),
        (Kind::Is(Want::Unlocked), r"^(?:чи )?(?P<t>.+) <is_unlocked>$"),
        (
            Kind::What,
            r"^(?:який|яка|яке|які|скільки|що|покажи|скажи)(?: зараз)?(?: (?:стан|статус|значення|показує|показують))?(?: <in>)? (?P<t>.+)$",
        ),
    ],
    all_lights: r"^(?:все |усе |всі |усі |всю )?(?:<lamps>|освітлення)(?: (?:скрізь|всюди|усюди))?(?: <in> (?P<a>.+))?$",
    area_lights: r"^(?:все |усе |всі |усі )?(?:<lamps>|освітлення) (?P<a>.+)$",
    all_prefix: &["все ", "усе ", "всі ", "усі "],
    stem,
    forms,
    in_area,
    spell,
    spell_degrees,
    // Only words the Vosk model knows (`voice/engine/uk-words.txt`): "ввімкни", "включи",
    // "зачини", "опусти", "замкни" and "активуй" are missing, so the closest known forms
    // stand in ("включить" is what the recogniser hears for "включи").
    templates: &[
        tpl("(увімкни|увімкнути|ввімкніть|включить|вимкни|вимкнути|вимкніть|виключить) {onoff@object}"),
        tpl("(увімкни|включить|вимкни|виключить) {onoff_in_area}"),
        tpl("(увімкни|увімкнути|ввімкніть|включить|вимкни|вимкнути|вимкніть|виключить) [все] світло (у|в|на) {area@place}"),
        tpl("(увімкни|увімкнути|ввімкніть|включить|вимкни|вимкнути|вимкніть|виключить) [все] світло"),
        tpl("(постав|зроби) {light@object} на {percent} відсотків"),
        tpl("(постав|зроби) {climate@object} на {degrees}"),
        tpl("(відкрий|відкрити|відчини|підніми|закрий|закрити|зачинити|опустити) {cover@object}"),
        tpl("(замкнути|відімкнути) {lock@object}"),
        tpl("(запусти|увімкни) сцену {scene}"),
        tpl("запусти {scene@object}"),
        tpl("яка температура (у|в|на) {area@place}"),
        tpl("яке світло горить"),
        tpl("де горить світло"),
        tpl("чи (увімкнено|вимкнено) {onoff@object}"),
        tpl("чи (відчинено|зачинено|відкрито|закрито) {cover@object}"),
        tpl("чи замкнено {lock@object}"),
        tpl("чи (відчинено|зачинено) {opening@object}"),
        tpl("(яка|який|яке) {sensor}"),
    ],
    decoys: &[
        "я",
        "ти",
        "він",
        "вона",
        "ми",
        "ви",
        "вони",
        "це",
        "той",
        "цей",
        "так",
        "ні",
        "але",
        "або",
        "бо",
        "що",
        "як",
        "коли",
        "чому",
        "тому",
        "дуже",
        "вже",
        "ще",
        "тут",
        "там",
        "зараз",
        "сьогодні",
        "завтра",
        "вчора",
        "добре",
        "погано",
        "треба",
        "можна",
        "хочу",
        "буде",
        "був",
        "була",
        "було",
        "є",
        "нема",
        "мені",
        "тобі",
        "нам",
        "вам",
        "його",
        "її",
        "їх",
        "про",
        "для",
        "від",
        "до",
        "після",
        "через",
        "без",
        "під",
        "над",
        "між",
        "з",
        "із",
        "за",
        "по",
        "один",
        "раз",
        "день",
        "час",
        "рік",
        "людина",
        "люди",
        "дитина",
        "мама",
        "тато",
        "друг",
        "робота",
        "дім",
        "школа",
        "місто",
        "вулиця",
        "машина",
        "вода",
        "їжа",
        "кава",
        "чай",
        "хліб",
        "купити",
        "зробити",
        "сказати",
        "говорити",
        "думати",
        "знати",
        "бачити",
        "піти",
        "прийти",
        "їхати",
        "дивитися",
        "слухати",
        "читати",
        "грати",
        "спати",
        "розкажи",
        "скажи",
        "покажи",
        "дай",
        "подивись",
        "почекай",
        "дякую",
        "привіт",
        "вибач",
        "звичайно",
        "може",
        "напевно",
        "просто",
        "нічого",
        "щось",
        "хтось",
        "всі",
        "кожен",
        "інший",
        "новий",
        "старий",
        "великий",
        "малий",
        "гарний",
        "погода",
        "музика",
        "фільм",
        "новини",
        "гроші",
        "телефон",
        "питання",
        "історія",
        "анекдот",
        "гуляти",
        "разом",
        "вдома",
        "потім",
        "спочатку",
        "знову",
    ],
    examples: &[
        ("onoff", Case::Object, &["увімкни {n}", "вимкни {n}"]),
        ("light", Case::Object, &["постав {n} на 50 відсотків"]),
        ("climate", Case::Object, &["постав {n} на 21 градус"]),
        ("cover", Case::Object, &["відкрий {n}", "закрий {n}"]),
        ("scene", Case::Plain, &["запусти сцену {n}"]),
        ("area", Case::Place, &["яка температура у {n}", "вимкни світло у {n}"]),
    ],
    example_lights_on: "яке світло горить",
    // Names stay as written (no declension), so the sentences are built around a colon.
    replies: Replies {
        turned_on: "Увімкнено: {w}.",
        turned_off: "Вимкнено: {w}.",
        toggled: "Перемкнуто: {w}.",
        set_percent: "{w}: {n}%.",
        set_unit: "{w}: {n} {u}.",
        set_value: "{w}: {n}.",
        degrees: "°",
        opened: "Відкрито: {w}.",
        closed: "Закрито: {w}.",
        locked: "Замкнено: {w}.",
        unlocked: "Відімкнено: {w}.",
        activated: "Запущено: {w}.",
        failed: "Не вдалося це зробити: {e}",
        denied: "Це не дозволено.",
        which: "Що саме: {w}?",
        or: " чи ",
        and: " та ",
        no_lights_on: "Світло ніде не горить.",
        one_light_on: "Увімкнено: {w}.",
        lights_on: "Увімкнено: {w}.",
        no_temperature: "Не знаю температури тут: {w}.",
        temperature: "{w}: {n} {u}.",
        yes: "Так, {w}: {s}.",
        no: "Ні, {w}: {s}.",
        state: "{w}: {s}.",
        all_lights: "усе світло",
        lights_in: "світло ({w})",
        not_found: "Не знайшов «{w}» на цьому хабі. Додайте пристрій в «Інтеграціях» або перевірте назву.",
        not_understood: "Не вдалося зрозуміти. Без інтернету я можу вмикати й вимикати пристрої, змінювати яскравість і температуру, відкривати й закривати штори, запускати сцени та казати стан. Для решти налаштуйте ШІ: Налаштування → Асистент.",
        states: &[
            ("on", "увімкнено"),
            ("off", "вимкнено"),
            ("open", "відкрито"),
            ("opening", "відкривається"),
            ("closed", "закрито"),
            ("closing", "закривається"),
            ("locked", "замкнено"),
            ("unlocked", "відімкнено"),
            ("locking", "замикається"),
            ("unlocking", "відмикається"),
            ("jammed", "заклинило"),
            ("motion", "є рух"),
            ("clear", "руху немає"),
            ("home", "вдома"),
            ("not_home", "не вдома"),
            ("unavailable", "недоступно"),
            ("unknown", "невідомо"),
            ("playing", "відтворюється"),
            ("paused", "на паузі"),
            ("idle", "очікує"),
            ("standby", "очікує"),
            ("heat", "обігрів"),
            ("cool", "охолодження"),
            ("heat_cool", "авто"),
            ("auto", "авто"),
            ("dry", "осушення"),
            ("fan_only", "вентиляція"),
            ("above_horizon", "над горизонтом"),
            ("below_horizon", "за горизонтом"),
        ],
        hub: &[("voice.sensitive_use_app", "Цю дію не можна виконати голосом чи в чаті. Зробіть це в застосунку.")],
    },
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoken_forms_share_the_root() {
        for (name, object, place) in [
            ("кухня", "кухню", "кухні"),
            ("вітальня", "вітальню", "вітальні"),
            ("спальня", "спальню", "спальні"),
            ("ванна", "ванну", "ванній"),
            ("дитяча", "дитячу", "дитячій"),
            ("кабінет", "кабінет", "кабінеті"),
            ("коридор", "коридор", "коридорі"),
            ("балкон", "балкон", "балконі"),
            ("передпокій", "передпокій", "передпокої"),
            ("поверх", "поверх", "поверсі"),
            ("будинок", "будинок", "будинку"),
            ("підлога", "підлогу", "підлозі"),
            ("подвір'я", "подвір'ю", "подвір'ї"),
            ("сходи", "сходи", "сходах"),
            ("дім", "дім", "домі"),
            ("двері", "двері", "дверях"),
            ("ванна кімната", "ванну кімнату", "ванній кімнаті"),
            ("настільна лампа", "настільну лампу", "настільній лампі"),
            ("лампа кухні", "лампу кухні", "лампі кухні"),
        ] {
            let (o, p) = (forms(name, Case::Object), forms(name, Case::Place));
            assert!(o.iter().any(|x| x == object), "{name}: {o:?}");
            assert!(p.iter().any(|x| x == place), "{name}: {p:?}");
            for f in o.iter().chain(&p).filter(|f| [object, place].contains(&f.as_str())) {
                assert_eq!(crate::intents::name_score(f, name), 1.0, "{f} / {name}");
            }
        }
        assert_eq!(forms("sonos", Case::Place), vec!["sonos"]);
        // Different things stay different.
        for (a, b) in [("лампа", "лампочка"), ("люстра", "торшер"), ("кухня", "кухонна"), ("вхід", "вихід")] {
            assert_ne!(stem(a), stem(b), "{a} / {b}");
        }
    }

    #[test]
    fn numbers_agree() {
        assert_eq!(spell_degrees(21), "двадцять один градус");
        assert_eq!(spell_degrees(23), "двадцять три градуси");
        assert_eq!(spell_degrees(12), "дванадцять градусів");
        assert_eq!(spell(100), "сто");
    }
}
