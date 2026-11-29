//! WhatsApp "Export chat" files (iOS `_chat.txt` in a zip, Android `WhatsApp Chat with X.txt`).
//! One doc per chat per month: `<origin>/whatsapp/<YYYY>/<date> <chat> YYYY-MM ~<id>.md`.
//! Times in an export carry no zone; they are read as this machine's local time.
use crate::tree::Tree;
use crate::{ConnError, Connector, Layout, Pass, Record, Turn};
use chrono::{DateTime, Local, NaiveDate, TimeZone, Utc};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub struct WhatsApp { pub name: String, pub paths: Vec<PathBuf>, pub origin: String }

pub struct Msg { pub time: Option<DateTime<Utc>>, pub who: Option<String>, pub text: String }

/// The chat's name from an export's file name.
pub fn chat_name(file: &str) -> String {
    let base = file.rsplit('/').next().unwrap_or(file);
    let stem = base.trim_end_matches(".zip").trim_end_matches(".txt");
    for p in ["WhatsApp Chat with ", "WhatsApp Chat - ", "WhatsApp Chat "] {
        if let Some(s) = stem.strip_prefix(p) { return s.trim().to_string(); }
    }
    stem.trim_start_matches('_').to_string()
}

struct Head { a: u32, b: u32, y: i32, h: u32, mi: u32, s: u32, who: Option<String>, text: String }

fn head(line: &str) -> Option<Head> {
    let l = line.trim_start_matches(['\u{200e}', '\u{200f}', '\u{feff}']).replace(['\u{202f}', '\u{a0}'], " ");
    let (stamp, rest) = if let Some(r) = l.strip_prefix('[') {
        let (s, rest) = r.split_once(']')?;
        (s.to_string(), rest.trim_start().to_string())
    } else {
        let (s, rest) = l.split_once(" - ")?;
        (s.to_string(), rest.to_string())
    };
    let (date, time) = stamp.split_once(',').or_else(|| stamp.split_once(' '))?;
    let d: Vec<&str> = date.trim().split(['/', '.', '-']).collect();
    if d.len() != 3 { return None; }
    let (a, b, mut y) = (d[0].parse().ok()?, d[1].parse().ok()?, d[2].parse::<i32>().ok()?);
    if y < 100 { y += 2000; }
    let time = time.trim().to_ascii_lowercase();
    let pm = time.ends_with("pm") || time.ends_with("p.m.");
    let am = time.ends_with("am") || time.ends_with("a.m.");
    let hms: Vec<u32> = time.trim_end_matches(|c: char| c.is_alphabetic() || c == '.' || c == ' ').split(':').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
    if hms.len() < 2 { return None; }
    let mut h = hms[0];
    if pm && h < 12 { h += 12; }
    if am && h == 12 { h = 0; }
    let rest = rest.trim_start_matches('\u{200e}');
    let (who, text) = match rest.split_once(": ") {
        Some((w, t)) if !w.is_empty() && w.len() < 80 => (Some(w.trim_start_matches('\u{200e}').to_string()), t.to_string()),
        _ => (None, rest.to_string()),
    };
    Some(Head { a, b, y, h, mi: hms[1], s: hms.get(2).copied().unwrap_or(0), who, text })
}

/// Parse a whole export. Day/month order is read from the data (a first field above 12
/// means day first; a second field above 12 means month first; else day first).
pub fn parse(s: &str) -> Vec<Msg> {
    let mut heads: Vec<(Option<Head>, String)> = Vec::new();
    for line in s.lines() {
        match head(line) {
            Some(h) => heads.push((Some(h), String::new())),
            None => match heads.last_mut() {
                Some((Some(h), _)) => { h.text.push('\n'); h.text.push_str(line); }
                _ => heads.push((None, line.to_string())),
            },
        }
    }
    let hs = || heads.iter().filter_map(|(h, _)| h.as_ref());
    let day_first = !hs().any(|h| h.b > 12) || hs().any(|h| h.a > 12);
    heads.into_iter().filter_map(|(h, orphan)| match h {
        Some(h) => {
            let (d, m) = if day_first { (h.a, h.b) } else { (h.b, h.a) };
            let t = NaiveDate::from_ymd_opt(h.y, m, d).and_then(|n| n.and_hms_opt(h.h, h.mi, h.s))
                .and_then(|n| Local.from_local_datetime(&n).earliest()).map(|t| t.with_timezone(&Utc));
            Some(Msg { time: t, who: h.who, text: h.text })
        }
        None if !orphan.trim().is_empty() => Some(Msg { time: None, who: None, text: orphan }),
        None => None,
    }).collect()
}

