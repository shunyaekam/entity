//! Open formats many exports share: iCalendar (`.ics`), vCard (`.vcf`), CSV.
use crate::text;
use crate::Record;
use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde_json::{json, Map, Value};

/// RFC 5545/6350 line unfolding: a line starting with a space or tab continues the previous one.
fn unfold(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in s.lines() {
        if (l.starts_with(' ') || l.starts_with('\t')) && !out.is_empty() { out.last_mut().unwrap().push_str(&l[1..]); }
        else { out.push(l.to_string()); }
    }
    out
}

/// `NAME;P1=a;P2=b:value` → (NAME, params, value). A group prefix (`item1.EMAIL`) is dropped.
fn prop(l: &str) -> Option<(String, Vec<(String, String)>, String)> {
    let mut in_q = false;
    let idx = l.char_indices().find(|&(_, c)| { if c == '"' { in_q = !in_q; } c == ':' && !in_q })?.0;
    let (head, val) = (&l[..idx], &l[idx + 1..]);
    let mut parts = head.split(';');
    let name = parts.next()?.rsplit('.').next()?.to_ascii_uppercase();
    let params = parts.map(|p| { let (k, v) = p.split_once('=').unwrap_or(("TYPE", p)); (k.to_ascii_uppercase(), v.trim_matches('"').to_string()) }).collect();
    Some((name, params, val.to_string()))
}

fn unescape_ics(s: &str) -> String {
    s.replace("\\n", "\n").replace("\\N", "\n").replace("\\,", ",").replace("\\;", ";").replace("\\\\", "\\")
}

fn param<'a>(ps: &'a [(String, String)], k: &str) -> Option<&'a str> { ps.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str()) }

/// An iCalendar date-time with its parameters → (UTC time, all-day?).
pub fn ics_time(v: &str, ps: &[(String, String)]) -> Option<(DateTime<Utc>, bool)> {
    let v = v.trim();
    if v.len() == 8 || param(ps, "VALUE") == Some("DATE") {
        return NaiveDate::parse_from_str(&v[..8.min(v.len())], "%Y%m%d").ok().map(|d| (d.and_hms_opt(0, 0, 0).unwrap().and_utc(), true));
    }
    let utc = v.ends_with('Z');
    let n = NaiveDateTime::parse_from_str(v.trim_end_matches('Z'), "%Y%m%dT%H%M%S").ok()?;
    if utc { return Some((n.and_utc(), false)); }
    if let Some(tz) = param(ps, "TZID").and_then(|z| z.parse::<chrono_tz::Tz>().ok()) {
        return tz.from_local_datetime(&n).earliest().map(|t| (t.with_timezone(&Utc), false));
    }
    Some((n.and_utc(), false))
}

/// Events of an `.ics` file. `calendar` names the file they came from.
pub fn ics(s: &str, calendar: &str, src: &str) -> Vec<Record> {
    let mut out = Vec::new();
    let mut cur: Option<Map<String, Value>> = None;
    let mut people: Vec<String> = Vec::new();
    let mut depth = 0;
    for l in unfold(s) {
        let Some((name, ps, val)) = prop(&l) else { continue };
        match (name.as_str(), val.as_str()) {
            ("BEGIN", "VEVENT") => { cur = Some(Map::new()); people.clear(); depth = 0; }
            ("BEGIN", _) if cur.is_some() => depth += 1,
            ("END", "VEVENT") => {
                let Some(m) = cur.take() else { continue };
                let uid = m.get("UID").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let start = m.get("start").and_then(|v| v.as_str()).and_then(text::iso);
                let rid = m.get("RECURRENCE-ID").and_then(|v| v.as_str()).unwrap_or("");
                let id = if uid.is_empty() { format!("ics:{}", blake3::hash(format!("{m:?}").as_bytes()).to_hex()) } else if rid.is_empty() { format!("ics:{uid}") } else { format!("ics:{uid}:{rid}") };
                let mut r = Record::new(id, "event").at(start).titled(m.get("SUMMARY").and_then(|v| v.as_str()).unwrap_or("").to_string())
                    .body(m.get("DESCRIPTION").and_then(|v| v.as_str()).unwrap_or("").to_string()).from(src).with("calendar", calendar);
                for k in ["end", "all_day", "LOCATION", "RRULE", "STATUS", "ORGANIZER", "RECURRENCE-ID"] {
                    if let Some(v) = m.get(k) { r = r.with(&k.to_ascii_lowercase().replace('-', "_"), v.clone()); }
                }
                r.people = std::mem::take(&mut people);
                r.url = m.get("URL").and_then(|v| v.as_str()).map(String::from);
                out.push(r);
            }
            ("END", _) if cur.is_some() && depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            (n, _) => if let Some(m) = cur.as_mut() {
                match n {
                    "DTSTART" | "DTEND" => if let Some((t, all)) = ics_time(&val, &ps) {
                        m.insert(if n == "DTSTART" { "start".into() } else { "end".into() }, json!(t.to_rfc3339()));
                        if all { m.insert("all_day".into(), json!(true)); }
                    },
                    "RECURRENCE-ID" => { m.insert(n.into(), json!(ics_time(&val, &ps).map(|t| t.0.to_rfc3339()).unwrap_or(val.clone()))); }
                    "ATTENDEE" => people.push(param(&ps, "CN").map(String::from).unwrap_or_else(|| val.trim_start_matches("mailto:").to_string())),
                    "ORGANIZER" => { m.insert(n.into(), json!(param(&ps, "CN").map(String::from).unwrap_or_else(|| val.trim_start_matches("mailto:").to_string()))); }
                    "UID" | "SUMMARY" | "DESCRIPTION" | "LOCATION" | "RRULE" | "STATUS" | "URL" => { m.insert(n.into(), json!(unescape_ics(&val))); }
                    _ => {}
                }
            },
        }
    }
    out
}

