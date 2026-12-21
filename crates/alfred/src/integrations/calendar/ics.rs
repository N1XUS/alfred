//! Minimal iCalendar (RFC 5545) support for calendars: VEVENT parsing (DTSTART /
//! DTEND / DURATION with VALUE=DATE, UTC, TZID and floating times, RRULE, EXDATE),
//! VEVENT serialisation, and recurrence expansion.
//!
//! RRULE: FREQ=DAILY|WEEKLY|MONTHLY|YEARLY with INTERVAL, COUNT, UNTIL and BYDAY
//! (weekday list for WEEKLY; `1MO` / `-1FR` style for MONTHLY). Expansion runs on
//! local wall-clock time, so a 07:00 event stays at 07:00 across DST changes.
//!
//! Feeds and service calls are untrusted: out-of-range values ([`MAX_INTERVAL`],
//! [`MAX_ORDINAL`], [`MAX_BYDAY`], dates past chrono's range) are errors or end the
//! expansion; nothing here panics on hostile input.

use super::{CalEvent, When};
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc, Weekday};
use chrono_tz::Tz;

/// Largest RRULE `INTERVAL` accepted.
pub const MAX_INTERVAL: u32 = 1000;
/// Largest BYDAY ordinal (`53MO` / `-53MO`, the RFC 5545 range).
pub const MAX_ORDINAL: i32 = 53;
/// Most BYDAY entries in one rule.
pub const MAX_BYDAY: usize = 64;

/// `d` plus `days` (None past chrono's range).
pub fn add_days(d: NaiveDate, days: i64) -> Option<NaiveDate> {
    Duration::try_days(days).and_then(|x| d.checked_add_signed(x))
}

/// A content line: (NAME, [(PARAM, value)], value).
type Prop = (String, Vec<(String, String)>, String);

/// Unfold continuation lines and split into (name, params, value).
fn lines(text: &str) -> Vec<Prop> {
    let mut unfolded: Vec<String> = vec![];
    for raw in text.split('\n') {
        let l = raw.trim_end_matches('\r');
        if (l.starts_with(' ') || l.starts_with('\t')) && !unfolded.is_empty() {
            unfolded.last_mut().unwrap().push_str(&l[1..]);
        } else if !l.is_empty() {
            unfolded.push(l.to_owned());
        }
    }
    unfolded
        .into_iter()
        .filter_map(|l| {
            let colon = find_value_colon(&l)?;
            let (head, value) = (&l[..colon], &l[colon + 1..]);
            let mut parts = head.split(';');
            let name = parts.next()?.to_ascii_uppercase();
            let params = parts.filter_map(|p| p.split_once('=').map(|(k, v)| (k.to_ascii_uppercase(), v.trim_matches('"').to_owned()))).collect();
            Some((name, params, value.to_owned()))
        })
        .collect()
}

/// The colon that ends the property name/params (params may contain quoted colons).
fn find_value_colon(l: &str) -> Option<usize> {
    let mut quoted = false;
    for (i, c) in l.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => return Some(i),
            _ => {}
        }
    }
    None
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace('\n', "\\n")
}

fn param<'a>(params: &'a [(String, String)], k: &str) -> Option<&'a str> {
    params.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.as_str())
}

/// A DTSTART/DTEND/EXDATE value. Floating times use `tz`.
fn parse_when(value: &str, params: &[(String, String)], tz: Tz) -> Result<When> {
    let v = value.trim();
    if param(params, "VALUE") == Some("DATE") || (v.len() == 8 && v.chars().all(|c| c.is_ascii_digit())) {
        return Ok(When::Date(NaiveDate::parse_from_str(v, "%Y%m%d").map_err(|_| anyhow!("bad date {v}"))?));
    }
    if let Some(u) = v.strip_suffix('Z') {
        let n = NaiveDateTime::parse_from_str(u, "%Y%m%dT%H%M%S").map_err(|_| anyhow!("bad UTC time {v}"))?;
        return Ok(When::Time(Utc.from_utc_datetime(&n)));
    }
    let n = NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S").map_err(|_| anyhow!("bad time {v}"))?;
    let zone: Tz = param(params, "TZID").and_then(|z| z.parse().ok()).unwrap_or(tz);
    Ok(When::Time(local_to_utc(zone, n)))
}

