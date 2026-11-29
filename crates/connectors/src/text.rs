//! Small text helpers: slugs, HTML to text, and the many date formats services write.
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Utc};

/// A file-name-safe slug: lowercase ASCII letters, digits and `-`, at most `max` chars.
pub fn slug(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '.' || c == '_' { out.push(c.to_ascii_lowercase()); }
        else if c == '@' { out.push_str("-at-"); }
        else if !out.ends_with('-') && !out.is_empty() { out.push('-'); }
        if out.len() >= max { break; }
    }
    let t = out.trim_matches(|c| c == '-' || c == '.').to_string();
    if t.is_empty() { "x".into() } else { t }
}

/// A readable title for a file name: keeps letters of any script and spaces, drops path
/// and control characters, clipped to `max` chars.
pub fn slug_title(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if out.chars().count() >= max { break; }
        if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | ',' | '(' | ')' | '\'' | '&' | '+') { out.push(c); }
        else if c.is_whitespace() || matches!(c, '/' | '\\' | ':' | '|') { out.push(' '); }
    }
    let t = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.trim_matches(|c| c == '.' || c == ' ').to_string();
    if t.is_empty() { "untitled".into() } else { t }
}

/// Clip to at most `n` bytes on a char boundary.
pub fn clip(s: &str, n: usize) -> &str {
    if s.len() <= n { return s; }
    let mut e = n;
    while !s.is_char_boundary(e) { e -= 1; }
    &s[..e]
}

/// Decode HTML entities (named common ones and numeric).
pub fn unescape(s: &str) -> String {
    if !s.contains('&') { return s.to_string(); }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let end = tail.find(';').filter(|&e| e <= 10);
        let decoded = end.and_then(|e| {
            let ent = &tail[1..e];
            let c = match ent {
                "amp" => Some('&'), "lt" => Some('<'), "gt" => Some('>'), "quot" => Some('"'), "apos" => Some('\''),
                "nbsp" => Some(' '), "emsp" | "ensp" | "thinsp" => Some(' '), "mdash" => Some('—'), "ndash" => Some('–'),
                "hellip" => Some('…'), "rsquo" => Some('’'), "lsquo" => Some('‘'), "rdquo" => Some('”'), "ldquo" => Some('“'),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32),
                _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
                _ => None,
            };
            c.map(|c| (c, e))
        });
        match decoded {
            Some((c, e)) => { out.push(c); rest = &tail[e + 1..]; }
            None => { out.push('&'); rest = &tail[1..]; }
        }
    }
    out.push_str(rest);
    out
}

/// HTML to plain text: block tags and `<br>` become newlines, other tags vanish, entities decode.
pub fn html_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let Some(e) = rest[i..].find('>') else { rest = &rest[i..]; break };
        let tag = rest[i + 1..i + e].trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("").to_ascii_lowercase();
        if matches!(tag.as_str(), "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "hr" | "pre" | "blockquote") { out.push('\n'); }
        rest = &rest[i + e + 1..];
    }
    out.push_str(rest);
    let t = unescape(&out).replace(['\u{a0}', '\u{202f}'], " ");
    // collapse runs of blank lines
    let mut res = String::new();
    let mut blank = 0;
    for l in t.lines() {
        let l = l.trim_end();
        if l.trim().is_empty() { blank += 1; if blank > 1 { continue; } } else { blank = 0; }
        res.push_str(l);
        res.push('\n');
    }
    res.trim().to_string()
}

/// All `href="…"` values in a piece of HTML, decoded.
pub fn hrefs(s: &str) -> Vec<String> {
    let mut v = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find("href=\"") {
        let tail = &rest[i + 6..];
        let Some(e) = tail.find('"') else { break };
        v.push(unescape(&tail[..e]));
        rest = &tail[e..];
    }
    v
}