fn qp_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'=' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) { out.push(v); i += 3; continue; }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Contacts of a `.vcf` file.
pub fn vcf(s: &str, src: &str) -> Vec<Record> {
    let mut out = Vec::new();
    let mut m: Option<Map<String, Value>> = None;
    // vCard 2.1 quoted-printable soft line breaks: a line ending in '=' continues
    let mut lines: Vec<String> = Vec::new();
    let mut qp_open = false;
    for l in s.lines() {
        if qp_open { let last = lines.last_mut().unwrap(); last.pop(); last.push_str(l); }
        else { lines.push(l.to_string()); }
        let last = lines.last().unwrap();
        qp_open = last.to_ascii_uppercase().contains("QUOTED-PRINTABLE") && last.ends_with('=');
    }
    for l in unfold(&lines.join("\n")) {
        let Some((name, ps, val)) = prop(&l) else { continue };
        let val = if param(&ps, "ENCODING").is_some_and(|e| e.eq_ignore_ascii_case("QUOTED-PRINTABLE")) { qp_decode(&val) } else { unescape_ics(&val) };
        match name.as_str() {
            "BEGIN" if val.eq_ignore_ascii_case("VCARD") => m = Some(Map::new()),
            "END" if val.eq_ignore_ascii_case("VCARD") => {
                let Some(c) = m.take() else { continue };
                let fname = c.get("FN").and_then(|v| v.as_str()).map(String::from).or_else(|| {
                    c.get("N").and_then(|v| v.as_str()).map(|n| { let p: Vec<&str> = n.split(';').collect(); format!("{} {}", p.get(1).unwrap_or(&""), p.first().unwrap_or(&"")).trim().to_string() })
                }).unwrap_or_default();
                let key = c.get("UID").and_then(|v| v.as_str()).map(String::from)
                    .unwrap_or_else(|| blake3::hash(format!("{fname}|{:?}|{:?}", c.get("EMAIL"), c.get("TEL")).as_bytes()).to_hex()[..20].to_string());
                let mut r = Record::new(format!("vcard:{key}"), "contact").titled(fname.clone()).from(src);
                if !fname.is_empty() { r.people = vec![fname]; }
                for (k, v) in c { if k != "FN" && k != "UID" { r = r.with(&k.to_ascii_lowercase(), v); } }
                out.push(r);
            }
            "EMAIL" | "TEL" | "ADR" | "URL" | "X-SOCIALPROFILE" | "IMPP" => if let Some(c) = m.as_mut() {
                let e = c.entry(name).or_insert(json!([]));
                if let Some(a) = e.as_array_mut() { a.push(json!(val.trim())); }
            },
            "FN" | "N" | "ORG" | "TITLE" | "BDAY" | "NOTE" | "UID" | "NICKNAME" => if let Some(c) = m.as_mut() { c.insert(name, json!(val.trim())); },
            _ => {}
        }
    }
    out
}

/// CSV rows as JSON objects keyed by the header.
pub fn csv_rows(bytes: &[u8]) -> Vec<Map<String, Value>> {
    let mut rd = csv::ReaderBuilder::new().flexible(true).from_reader(bytes);
    let headers: Vec<String> = match rd.headers() { Ok(h) => h.iter().map(|x| x.trim().trim_start_matches('\u{feff}').to_string()).collect(), Err(_) => return vec![] };
    rd.records().filter_map(|r| r.ok()).map(|r| {
        headers.iter().zip(r.iter()).filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k.clone(), json!(v))).collect()
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar() {
        let s = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:e1@x\r\nDTSTART;TZID=America/Toronto:20240105T100000\r\nDTEND;TZID=America/Toronto:20240105T110000\r\nSUMMARY:Dentist\\, early\r\nDESCRIPTION:bring\\nforms\r\nATTENDEE;CN=Pat Lee:mailto:pat@example.com\r\nBEGIN:VALARM\r\nDESCRIPTION:alarm\r\nEND:VALARM\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:e2\r\nDTSTART;VALUE=DATE:20240106\r\nSUMMARY:Holiday that has a long\r\n  name\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let r = ics(s, "main", "x.ics");
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].title, "Dentist, early");
        assert_eq!(r[0].text, "bring\nforms");
        assert_eq!(r[0].time.unwrap().to_rfc3339(), "2024-01-05T15:00:00+00:00");
        assert_eq!(r[0].people, vec!["Pat Lee"]);
        assert_eq!(r[1].title, "Holiday that has a long name");
        assert_eq!(r[1].extra["all_day"], true);
    }

    #[test]
    fn contacts() {
        let s = "BEGIN:VCARD\nVERSION:3.0\nFN:Sam Doe\nN:Doe;Sam;;;\nitem1.EMAIL;type=INTERNET:sam@example.com\nTEL;TYPE=CELL:+1 555 0100\nEND:VCARD\nBEGIN:VCARD\nVERSION:2.1\nN;ENCODING=QUOTED-PRINTABLE:=4A=C3=BC;Ana\nEND:VCARD\n";
        let r = vcf(s, "c.vcf");
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].title, "Sam Doe");
        assert_eq!(r[0].extra["email"][0], "sam@example.com");
        assert_eq!(r[1].title, "Ana Jü");
        assert_eq!(vcf(s, "c.vcf")[0].id, r[0].id);
    }
}