/// Local wall-clock → UTC (gaps move forward an hour, folds take the earlier).
pub fn local_to_utc(tz: Tz, n: NaiveDateTime) -> DateTime<Utc> {
    tz.from_local_datetime(&n)
        .earliest()
        .or_else(|| n.checked_add_signed(Duration::hours(1)).and_then(|n| tz.from_local_datetime(&n).earliest()))
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&n))
}

/// iCalendar DURATION (`P1D`, `PT1H30M`, `-PT15M`, `P2W`).
fn parse_ics_duration(s: &str) -> Option<Duration> {
    let (neg, s) = s.strip_prefix('-').map(|r| (true, r)).unwrap_or((false, s.strip_prefix('+').unwrap_or(s)));
    let s = s.strip_prefix('P')?;
    let (mut total, mut num, mut in_time) = (Duration::zero(), String::new(), false);
    for c in s.chars() {
        match c {
            'T' => in_time = true,
            d if d.is_ascii_digit() => num.push(d),
            u => {
                let n: i64 = std::mem::take(&mut num).parse().ok()?;
                let part = match (u, in_time) {
                    ('W', _) => Duration::try_weeks(n),
                    ('D', _) => Duration::try_days(n),
                    ('H', true) => Duration::try_hours(n),
                    ('M', true) => Duration::try_minutes(n),
                    ('S', true) => Duration::try_seconds(n),
                    _ => return None,
                }?;
                total = total.checked_add(&part)?;
            }
        }
    }
    Some(if neg { -total } else { total })
}

/// Every VEVENT in an iCalendar document. Recurrence overrides (RECURRENCE-ID) are
/// kept as separate one-off events and their original instance is excluded.
pub fn parse(text: &str, tz: Tz) -> Result<Vec<CalEvent>> {
    let mut out = vec![];
    let mut overrides: Vec<(String, When)> = vec![];
    let mut cur: Option<Vec<Prop>> = None;
    for (name, params, value) in lines(text) {
        match (name.as_str(), value.to_ascii_uppercase().as_str()) {
            ("BEGIN", "VEVENT") => cur = Some(vec![]),
            ("END", "VEVENT") => {
                if let Some(props) = cur.take() {
                    match event(&props, tz) {
                        Ok((ev, rid)) => {
                            if let Some(r) = rid {
                                overrides.push((ev.uid.clone(), r));
                            }
                            out.push(ev);
                        }
                        Err(e) => tracing::debug!("skipping VEVENT: {e:#}"),
                    }
                }
            }
            _ => {
                if let Some(p) = cur.as_mut() {
                    p.push((name, params, value));
                }
            }
        }
    }
    for (uid, when) in overrides {
        if let Some(master) = out.iter_mut().find(|e| e.uid == uid && e.rrule.is_some()) {
            master.exdates.push(when);
        }
    }
    Ok(out)
}

fn event(props: &[Prop], tz: Tz) -> Result<(CalEvent, Option<When>)> {
    let get = |n: &str| props.iter().find(|(k, _, _)| k == n);
    let (_, sp, sv) = get("DTSTART").ok_or_else(|| anyhow!("no DTSTART"))?;
    let start = parse_when(sv, sp, tz)?;
    let end = match (get("DTEND"), get("DURATION")) {
        (Some((_, p, v)), _) => parse_when(v, p, tz)?,
        (None, Some((_, _, d))) => {
            let bad = || anyhow!("bad DURATION {d}");
            let d = parse_ics_duration(d).ok_or_else(bad)?;
            match start {
                When::Date(x) => When::Date(add_days(x, d.num_days().max(1)).ok_or_else(bad)?),
                When::Time(t) => When::Time(t.checked_add_signed(d).ok_or_else(bad)?),
            }
        }
        (None, None) => match start {
            When::Date(x) => When::Date(add_days(x, 1).ok_or_else(|| anyhow!("date out of range"))?),
            When::Time(t) => When::Time(t),
        },
    };
    let mut exdates = vec![];
    for (_, p, v) in props.iter().filter(|(k, _, _)| k == "EXDATE") {
        for part in v.split(',') {
            if let Ok(w) = parse_when(part, p, tz) {
                exdates.push(w);
            }
        }
    }
    let rid = get("RECURRENCE-ID").and_then(|(_, p, v)| parse_when(v, p, tz).ok());
    let text = |n: &str| get(n).map(|(_, _, v)| unescape(v)).filter(|s| !s.is_empty());
    let ev = CalEvent {
        uid: text("UID").unwrap_or_else(|| format!("{}-{}", sv, text("SUMMARY").unwrap_or_default())),
        summary: text("SUMMARY").unwrap_or_else(|| "(no title)".into()),
        start,
        end,
        description: text("DESCRIPTION"),
        location: text("LOCATION"),
        rrule: if rid.is_some() { None } else { get("RRULE").map(|(_, _, v)| v.clone()) },
        exdates,
    };
    Ok((ev, rid))
}