fn month(tok: &str) -> Option<u32> {
    let t = tok.trim_end_matches('.').to_ascii_lowercase();
    if t.len() < 3 || !t.is_ascii() { return None; }
    const M: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let p = &t[..3];
    let i = M.iter().position(|m| *m == p)?;
    // only real month words ("march", "sept"), not "marked"
    let full = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"][i];
    (full.starts_with(&t) || t == "sept").then_some(i as u32 + 1)
}

/// Offset in seconds of a time-zone token: `UTC`, `GMT`, `GMT-04:00`, `+0530`, `EST`, `CEST`, `IST`…
pub fn tz_offset(tok: &str) -> Option<i32> {
    let t = tok.trim().trim_start_matches("GMT").trim_start_matches("UTC");
    if t.is_empty() { return Some(0); }
    if let Some(sign) = t.chars().next().filter(|c| *c == '+' || *c == '-') {
        let d: String = t[1..].chars().filter(|c| c.is_ascii_digit()).collect();
        let (h, m) = match d.len() { 1 | 2 => (d.parse::<i32>().ok()?, 0), 3 => (d[..1].parse().ok()?, d[1..].parse().ok()?), 4 => (d[..2].parse().ok()?, d[2..].parse().ok()?), _ => return None };
        let s = h * 3600 + m * 60;
        return Some(if sign == '-' { -s } else { s });
    }
    let h = match tok.trim() {
        "Z" => 0.0, "EST" => -5.0, "EDT" => -4.0, "CST" => -6.0, "CDT" => -5.0, "MST" => -7.0, "MDT" => -6.0,
        "PST" => -8.0, "PDT" => -7.0, "AKST" => -9.0, "AKDT" => -8.0, "HST" => -10.0, "AST" => -4.0, "ADT" => -3.0,
        "NST" => -3.5, "NDT" => -2.5, "BST" => 1.0, "IST" => 5.5, "CET" => 1.0, "CEST" => 2.0, "EET" => 2.0, "EEST" => 3.0,
        "WET" => 0.0, "WEST" => 1.0, "JST" => 9.0, "KST" => 9.0, "AEST" => 10.0, "AEDT" => 11.0, "SGT" => 8.0, "HKT" => 8.0,
        _ => return None,
    };
    Some((h * 3600.0) as i32)
}

/// Parse the human dates Google, Apple and others write, e.g.
/// `Mar 12, 2026, 2:35:58 PM EDT`, `27 Sept 2025, 23:18:29 GMT-04:00`,
/// `Tuesday, May 14, 2019 at 3:10:58 PM UTC`. Without a zone the time is taken as UTC.
pub fn loose_date(s: &str) -> Option<DateTime<Utc>> {
    let s = s.replace(['\u{202f}', '\u{a0}'], " ").replace(',', " ");
    let toks: Vec<&str> = s.split_whitespace().collect();
    let (mut y, mut mo, mut d, mut hms, mut pm, mut tz) = (None, None, None, None, None, None);
    for t in &toks {
        let lt = t.to_ascii_lowercase();
        if let Some(m) = month(t).filter(|_| mo.is_none()) { mo = Some(m); }
        else if t.contains(':') && hms.is_none() && t.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            let p: Vec<u32> = t.split(':').filter_map(|x| x.parse().ok()).collect();
            if p.len() >= 2 { hms = Some((p[0], p[1], p.get(2).copied().unwrap_or(0))); }
        } else if lt == "am" || lt == "a.m." { pm = Some(false); }
        else if lt == "pm" || lt == "p.m." { pm = Some(true); }
        else if let Ok(n) = t.parse::<u32>() {
            if n >= 1000 && y.is_none() { y = Some(n as i32) } else if n <= 31 && d.is_none() { d = Some(n) }
        } else if tz.is_none() && (t.starts_with("GMT") || t.starts_with("UTC") || t.starts_with('+') || t.chars().all(|c| c.is_ascii_uppercase())) {
            tz = tz_offset(t);
        }
    }
    let (y, mo, d) = (y?, mo?, d?);
    let (mut h, mi, se) = hms.unwrap_or((0, 0, 0));
    match pm { Some(true) if h < 12 => h += 12, Some(false) if h == 12 => h = 0, _ => {} }
    let nd = NaiveDate::from_ymd_opt(y, mo, d)?.and_hms_opt(h, mi, se)?;
    let off = FixedOffset::east_opt(tz.unwrap_or(0))?;
    off.from_local_datetime(&nd).single().map(|t| t.with_timezone(&Utc))
}

