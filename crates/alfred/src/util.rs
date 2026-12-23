//! Small shared string helpers.

pub mod xml;

/// Decode XML / HTML entity references in one pass: the five predefined
/// entities and numeric references (`&#9731;`, `&#x2603;`). Unknown or
/// malformed references are kept verbatim.
pub fn xml_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let ch = after.find(';').filter(|e| *e <= 12).and_then(|end| {
            let ent = &after[..end];
            let c = match ent {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "amp" => Some('&'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32),
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            c.map(|c| (c, end))
        });
        match ch {
            Some((c, end)) => {
                out.push(c);
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Escape XML text and attribute values (all five predefined entities).
pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Escape HTML text and double-quoted attribute values.
pub fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Valve list of one emitter, as the plan and the heating config store it: ids trimmed, no blanks, no repeats, and
/// `first` set whenever there is any valve.
pub fn tidy_valves(first: &mut Option<String>, more: &mut Vec<String>) {
    let mut all: Vec<String> = vec![];
    for id in first.take().into_iter().chain(more.drain(..)) {
        let id = id.trim();
        if !id.is_empty() && !all.iter().any(|x| x == id) {
            all.push(id.to_owned());
        }
    }
    let mut all = all.into_iter();
    *first = all.next();
    more.extend(all);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_named_and_numeric_references() {
        assert_eq!(xml_unescape("a &lt;b&gt; &quot;c&quot; &apos;d&apos; &amp;"), "a <b> \"c\" 'd' &");
        assert_eq!(xml_unescape("Tom&#39;s &#x27;TV&#X27; &#9731;"), "Tom's 'TV' \u{2603}");
        // One pass: an escaped entity stays an entity.
        assert_eq!(xml_unescape("&amp;lt;"), "&lt;");
        assert_eq!(xml_unescape("a&b;c &nbsp; &#xZZ; &#1114112; &amp"), "a&b;c &nbsp; &#xZZ; &#1114112; &amp");
    }

    #[test]
    fn escapes() {
        assert_eq!(xml_escape("<a href=\"x\">&'"), "&lt;a href=&quot;x&quot;&gt;&amp;&apos;");
        assert_eq!(html_escape("<a href=\"x\">&'"), "&lt;a href=&quot;x&quot;&gt;&amp;'");
        assert_eq!(xml_unescape(&xml_escape("a<&>\"'b")), "a<&>\"'b");
    }
}