pub fn fmt_when(w: &When, name: &str) -> String {
    match w {
        When::Date(d) => format!("{name};VALUE=DATE:{}", d.format("%Y%m%d")),
        When::Time(t) => format!("{name}:{}", t.format("%Y%m%dT%H%M%SZ")),
    }
}

/// The dates of an `EXDATE[;params]:v1,v2` content line (Google `recurrence`).
pub fn exdate_line(line: &str, tz: Tz) -> Vec<When> {
    lines(line)
        .into_iter()
        .filter(|(k, _, _)| k == "EXDATE")
        .flat_map(|(_, p, v)| v.split(',').filter_map(|x| parse_when(x, &p, tz).ok()).collect::<Vec<_>>())
        .collect()
}

/// One VCALENDAR with the events (for export / CalDAV PUT).
pub fn serialize(events: &[CalEvent]) -> String {
    let mut s = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Alfred//Calendar//EN\r\n");
    let stamp = Utc::now().format("%Y%m%dT%H%M%SZ");
    for e in events {
        s.push_str("BEGIN:VEVENT\r\n");
        s.push_str(&format!("UID:{}\r\nDTSTAMP:{stamp}\r\n", escape(&e.uid)));
        s.push_str(&format!("{}\r\n{}\r\n", fmt_when(&e.start, "DTSTART"), fmt_when(&e.end, "DTEND")));
        s.push_str(&format!("SUMMARY:{}\r\n", escape(&e.summary)));
        if let Some(d) = &e.description {
            s.push_str(&format!("DESCRIPTION:{}\r\n", escape(d)));
        }
        if let Some(l) = &e.location {
            s.push_str(&format!("LOCATION:{}\r\n", escape(l)));
        }
        if let Some(r) = &e.rrule {
            s.push_str(&format!("RRULE:{r}\r\n"));
        }
        for x in &e.exdates {
            s.push_str(&format!("{}\r\n", fmt_when(x, "EXDATE")));
        }
        s.push_str("END:VEVENT\r\n");
    }
    s.push_str("END:VCALENDAR\r\n");
    s
}

// ------------------------------------------------------------------ recurrence

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    freq: Freq,
    interval: u32,
    count: Option<u32>,
    until: Option<When>,
    /// (ordinal, weekday): ordinal 0 = every such weekday.
    byday: Vec<(i32, Weekday)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

fn weekday(s: &str) -> Option<Weekday> {
    Some(match s {
        "MO" => Weekday::Mon,
        "TU" => Weekday::Tue,
        "WE" => Weekday::Wed,
        "TH" => Weekday::Thu,
        "FR" => Weekday::Fri,
        "SA" => Weekday::Sat,
        "SU" => Weekday::Sun,
        _ => return None,
    })
}

