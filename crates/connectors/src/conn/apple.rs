//! Apple exports (privacy.apple.com "Get a copy of your data", iCloud Notes/Contacts exports,
//! iPhone Health "Export All Health Data"): notes, contacts, calendars, photo details, health.
//! Read in place from folders or zips; nested zips (Contacts) are opened in memory.
use super::formats;
use crate::text;
use crate::tree::Entry;
use crate::{ConnError, Connector, Layout, Pass, Record};
use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;

pub struct Apple { pub name: String, pub paths: Vec<PathBuf>, pub origin: String }

fn base(rel: &str) -> &str { rel.rsplit('/').next().unwrap_or(rel) }

/// `MM-DD-YYYY HH:MM:SS` (Notes Details.csv), taken as UTC.
fn notes_date(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::NaiveDateTime::parse_from_str(s.trim(), "%m-%d-%Y %H:%M:%S").ok().map(|n| n.and_utc())
}

/// A health export date: `2024-01-01 08:00:00 -0500`.
fn health_date(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S %z").ok().map(|t| t.with_timezone(&chrono::Utc))
}

impl Connector for Apple {
    fn name(&self) -> String { self.name.clone() }
    fn origin(&self) -> String { self.origin.clone() }
    fn run(&self, p: &mut Pass) -> Result<(), ConnError> {
        for t in crate::tree::open_all(&self.paths).map_err(|e| ConnError::Fatal(format!("{e:#}")))? {
            let files = t.files()?;
            // Notes Details.csv: title → (created, modified, pinned, deleted)
            let mut details: HashMap<String, serde_json::Map<String, serde_json::Value>> = HashMap::new();
            for e in files.iter().filter(|e| base(&e.rel) == "Notes Details.csv") {
                for row in formats::csv_rows(&t.read(&e.rel)?) {
                    if let Some(title) = row.get("Title").and_then(|v| v.as_str()) { details.entry(title.to_string()).or_insert(row.clone()); }
                }
            }
            let dirs: HashMap<String, Vec<&Entry>> = files.iter().fold(HashMap::new(), |mut m, e| {
                m.entry(e.rel.rsplit_once('/').map(|x| x.0).unwrap_or("").to_string()).or_default().push(e); m
            });
            for e in &files {
                let b = base(&e.rel);
                let (key, fp) = t.key(&e.rel);
                let is_note = b.ends_with(".txt") && e.rel.split('/').any(|c| c == "Notes" || c == "Recently Deleted");
                let lower = b.to_ascii_lowercase();
                let kind = if is_note { "note" } else if lower.ends_with(".vcf") { "vcf" } else if lower.ends_with(".ics") { "ics" }
                    else if lower.starts_with("photo details") && lower.ends_with(".csv") { "photos" }
                    else if b == "export.xml" { "health" } else if lower.ends_with(".zip") && lower.contains("contact") { "zip" } else { "" };
                if kind.is_empty() { continue; }
                if !p.changed(&key, &fp) { continue; }
                let src = t.source(&e.rel);
                let res = (|| -> Result<(), ConnError> {
                match kind {
                    "note" => {
                        let body = t.read_string(&e.rel)?;
                        let title = b.trim_end_matches(".txt").to_string();
                        let d = details.get(&title);
                        let get = |k: &str| d.and_then(|m| m.get(k)).and_then(|v| v.as_str()).and_then(notes_date);
                        let folder = e.rel.rsplit_once('/').map(|x| x.0).unwrap_or("");
                        let attachments: Vec<String> = dirs.get(folder).into_iter().flatten().filter(|x| x.rel != e.rel).map(|x| base(&x.rel).to_string()).collect();
                        let mut r = Record::new(format!("apple-note:{}", e.rel), "note").at(get("Created On")).titled(title.clone()).body(body).from(&src);
                        r.updated = get("Modified On");
                        if !attachments.is_empty() { r = r.with("attachments", attachments); }
                        if e.rel.contains("Recently Deleted") { r = r.with("deleted", true); }
                        if let Some(m) = d { if m.get("Pinned").and_then(|v| v.as_str()) == Some("Yes") { r = r.with("pinned", true); } }
                        p.put("notes", Layout::Doc, r)?;
                    }
                    "vcf" => for r in formats::vcf(&t.read_string(&e.rel)?, &src) { p.put("contacts", Layout::Month, r)?; },
                    "ics" => for r in formats::ics(&t.read_string(&e.rel)?, b.trim_end_matches(".ics"), &src) { p.put("calendar", Layout::Month, r)?; },
                    "photos" => for row in formats::csv_rows(&t.read(&e.rel)?) {
                        let name = row.get("imgName").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let sum = row.get("fileChecksum").and_then(|v| v.as_str()).unwrap_or(&name).to_string();
                        if sum.is_empty() { continue; }
                        let tm = row.get("originalCreationDate").and_then(|v| v.as_str()).and_then(text::loose_date);
                        let mut r = Record::new(format!("icloud-photo:{sum}"), "photo").at(tm).titled(name).from(&src);
                        r.extra = serde_json::Value::Object(row);
                        p.put("photos", Layout::Month, r)?;
                    },
                    "zip" => {
                        let bytes = t.read(&e.rel)?;
                        nested_vcf(&bytes, &src, p)?;
                    }
                    "health" => t.with_reader(&e.rel, |r| health(r, &src, p).map_err(|e| anyhow::anyhow!("{e}")))?,
                    _ => {}
                }
                Ok(())
                })();
                match res {
                    Ok(()) => p.done(&key, &fp)?,
                    Err(e @ (ConnError::Fatal(_) | ConnError::SchemaDrift(_))) => p.skip_input(&e),
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }
}

/// `.vcf` files inside a zip inside the export (iCloud Contacts does this), any depth up to 3.
fn nested_vcf(bytes: &[u8], src: &str, p: &mut Pass) -> Result<(), ConnError> {
    fn go(bytes: &[u8], src: &str, p: &mut Pass, depth: u32) -> Result<(), ConnError> {
        let Ok(mut z) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) else { p.unknown(); return Ok(()) };
        for i in 0..z.len() {
            let mut f = z.by_index(i).map_err(|e| ConnError::SchemaDrift(e.to_string()))?;
            let name = f.name().to_string();
            let mut b = Vec::new();
            if name.to_ascii_lowercase().ends_with(".vcf") {
                f.read_to_end(&mut b)?;
                for r in formats::vcf(&String::from_utf8_lossy(&b), &format!("{src}#{name}")) { p.put("contacts", Layout::Month, r)?; }
            } else if name.to_ascii_lowercase().ends_with(".zip") && depth < 3 {
                f.read_to_end(&mut b)?;
                drop(f);
                go(&b, &format!("{src}#{name}"), p, depth + 1)?;
            }
        }
        Ok(())
    }
    go(bytes, src, p, 0)
}

/// Apple Health `export.xml`, streamed: every `<Record>` and `<Workout>` → the `health` stream.
fn health(r: &mut dyn Read, src: &str, p: &mut Pass) -> Result<(), ConnError> {
    use quick_xml::events::Event;
    let mut rd = quick_xml::Reader::from_reader(std::io::BufReader::new(r));
    let mut buf = Vec::new();
    loop {
        match rd.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let tag = e.name().0.as_bytes().to_vec();
                if tag == b"Record" || tag == b"Workout" {
                    let mut m = serde_json::Map::new();
                    for a in e.attributes().flatten() {
                        let k = a.key.0.to_string();
                        #[allow(deprecated)]
                        let v = a.unescape_value().map(|v| v.to_string()).unwrap_or_default();
                        m.insert(k, v.into());
                    }
                    let s = |k: &str| m.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let ty = if tag == b"Workout" { s("workoutActivityType") } else { s("type") };
                    let kind = ty.trim_start_matches("HKQuantityTypeIdentifier").trim_start_matches("HKCategoryTypeIdentifier").trim_start_matches("HKWorkoutActivityType").to_string();
                    let id = blake3::hash(format!("{ty}|{}|{}|{}|{}", s("startDate"), s("endDate"), s("sourceName"), s("value")).as_bytes()).to_hex()[..24].to_string();
                    let mut rec = Record::new(format!("health:{id}"), if tag == b"Workout" { "workout" } else { "measure" }).at(health_date(&s("startDate"))).titled(kind).from(src);
                    rec.extra = serde_json::Value::Object(m);
                    p.put("health", Layout::Month, rec)?;
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(ConnError::SchemaDrift(format!("health xml: {e}"))),
            _ => {}
        }
        buf.clear();
    }
    Ok(())
}