/// RFC 3339 / ISO 8601 with or without zone (no zone = UTC), or a bare date.
pub fn iso(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) { return Some(t.with_timezone(&Utc)); }
    for f in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(s, f) { return Some(n.and_utc()); }
    }
    for f in ["%Y-%m-%d %H:%M:%S %z", "%Y-%m-%dT%H:%M:%S%.f%z"] {
        if let Ok(t) = DateTime::parse_from_str(s, f) { return Some(t.with_timezone(&Utc)); }
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok().and_then(|d| d.and_hms_opt(0, 0, 0)).map(|n| n.and_utc())
}

/// Seconds (float or int, as JSON) since the Unix epoch.
pub fn unix_secs(v: &serde_json::Value) -> Option<DateTime<Utc>> {
    let f = v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))?;
    if f <= 0.0 { return None; }
    DateTime::from_timestamp(f.trunc() as i64, (f.fract() * 1e9) as u32)
}

/// Microseconds since the Unix epoch.
pub fn unix_micros(us: i64) -> Option<DateTime<Utc>> {
    if us <= 0 { return None; }
    DateTime::from_timestamp(us.div_euclid(1_000_000), (us.rem_euclid(1_000_000) * 1000) as u32)
}

/// Milliseconds since the Unix epoch.
pub fn unix_millis(ms: i64) -> Option<DateTime<Utc>> {
    if ms <= 0 { return None; }
    DateTime::from_timestamp_millis(ms)
}

/// Chrome/WebKit time: microseconds since 1601-01-01.
pub fn webkit_micros(us: i64) -> Option<DateTime<Utc>> {
    if us <= 0 { return None; }
    unix_micros(us - 11_644_473_600_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        let t = loose_date("Mar 12, 2026, 2:35:58\u{202f}PM EDT").unwrap();
        assert_eq!(t.to_rfc3339(), "2026-03-12T18:35:58+00:00");
        let t = loose_date("27 Sept 2025, 23:18:29 GMT-04:00").unwrap();
        assert_eq!(t.to_rfc3339(), "2025-09-28T03:18:29+00:00");
        let t = loose_date("Tuesday, May 14, 2019 at 3:10:58 PM UTC").unwrap();
        assert_eq!(t.to_rfc3339(), "2019-05-14T15:10:58+00:00");
        assert_eq!(loose_date("Dec 1, 2024, 12:05:00 AM PST").unwrap().to_rfc3339(), "2024-12-01T08:05:00+00:00");
        assert!(loose_date("Watched a video").is_none());
        assert!(loose_date("Do’s and don’ts 2024").is_none());
        assert_eq!(iso("2024-01-02T03:04:05.123Z").unwrap().timestamp(), 1704164645);
        assert_eq!(webkit_micros(13_350_000_000_000_000).unwrap().format("%Y").to_string(), "2024");
    }

    #[test]
    fn html() {
        assert_eq!(html_text("Watched&nbsp;<a href=\"x?a=1&amp;b=2\">A &amp; B</a><br>Chan<br>"), "Watched A & B\nChan");
        assert_eq!(hrefs("<a href=\"x?a=1&amp;b=2\">"), vec!["x?a=1&b=2"]);
        assert_eq!(unescape("it&#39;s &#x263A; &bogus"), "it's ☺ &bogus");
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Some One@gmail.com", 60), "some-one-at-gmail.com");
        assert_eq!(slug_title("a/b: c?  d", 60), "a b c d");
        assert_eq!(slug_title("日本語のノート", 3), "日本語");
        assert_eq!(clip("héllo", 2), "h");
    }
}