pub fn parse_rrule(s: &str, tz: Tz) -> Result<Rule> {
    let mut r = Rule { freq: Freq::Daily, interval: 1, count: None, until: None, byday: vec![] };
    let mut has_freq = false;
    for part in s.trim().trim_start_matches("RRULE:").split(';').filter(|p| !p.is_empty()) {
        let (k, v) = part.split_once('=').ok_or_else(|| anyhow!("bad RRULE part {part}"))?;
        match k.to_ascii_uppercase().as_str() {
            "FREQ" => {
                has_freq = true;
                r.freq = match v.to_ascii_uppercase().as_str() {
                    "DAILY" => Freq::Daily,
                    "WEEKLY" => Freq::Weekly,
                    "MONTHLY" => Freq::Monthly,
                    "YEARLY" => Freq::Yearly,
                    o => bail!("unsupported FREQ {o}"),
                }
            }
            "INTERVAL" => {
                r.interval = v.parse::<u32>().map_err(|_| anyhow!("bad INTERVAL"))?.max(1);
                if r.interval > MAX_INTERVAL {
                    bail!("INTERVAL too large (at most {MAX_INTERVAL})");
                }
            }
            "COUNT" => r.count = Some(v.parse().map_err(|_| anyhow!("bad COUNT"))?),
            "UNTIL" => r.until = Some(parse_when(v, &[], tz)?),
            "BYDAY" => {
                for d in v.split(',') {
                    let d = d.trim().to_ascii_uppercase();
                    let bad = || anyhow!("bad BYDAY {d}");
                    // Weekday = the last two bytes; a split inside a multi-byte character is just invalid.
                    let at = d.len().saturating_sub(2);
                    let (ord, wd) = d.get(..at).zip(d.get(at..)).ok_or_else(bad)?;
                    let wd = weekday(wd).ok_or_else(bad)?;
                    let ord: i32 = if ord.is_empty() { 0 } else { ord.strip_prefix('+').unwrap_or(ord).parse().map_err(|_| bad())? };
                    if ord.unsigned_abs() > MAX_ORDINAL.unsigned_abs() {
                        return Err(bad());
                    }
                    if r.byday.len() >= MAX_BYDAY {
                        bail!("too many BYDAY entries (at most {MAX_BYDAY})");
                    }
                    r.byday.push((ord, wd));
                }
            }
            "WKST" | "BYMONTH" | "BYMONTHDAY" | "BYSETPOS" | "BYHOUR" | "BYMINUTE" => {}
            o => bail!("unsupported RRULE part {o}"),
        }
    }
    if !has_freq {
        bail!("RRULE needs FREQ");
    }
    Ok(r)
}

fn add_months(d: NaiveDate, months: i32) -> Option<NaiveDate> {
    let total = d.year().checked_mul(12)?.checked_add(d.month0() as i32)?.checked_add(months)?;
    NaiveDate::from_ymd_opt(total.div_euclid(12), (total.rem_euclid(12) + 1) as u32, d.day())
}

/// Day of the `ord`-th `wd` in the month of `d` (negative = from the end).
fn nth_weekday(d: NaiveDate, ord: i32, wd: Weekday) -> Option<NaiveDate> {
    let first = d.with_day(1)?;
    if ord > 0 {
        let off = (7 + wd.num_days_from_monday() as i64 - first.weekday().num_days_from_monday() as i64) % 7;
        let day = add_days(first, off + 7 * (ord as i64 - 1))?;
        (day.month() == first.month()).then_some(day)
    } else {
        let last = add_days(add_months(first, 1)?, -1)?;
        let off = (7 + last.weekday().num_days_from_monday() as i64 - wd.num_days_from_monday() as i64) % 7;
        let day = add_days(last, -(off + 7 * (-(ord as i64) - 1)))?;
        (day.month() == first.month()).then_some(day)
    }
}

