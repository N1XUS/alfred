//! Hebrew tables (see [`super::lang`]): typed commands, numbers as digits. Texts are matched after
//! [`super::normalize`] (no vowel points). Prepositions and "the" are written onto the word
//! ("במטבח", "האור"), so word roots drop them.

use super::lang::{is_hebrew, Kind, Lang, Replies, Want, TEXT_ONLY};

/// Word root: up to three prefix letters off (ו ש ב ל כ מ ה), the plural ending off, and final
/// letters written as ordinary ones ("במטבח" = "מטבח", "חלונות" = "חלון").
fn stem(w: &str) -> String {
    let mut s: Vec<char> = w
        .chars()
        .map(|c| match c {
            'ם' => 'מ',
            'ן' => 'נ',
            'ץ' => 'צ',
            'ף' => 'פ',
            'ך' => 'כ',
            c => c,
        })
        .collect();
    for _ in 0..3 {
        if s.len() > 3 && matches!(s[0], 'ו' | 'ש' | 'ב' | 'ל' | 'כ' | 'מ' | 'ה') {
            s.remove(0);
        }
    }
    let n = s.len();
    if n > 4 && matches!((s[n - 2], s[n - 1]), ('ו', 'ת') | ('י', 'מ')) {
        s.truncate(n - 2);
    } else if n > 3 && s[n - 1] == 'ה' {
        s.truncate(n - 1);
    }
    s.into_iter().collect()
}