/// Records for one chat: one per month.
pub fn records(chat: &str, msgs: &[Msg], src: &str) -> Vec<Record> {
    let mut months: BTreeMap<String, Vec<&Msg>> = BTreeMap::new();
    for m in msgs { months.entry(m.time.map(|t| t.format("%Y-%m").to_string()).unwrap_or_default()).or_default().push(m); }
    months.into_iter().map(|(month, ms)| {
        let mut people: Vec<String> = ms.iter().filter_map(|m| m.who.clone()).collect();
        people.sort();
        people.dedup();
        let turns: Vec<Turn> = ms.iter().map(|m| Turn { who: m.who.clone().unwrap_or_else(|| "·".into()), time: m.time, text: m.text.clone() }).collect();
        let mut r = Record::new(format!("whatsapp:{chat}:{month}"), "chat").at(ms.iter().find_map(|m| m.time))
            .titled(format!("{chat} {month}").trim().to_string()).body(crate::render_turns(&turns)).from(src)
            .with("chat", chat).with("messages", ms.len());
        r.updated = ms.iter().rev().find_map(|m| m.time);
        r.people = people;
        r
    }).collect()
}

impl Connector for WhatsApp {
    fn name(&self) -> String { self.name.clone() }
    fn origin(&self) -> String { self.origin.clone() }
    fn run(&self, p: &mut Pass) -> Result<(), ConnError> {
        for path in &self.paths {
            if !path.exists() { return Err(ConnError::Fatal(format!("{} not found", path.display()))); }
            let mut inputs: Vec<(Option<Tree>, PathBuf)> = Vec::new();
            if path.is_file() && path.extension().is_some_and(|e| e == "txt") { inputs.push((None, path.clone())); }
            else if path.is_dir() {
                for e in walkdir::WalkDir::new(path).max_depth(3).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()) {
                    let n = e.file_name().to_string_lossy();
                    if n.ends_with(".zip") && n.contains("WhatsApp") { if let Ok(t) = Tree::open(e.path()) { inputs.push((Some(t), e.path().into())); } }
                    else if n.ends_with(".txt") && (n.contains("WhatsApp") || n == "_chat.txt") { inputs.push((None, e.path().into())); }
                }
            } else { inputs.push((Some(Tree::open(path).map_err(|e| ConnError::Fatal(format!("{e:#}")))?), path.clone())); }
            for (tree, file) in inputs {
                let key = file.to_string_lossy().to_string();
                if !p.changed(&key, &file) { continue; }
                let (text, chat) = match &tree {
                    None => {
                        let chat = if file.file_name().is_some_and(|n| n == "_chat.txt") { file.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default() } else { file.file_name().unwrap_or_default().to_string_lossy().to_string() };
                        (String::from_utf8_lossy(&std::fs::read(&file)?).into_owned(), chat_name(&chat))
                    }
                    Some(t) => {
                        let Some(e) = t.files()?.into_iter().find(|e| e.rel.ends_with(".txt")) else { p.unknown(); continue };
                        (t.read_string(&e.rel)?, chat_name(&file.to_string_lossy()))
                    }
                };
                let msgs = parse(&text);
                if msgs.is_empty() { p.unknown(); continue; }
                for r in records(&chat, &msgs, &key) { p.put("whatsapp", Layout::Doc, r)?; }
                p.done(&key, &file)?;
            }
        }
        Ok(())
    }
}