/// Start dates (local) of a rule's occurrences, in order, for periods from `dtstart`
/// (empty once the dates leave chrono's range).
fn period_dates(rule: &Rule, dtstart: NaiveDate, k: i64) -> Vec<NaiveDate> {
    let Some(step) = (rule.interval as i64).checked_mul(k) else { return vec![] };
    match rule.freq {
        Freq::Daily => add_days(dtstart, step).into_iter().collect(),
        Freq::Weekly => {
            let Some(days) = step.checked_mul(7) else { return vec![] };
            if rule.byday.is_empty() {
                return add_days(dtstart, days).into_iter().collect();
            }
            let Some(week) = add_days(dtstart, days.saturating_sub(dtstart.weekday().num_days_from_monday() as i64)) else { return vec![] };
            let mut v: Vec<NaiveDate> = rule.byday.iter().filter_map(|(_, wd)| add_days(week, wd.num_days_from_monday() as i64)).collect();
            v.sort();
            v.dedup();
            v
        }
        Freq::Monthly => {
            let Some(m) = i32::try_from(step).ok().and_then(|step| add_months(dtstart.with_day(1).unwrap_or(dtstart), step)) else { return vec![] };
            if rule.byday.is_empty() {
                return NaiveDate::from_ymd_opt(m.year(), m.month(), dtstart.day()).into_iter().collect();
            }
            let mut v: Vec<NaiveDate> = vec![];
            for (ord, wd) in &rule.byday {
                if *ord == 0 {
                    let mut d = nth_weekday(m, 1, *wd);
                    while let Some(x) = d.filter(|x| x.month() == m.month()) {
                        v.push(x);
                        d = add_days(x, 7);
                    }
                } else if let Some(x) = nth_weekday(m, *ord, *wd) {
                    v.push(x);
                }
            }
            v.sort();
            v.dedup();
            v
        }
        Freq::Yearly => i32::try_from(step)
            .ok()
            .and_then(|step| dtstart.year().checked_add(step))
            .and_then(|y| NaiveDate::from_ymd_opt(y, dtstart.month(), dtstart.day()))
            .into_iter()
            .collect(),
    }
}