pub static LANG: Lang = Lang {
    code: "he",
    is_script: is_hebrew,
    marks: |_| false,
    prefixes: &["היי אלפרד ", "אלפרד ", "בבקשה ", "תוכל ", "תוכלי ", "אפשר "],
    suffixes: &[" בבקשה", " אלפרד"],
    stopwords: &["את", "של", "בבקשה", "שלי", "לי", "עם"],
    negations: &["אל", "לא"],
    words: &[
        ("on", &["הדלק", "תדליק", "הדליקי", "תדליקי", "הדליקו", "הפעל", "תפעיל", "הפעילי", "תפעילי", "הפעילו"]),
        ("off", &["כבה", "תכבה", "כבי", "תכבי", "כבו", "הפסק", "תפסיק", "הפסיקי", "תפסיקי", "השבת", "תשבית"]),
        ("toggle", &["החלף", "תחליף", "החליפי", "תחליפי"]),
        ("open", &["פתח", "תפתח", "פתחי", "תפתחי", "פתחו", "הרם", "תרים", "הרימי"]),
        ("close", &["סגור", "תסגור", "סגרי", "תסגרי", "סגרו", "הורד", "תוריד", "הורידי"]),
        ("lock", &["נעל", "תנעל", "נעלי", "תנעלי", "נעלו"]),
        ("unlock", &["שחרר", "תשחרר", "שחררי", "תשחררי"]),
        ("exec", &["הרץ", "תריץ", "הריצי", "תריצי", "בצע", "תבצע", "בצעי", "תבצעי"]),
        ("set", &["קבע", "תקבע", "קבעי", "תקבעי", "כוון", "תכוון", "כווני", "תכווני", "שנה", "תשנה", "שני", "תשני", "הגדר", "תגדיר", "הגדירי", "תגדירי"]),
        ("to", &["ל ?", "על ", "עד "]),
        ("lamps", &["האורות", "האור", "אורות", "אור", "התאורה", "תאורה", "תאורת", "המנורות", "מנורות"]),
        ("is_on", &["דולק", "דולקת", "דולקים", "דולקות", "פועל", "פועלת", "פועלים", "פועלות", "מופעל", "מופעלת", "מופעלים"]),
        ("is_off", &["כבוי", "כבויה", "כבויים", "כבויות", "מכובה"]),
        ("is_open", &["פתוח", "פתוחה", "פתוחים", "פתוחות"]),
        ("is_closed", &["סגור", "סגורה", "סגורים", "סגורות"]),
        ("is_locked", &["נעול", "נעולה", "נעולים", "נעולות"]),
        ("pct", &["%", "אחוז", "אחוזים"]),
        ("deg", &["מעלות", "מעלה", "degrees"]),
    ],
    patterns: &[
        (Kind::LightsOn, r"^(?:אילו|איזה|אלו) (?:אורות|מנורות|אור) (?:דולקים|דולקות|דולק)(?: עכשיו)?$"),
        (Kind::LightsOn, r"^(?:איפה|היכן) (?:האור |האורות )?(?:דולק|דולקים)(?: האור| אור)?$"),
        (Kind::TempIn, r"^(?:מה|כמה) (?:ה)?(?:טמפרטורה|מעלות)(?: יש)? (?P<t>.+)$"),
        (Kind::TempIn, r"^כמה (?:חם|קר) (?:יש )?(?P<t>.+)$"),
        (Kind::ActivateScene, r"^(?:<on>|<exec>)(?: את)? (?:הסצנה|סצנה|סצנת|התרחיש|תרחיש) (?P<t>.+)$"),
        (Kind::ActivateScript, r"^(?:<on>|<exec>)(?: את)? (?:הסקריפט|סקריפט) (?P<t>.+)$"),
        (Kind::Unlock, r"^<unlock>(?: את)? (?:הנעילה של |נעילת )?(?P<t>.+)$"),
        (Kind::Unlock, r"^<open>(?: את)? (?:הנעילה של|נעילת|המנעול של) (?P<t>.+)$"),
        (Kind::Lock, r"^<lock>(?: את)? (?P<t>.+)$"),
        (Kind::On, r"^<on>(?: את)? (?P<t>.+)$"),
        (Kind::Off, r"^<off>(?: את)? (?P<t>.+)$"),
        (Kind::Toggle, r"^<toggle>(?: את)? (?:המצב של |מצב )?(?P<t>.+)$"),
        (Kind::Brightness, r"^<set>(?: את)? (?:ה)?בהירות (?:של )?(?P<t>.+?) (?:<to>)?(?P<n>\d+(?:\.\d+)?)(?: ?<pct>)?$"),
        (Kind::Brightness, r"^<set>(?: את)? (?P<t>.+?) (?:<to>)?(?P<n>\d+(?:\.\d+)?) ?<pct>$"),
        (Kind::Degrees, r"^<set>(?: את)? (?:ה?טמפרטורה (?:של |ב)?)?(?P<t>.+?) (?:<to>)?(?P<n>\d+(?:\.\d+)?) ?<deg>(?: צלזיוס| c)?$"),
        (Kind::SetPlain, r"^<set>(?: את)? (?P<t>.+?) (?:<to>)?(?P<n>\d+(?:\.\d+)?)$"),
        (Kind::Open, r"^<open>(?: את)? (?P<t>.+)$"),
        (Kind::Close, r"^<close>(?: את)? (?P<t>.+)$"),
        (Kind::Activate, r"^<exec>(?: את)? (?P<t>.+)$"),
        (Kind::Is(Want::Away), r"^(?:האם )?(?P<t>.+?) (?:לא בבית|מחוץ לבית|לא נמצא בבית|לא נמצאת בבית)$"),
        (Kind::Is(Want::Home), r"^(?:האם )?(?P<t>.+?) (?:בבית|נמצא בבית|נמצאת בבית)$"),
        (Kind::Is(Want::Unlocked), r"^(?:האם )?(?P<t>.+?) לא <is_locked>$"),
        (Kind::Is(Want::Locked), r"^(?:האם )?(?P<t>.+?) <is_locked>$"),
        (Kind::Is(Want::On), r"^(?:האם )?(?P<t>.+?) <is_on>$"),
        (Kind::Is(Want::Off), r"^(?:האם )?(?P<t>.+?) <is_off>$"),
        (Kind::Is(Want::Open), r"^(?:האם )?(?P<t>.+?) <is_open>$"),
        (Kind::Is(Want::Closed), r"^(?:האם )?(?P<t>.+?) <is_closed>$"),
        (Kind::What, r"^(?:מה|כמה)(?: (?:המצב|הסטטוס|הערך|מצב|ערך)(?: של)?)? (?P<t>.+)$"),
    ],
    all_lights: r"^(?:כל )?<lamps>(?: (?:בתוך )?(?P<a>.+))?$",
    area_lights: r"^(?:כל )?<lamps> (?P<a>.+)$",
    all_prefix: &["את כל ", "כל "],
    stem,
    // Past forms differ by gender, so the sentences are built around a colon.
    replies: Replies {
        turned_on: "הודלק: {w}.",
        turned_off: "כובה: {w}.",
        toggled: "הוחלף מצב: {w}.",
        set_percent: "{w}: {n}%.",
        set_unit: "{w}: {n} {u}.",
        set_value: "{w}: {n}.",
        degrees: "°",
        opened: "נפתח: {w}.",
        closed: "נסגר: {w}.",
        locked: "ננעל: {w}.",
        unlocked: "שוחרר: {w}.",
        activated: "הופעל: {w}.",
        failed: "לא הצלחתי לבצע: {e}",
        denied: "הפעולה אינה מותרת.",
        which: "למה הכוונה: {w}?",
        or: " או ",
        and: " ו",
        no_lights_on: "אין אורות דולקים.",
        one_light_on: "דולק: {w}.",
        lights_on: "דולקים: {w}.",
        no_temperature: "הטמפרטורה לא ידועה כאן: {w}.",
        temperature: "{w}: {n} {u}.",
        yes: "כן, {w}: {s}.",
        no: "לא, {w}: {s}.",
        state: "{w}: {s}.",
        all_lights: "כל האורות",
        lights_in: "האורות ({w})",
        not_found: "לא מצאתי את „{w}” ברכזת הזו. הוסיפו את המכשיר באינטגרציות או בדקו את השם.",
        not_understood: "לא הבנתי. בלי אינטרנט אפשר להדליק ולכבות מכשירים, לשנות בהירות וטמפרטורה, לפתוח ולסגור תריסים, להפעיל סצנות ולשאול מה המצב. לכל השאר, הגדירו AI בהגדרות ← עוזר.",
        states: &[
            ("on", "דולק"),
            ("off", "כבוי"),
            ("open", "פתוח"),
            ("opening", "נפתח"),
            ("closed", "סגור"),
            ("closing", "נסגר"),
            ("locked", "נעול"),
            ("unlocked", "לא נעול"),
            ("jammed", "תקוע"),
            ("motion", "יש תנועה"),
            ("clear", "אין תנועה"),
            ("home", "בבית"),
            ("not_home", "לא בבית"),
            ("unavailable", "לא זמין"),
            ("unknown", "לא ידוע"),
            ("playing", "מנגן"),
            ("paused", "מושהה"),
            ("idle", "במנוחה"),
            ("standby", "בהמתנה"),
            ("heat", "חימום"),
            ("cool", "קירור"),
            ("heat_cool", "אוטומטי"),
            ("auto", "אוטומטי"),
            ("dry", "ייבוש"),
            ("fan_only", "אוורור"),
            ("above_horizon", "מעל האופק"),
            ("below_horizon", "מתחת לאופק"),
        ],
        hub: &[],
    },
    ..TEXT_ONLY
};