/// Instances (start, end) of `ev` that overlap [from, to), at most `max`.
pub fn expand(ev: &CalEvent, from: DateTime<Utc>, to: DateTime<Utc>, tz: Tz, max: usize) -> Vec<(When, When)> {
    let overlaps = |s: &When, e: &When| {
        let su = s.utc(tz);
        su < to && e.utc(tz).max(su.checked_add_signed(Duration::seconds(1)).unwrap_or(su)) > from
    };
    let Some(rule) = ev.rrule.as_deref().and_then(|r| parse_rrule(r, tz).map_err(|e| tracing::debug!("{}: {e:#}", ev.uid)).ok()) else {
        return if overlaps(&ev.start, &ev.end) { vec![(ev.start.clone(), ev.end.clone())] } else { vec![] };
    };
    let (local_start, len) = match (&ev.start, &ev.end) {
        (When::Date(s), When::Date(e)) => (s.and_hms_opt(0, 0, 0).unwrap_or_default(), (*e - *s)),
        _ => (ev.start.utc(tz).with_timezone(&tz).naive_local(), ev.end.utc(tz) - ev.start.utc(tz)),
    };
    let all_day = matches!(ev.start, When::Date(_));
    let until = rule.until.as_ref().map(|u| u.utc(tz));
    let mut out = vec![];
    let mut emitted = 0u32;
    // Without COUNT, skip whole periods before `from` (a daily series from years ago).
    let k0 = match (rule.count, rule.freq) {
        (None, Freq::Daily | Freq::Weekly) => {
            let period_days = rule.interval as i64 * if rule.freq == Freq::Daily { 1 } else { 7 };
            let behind = (from.with_timezone(&tz).date_naive() - local_start.date()).num_days() - len.num_days().max(0) - 7;
            (behind / period_days).max(0)
        }
        _ => 0,
    };
    'outer: for k in k0..k0 + 20_000i64 {
        let dates = period_dates(&rule, local_start.date(), k);
        if dates.is_empty() && rule.freq != Freq::Monthly && rule.freq != Freq::Yearly {
            break;
        }
        for d in dates {
            if d < local_start.date() {
                continue;
            }
            let s = if all_day { When::Date(d) } else { When::Time(local_to_utc(tz, d.and_time(local_start.time()))) };
            let su = s.utc(tz);
            if until.is_some_and(|u| su > u) || su >= to {
                break 'outer;
            }
            if rule.count.is_some_and(|c| emitted >= c) {
                break 'outer;
            }
            emitted += 1;
            if ev.exdates.iter().any(|x| x.utc(tz) == su) {
                continue;
            }
            let e = match &s {
                When::Date(d) => d.checked_add_signed(len).map(When::Date),
                When::Time(t) => t.checked_add_signed(len).map(When::Time),
            };
            // An end past chrono's range: no later instance fits either.
            let Some(e) = e else { break 'outer };
            if overlaps(&s, &e) {
                out.push((s, e));
                if out.len() >= max {
                    break 'outer;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tz() -> Tz {
        "Europe/Berlin".parse().unwrap()
    }

    const FEED: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a1\r\nSUMMARY:Bin day\\, green\r\nDTSTART;VALUE=DATE:20261208\r\nDTEND;VALUE=DATE:20261209\r\nRRULE:FREQ=WEEKLY;BYDAY=TU\r\nEXDATE;VALUE=DATE:20261222\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:b2\r\nSUMMARY:Dentist\r\nDESCRIPTION:Bring\r\n  card\r\nLOCATION:\"Main St\"\r\nDTSTART;TZID=Europe/Berlin:20261210T093000\r\nDURATION:PT45M\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:c3\r\nSUMMARY:Standup\r\nDTSTART:20261207T080000Z\r\nDTEND:20261207T081500Z\r\nRRULE:FREQ=DAILY;COUNT=5\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:c3\r\nRECURRENCE-ID:20261209T080000Z\r\nSUMMARY:Standup (moved)\r\nDTSTART:20261209T100000Z\r\nDTEND:20261209T101500Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn parses_events() {
        let evs = parse(FEED, tz()).unwrap();
        assert_eq!(evs.len(), 4);
        assert_eq!(evs[0].summary, "Bin day, green");
        assert_eq!(evs[0].start, When::Date(NaiveDate::from_ymd_opt(2026, 12, 8).unwrap()));
        let dentist = &evs[1];
        assert_eq!(dentist.description.as_deref(), Some("Bring card"));
        assert_eq!(dentist.location.as_deref(), Some("\"Main St\""));
        assert_eq!(dentist.start, When::Time(Utc.with_ymd_and_hms(2026, 12, 10, 8, 30, 0).unwrap()));
        assert_eq!(dentist.end, When::Time(Utc.with_ymd_and_hms(2026, 12, 10, 9, 15, 0).unwrap()));
        // The moved instance is excluded from the series.
        assert_eq!(evs[2].exdates, vec![When::Time(Utc.with_ymd_and_hms(2026, 12, 9, 8, 0, 0).unwrap())]);
    }

    #[test]
    fn expands_rules() {
        let evs = parse(FEED, tz()).unwrap();
        let from = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap();
        let bins: Vec<String> = expand(&evs[0], from, to, tz(), 100).into_iter().map(|(s, _)| s.to_string()).collect();
        assert_eq!(bins, ["2026-12-08", "2026-12-15", "2026-12-29"], "weekly on Tuesday minus the EXDATE");
        let standups = expand(&evs[2], from, to, tz(), 100);
        assert_eq!(standups.len(), 4, "COUNT=5 minus the moved instance");
    }

    #[test]
    fn keeps_wall_clock_across_dst() {
        let ev = CalEvent {
            uid: "x".into(),
            summary: "Wake".into(),
            start: When::Time(Utc.with_ymd_and_hms(2026, 3, 27, 6, 0, 0).unwrap()), // 07:00 CET
            end: When::Time(Utc.with_ymd_and_hms(2026, 3, 27, 6, 30, 0).unwrap()),
            description: None,
            location: None,
            rrule: Some("FREQ=DAILY;COUNT=3".into()),
            exdates: vec![],
        };
        let v = expand(&ev, Utc.with_ymd_and_hms(2026, 3, 1, 0, 0, 0).unwrap(), Utc.with_ymd_and_hms(2026, 4, 1, 0, 0, 0).unwrap(), tz(), 10);
        use chrono::Timelike;
        let hours: Vec<u32> = v.iter().map(|(s, _)| s.utc(tz()).with_timezone(&tz()).hour()).collect();
        assert_eq!(hours, [7, 7, 7]);
    }

    #[test]
    fn monthly_by_ordinal_weekday() {
        let r = parse_rrule("FREQ=MONTHLY;BYDAY=-1FR", tz()).unwrap();
        let d = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        assert_eq!(period_dates(&r, d, 0), [NaiveDate::from_ymd_opt(2026, 12, 25).unwrap()]);
        let r = parse_rrule("FREQ=MONTHLY;BYDAY=1MO", tz()).unwrap();
        assert_eq!(period_dates(&r, d, 1), [NaiveDate::from_ymd_opt(2027, 1, 4).unwrap()]);
        assert!(parse_rrule("FREQ=HOURLY", tz()).is_err());
    }

    #[test]
    fn round_trip() {
        let evs = parse(FEED, tz()).unwrap();
        let again = parse(&serialize(&evs), tz()).unwrap();
        assert_eq!(again.len(), evs.len());
        assert_eq!(again[0], evs[0]);
        assert_eq!(again[1], evs[1]);
    }

    #[test]
    fn durations() {
        assert_eq!(parse_ics_duration("PT1H30M"), Some(Duration::minutes(90)));
        assert_eq!(parse_ics_duration("-PT15M"), Some(Duration::minutes(-15)));
        assert_eq!(parse_ics_duration("P1W"), Some(Duration::weeks(1)));
        assert_eq!(parse_ics_duration("1H"), None);
    }

    // ---------------------------------------------------------------- hostile input

    fn event_with(start: When, end: When, rrule: &str) -> CalEvent {
        CalEvent { uid: "u".into(), summary: "s".into(), start, end, description: None, location: None, rrule: Some(rrule.into()), exdates: vec![] }
    }

    #[test]
    fn byday_with_multibyte_characters_is_an_error_not_a_panic() {
        for r in [
            "FREQ=WEEKLY;BYDAY=é",
            "FREQ=WEEKLY;BYDAY=1é",
            "FREQ=MONTHLY;BYDAY=ÉMO",
            "FREQ=WEEKLY;BYDAY=MÖ",
            "FREQ=WEEKLY;BYDAY=日本",
            "FREQ=WEEKLY;BYDAY=\u{1F600}",
        ] {
            assert!(parse_rrule(r, tz()).is_err(), "{r}");
        }
        assert!(parse_rrule("FREQ=WEEKLY;BYDAY=+1MO", tz()).is_ok());
    }

    #[test]
    fn interval_and_ordinals_are_capped() {
        assert!(parse_rrule(&format!("FREQ=DAILY;INTERVAL={MAX_INTERVAL}"), tz()).is_ok());
        assert!(parse_rrule(&format!("FREQ=DAILY;INTERVAL={}", MAX_INTERVAL + 1), tz()).is_err());
        assert!(parse_rrule("FREQ=DAILY;INTERVAL=4294967295", tz()).is_err());
        assert!(parse_rrule("FREQ=MONTHLY;BYDAY=53MO,-53FR", tz()).is_ok());
        for r in ["FREQ=MONTHLY;BYDAY=54MO", "FREQ=MONTHLY;BYDAY=-54MO", "FREQ=MONTHLY;BYDAY=2147483647MO", "FREQ=MONTHLY;BYDAY=-2147483648MO"] {
            assert!(parse_rrule(r, tz()).is_err(), "{r}");
        }
        let many = vec!["MO"; MAX_BYDAY + 1].join(",");
        assert!(parse_rrule(&format!("FREQ=WEEKLY;BYDAY={many}"), tz()).is_err());
    }

    #[test]
    fn huge_durations_and_dates_at_the_edge_do_not_panic() {
        assert_eq!(parse_ics_duration("P9999999999999999W"), None);
        assert_eq!(parse_ics_duration("P999999999999D"), None);
        assert_eq!(parse_ics_duration("PT9223372036854775807S"), None);
        let max_date = "VALUE=DATE:+2621431231";
        let feed = format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20261208T080000Z\r\nDURATION:P9999999999999W\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:b\r\nDTSTART;{max_date}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        let _ = parse(&feed, tz()).unwrap();
        // Expansion right at the end of chrono's range ends quietly.
        let from = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let to = DateTime::<Utc>::MAX_UTC;
        let last = NaiveDate::MAX;
        for rule in ["FREQ=DAILY", "FREQ=WEEKLY;BYDAY=MO,SU", "FREQ=MONTHLY;BYDAY=-1FR", "FREQ=YEARLY;INTERVAL=1000", "FREQ=MONTHLY;INTERVAL=1000;BYDAY=53SU"] {
            let ev = event_with(When::Date(last - Duration::days(3)), When::Date(last), rule);
            let _ = expand(&ev, from, to, tz(), 100);
            let ev = event_with(When::Time(DateTime::<Utc>::MAX_UTC - Duration::days(2)), When::Time(DateTime::<Utc>::MAX_UTC), rule);
            let _ = expand(&ev, from, to, tz(), 100);
        }
    }

    /// Many generated hostile RRULEs, start dates and lengths: parsing and expansion return
    /// (possibly nothing) without panicking.
    #[test]
    fn generated_hostile_rules_never_panic() {
        use rand::{Rng, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(0x5ec_ca1);
        let freqs = ["DAILY", "WEEKLY", "MONTHLY", "YEARLY", "daily", "HOURLY", ""];
        let nums = [
            "0",
            "1",
            "-1",
            "53",
            "-53",
            "54",
            "999",
            "1000",
            "1001",
            "65535",
            "4294967295",
            "4294967296",
            "-2147483648",
            "2147483647",
            "9223372036854775807",
            "+5",
            "1e9",
            "",
            "ß",
            "５",
        ];
        let days = ["MO", "TU", "WE", "TH", "FR", "SA", "SU", "XX", "é", "ÉÉ", "日", "M", ""];
        let dates = [
            NaiveDate::MIN,
            NaiveDate::MIN + Duration::days(40),
            NaiveDate::from_ymd_opt(1, 1, 1).unwrap(),
            NaiveDate::from_ymd_opt(2026, 1, 31).unwrap(),
            NaiveDate::from_ymd_opt(2024, 2, 29).unwrap(),
            NaiveDate::from_ymd_opt(9999, 12, 31).unwrap(),
            NaiveDate::MAX - Duration::days(400),
            NaiveDate::MAX,
        ];
        let windows = [
            (Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(), Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap()),
            (DateTime::<Utc>::MIN_UTC, DateTime::<Utc>::MAX_UTC),
            (DateTime::<Utc>::MAX_UTC - Duration::days(3), DateTime::<Utc>::MAX_UTC),
        ];
        for i in 0..3000 {
            let pick = |rng: &mut rand::rngs::StdRng, v: &[&'static str]| v[rng.gen_range(0..v.len())];
            let mut parts = vec![format!("FREQ={}", pick(&mut rng, &freqs))];
            for _ in 0..rng.gen_range(0..5) {
                parts.push(match rng.gen_range(0..5) {
                    0 => format!("INTERVAL={}", pick(&mut rng, &nums)),
                    1 => format!("COUNT={}", pick(&mut rng, &nums)),
                    2 => {
                        let n = rng.gen_range(1..5);
                        let list: Vec<String> =
                            (0..n).map(|_| format!("{}{}", if rng.gen_bool(0.5) { pick(&mut rng, &nums) } else { "" }, pick(&mut rng, &days))).collect();
                        format!("BYDAY={}", list.join(","))
                    }
                    3 => format!("UNTIL={}", ["20271231", "+2621431231", "99991231T235959Z", "garbage", ""][rng.gen_range(0..5)]),
                    _ => ["WKST=MO", "BYMONTH=1", "X-Y=1", "=", ";", "INTERVAL"][rng.gen_range(0..6)].to_owned(),
                });
            }
            let rule = parts.join(";");
            let _ = parse_rrule(&rule, tz());
            let start = dates[i % dates.len()];
            let len = [0i64, 1, 7, 400, 1_000_000][rng.gen_range(0..5)];
            let end = start.checked_add_signed(Duration::days(len)).unwrap_or(start);
            let (from, to) = windows[rng.gen_range(0..windows.len())];
            let ev = event_with(When::Date(start), When::Date(end), &rule);
            let _ = expand(&ev, from, to, tz(), 50);
            let t = start.and_hms_opt(7, 0, 0).unwrap().and_utc();
            let ev = event_with(When::Time(t), When::Time(t.checked_add_signed(Duration::hours(len)).unwrap_or(t)), &rule);
            let _ = expand(&ev, from, to, tz(), 50);
        }
    }
}
