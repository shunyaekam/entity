//! Google Takeout (one account): every product that carries the owner's life in a readable
//! form. Folders or zips (split `takeout-…-001.zip` parts too), read in place.
//!
//! Mail (mbox: headers + first text), Calendar (ics), Contacts (vcf), Chrome (history,
//! bookmarks, reading list), Keep, My Activity (every product, HTML or JSON; Gemini Apps as
//! one conversation doc per day), YouTube (watch + search history, CSVs), Saved / Maps
//! (saved places, lists), Timeline (semantic history and the on-device export), Google
//! Photos (sidecar JSON), Google Chat, Gemini in Workspace. Media and Drive files are not
//! re-written: the store indexes them where they are.
use super::formats;
use crate::text::{self, clip, html_text, hrefs};
use crate::tree::Tree;
use crate::{ConnError, Connector, Layout, Pass, Record, Turn};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, Read};
use std::path::PathBuf;

pub struct Takeout { pub name: String, pub paths: Vec<PathBuf>, pub origin: String }

/// (product, path inside the product), dropping a leading `Takeout/`.
fn split(rel: &str) -> (String, String) {
    let r = rel.strip_prefix("Takeout/").unwrap_or(rel);
    match r.split_once('/') { Some((a, b)) => (a.to_string(), b.to_string()), None => (String::new(), r.to_string()) }
}

/// Is this folder or zip a Takeout? (has `Takeout/` or a known product folder at the top)
pub fn detect(p: &std::path::Path) -> bool {
    let Ok(ts) = crate::tree::open_all(&[p.to_path_buf()]) else { return false };
    ts.iter().any(|t| {
        if let Tree::Dir(d) = t {
            return ["Takeout", "My Activity", "Mail", "Chrome", "Keep", "YouTube and YouTube Music", "Google Photos"].iter().any(|x| d.join(x).is_dir())
                || d.join("archive_browser.html").exists();
        }
        t.files().map(|f| f.iter().take(50).any(|e| e.rel.starts_with("Takeout/"))).unwrap_or(false)
    })
}

impl Connector for Takeout {
    fn name(&self) -> String { self.name.clone() }
    fn origin(&self) -> String { self.origin.clone() }
    fn run(&self, p: &mut Pass) -> Result<(), ConnError> {
        for path in &self.paths { if !path.exists() { return Err(ConnError::Fatal(format!("{} not found", path.display()))); } }
        for t in crate::tree::open_all(&self.paths).map_err(|e| ConnError::Fatal(format!("{e:#}")))? {
            for e in t.files()? {
                let (product, inner) = split(&e.rel);
                let base = inner.rsplit('/').next().unwrap_or("").to_string();
                let lower = base.to_ascii_lowercase();
                let ext = lower.rsplit('.').next().unwrap_or("").to_string();
                let handled = match product.as_str() {
                    "Mail" => ext == "mbox",
                    "Calendar" => ext == "ics",
                    "Contacts" => ext == "vcf",
                    "Chrome" => matches!(base.as_str(), "History.json" | "Bookmarks.html" | "Reading List.html"),
                    "Keep" => ext == "json",
                    "My Activity" => ext == "html" || ext == "json",
                    "YouTube and YouTube Music" | "YouTube" => (inner.starts_with("history/") && (ext == "html" || ext == "json")) || ext == "csv",
                    "Saved" => ext == "csv",
                    "Maps" | "Maps (your places)" => ext == "csv" || base == "Saved Places.json",
                    "Timeline" | "Location History" | "Location History (Timeline)" => ext == "json" && base != "Settings.json",
                    "Google Photos" => ext == "json" && !matches!(base.as_str(), "metadata.json" | "shared_album_comments.json" | "print-subscriptions.json" | "user-generated-memory-titles.json"),
                    "Google Chat" => base == "messages.json",
                    "Gemini in Workspace" => ext == "txt",
                    _ => false,
                };
                if !handled {
                    // user files (Drive, Classroom) are indexed by the store as they are; HTML twins
                    // of parsed JSON (Keep) and settings files carry nothing of a life
                    let noise = matches!(product.as_str(), "Drive" | "Classroom" | "Assignments") || (product == "Keep" && ext == "html")
                        || base.ends_with("Settings.json") || matches!(base.as_str(), "group_info.json" | "user_info.json" | "archive_browser.html");
                    if matches!(ext.as_str(), "json" | "html" | "csv" | "mbox" | "ics" | "vcf") && !product.is_empty() && !noise {
                        p.unknown();
                        *p.counts.streams.entry(format!("(not parsed) {product}")).or_default() += 1;
                    }
                    continue;
                }
                let (key, fp) = t.key(&e.rel);
                if !p.changed(&key, &fp) { continue; }
                let src = t.source(&e.rel);
                let r = (|| -> Result<(), ConnError> { match product.as_str() {
                    "Mail" => t.with_reader(&e.rel, |r| mbox(r, &src, p).map_err(|e| anyhow::anyhow!("{e}"))).map_err(ConnError::from),
                    "Calendar" => put_all(p, "calendar", formats::ics(&t.read_string(&e.rel)?, base.trim_end_matches(".ics"), &src)),
                    "Contacts" => put_all(p, "contacts", formats::vcf(&t.read_string(&e.rel)?, &src)),
                    "Chrome" => chrome(p, &base, &t.read_string(&e.rel)?, &src),
                    "Keep" => keep(p, &t.read(&e.rel)?, &src),
                    "My Activity" => activity(p, &inner, &t.read_string(&e.rel)?, &src),
                    "YouTube and YouTube Music" | "YouTube" if inner.starts_with("history/") => activity(p, &inner, &t.read_string(&e.rel)?, &src),
                    "YouTube and YouTube Music" | "YouTube" => csv_stream(p, &format!("youtube-{}", text::slug(base.trim_end_matches(".csv"), 40)), &t.read(&e.rel)?, &src),
                    "Saved" => csv_stream(p, &format!("saved-{}", text::slug(base.trim_end_matches(".csv"), 40)), &t.read(&e.rel)?, &src),
                    "Maps" | "Maps (your places)" if base == "Saved Places.json" => saved_places(p, &t.read(&e.rel)?, &src),
                    "Maps" | "Maps (your places)" => csv_stream(p, &format!("maps-{}", text::slug(base.trim_end_matches(".csv"), 40)), &t.read(&e.rel)?, &src),
                    "Timeline" | "Location History" | "Location History (Timeline)" => timeline(p, &t.read(&e.rel)?, &src),
                    "Google Photos" => photo_sidecar(p, &t.read(&e.rel)?, &src),
                    "Google Chat" => {
                        let dir = e.rel.rsplit_once('/').map(|x| x.0).unwrap_or("");
                        let info = t.read(&format!("{dir}/group_info.json")).ok();
                        google_chat(p, &t.read(&e.rel)?, info.as_deref(), dir.rsplit('/').next().unwrap_or(""), &src)
                    }
                    "Gemini in Workspace" => {
                        let s = t.read_string(&e.rel)?;
                        let r = Record::new(format!("gemini-workspace:{inner}"), "conversation").titled(clip(s.lines().find(|l| !l.trim().is_empty()).unwrap_or(""), 100).to_string()).body(s).from(&src)
                            .at(base.trim_start_matches("conversation_").trim_end_matches(".txt").parse::<i64>().ok().and_then(|s| chrono::DateTime::from_timestamp(s, 0)));
                        p.put("gemini-workspace", Layout::Doc, r)
                    }
                    _ => Ok(()),
                } })();
                match r {
                    Ok(()) => p.done(&key, &fp)?,
                    Err(e @ (ConnError::SchemaDrift(_) | ConnError::Fatal(_))) => p.skip_input(&e),
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }
}

fn put_all(p: &mut Pass, stream: &str, rs: Vec<Record>) -> Result<(), ConnError> {
    for r in rs { p.put(stream, Layout::Month, r)?; }
    Ok(())
}

fn json_of(b: &[u8], what: &str) -> Result<Value, ConnError> {
    let b = b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(b);
    serde_json::from_slice(b).map_err(|e| ConnError::SchemaDrift(format!("{what}: {e}")))
}

// ── Mail ──

/// Stream an mbox: one record per message with its headers and the first 2,000 chars of text.
/// `source` is `file#<byte offset>` of the message's `From ` line.
pub fn mbox(r: &mut dyn Read, src: &str, p: &mut Pass) -> Result<(), ConnError> {
    const KEEP: usize = 512 * 1024;
    let mut rd = std::io::BufReader::with_capacity(1 << 20, r);
    let mut line = Vec::new();
    let (mut off, mut start) = (0u64, None::<u64>);
    let mut msg: Vec<u8> = Vec::new();
    let mut prev_blank = true;
    let flush = |start: Option<u64>, msg: &mut Vec<u8>, p: &mut Pass| -> Result<(), ConnError> {
        if let Some(s) = start { if let Some(r) = mail_record(msg, &format!("{src}#{s}")) { p.put("mail", Layout::Month, r)?; } }
        msg.clear();
        Ok(())
    };
    loop {
        line.clear();
        let n = rd.read_until(b'\n', &mut line)?;
        if n == 0 { break; }
        if prev_blank && line.starts_with(b"From ") {
            flush(start, &mut msg, p)?;
            start = Some(off);
        } else if start.is_some() && msg.len() < KEEP {
            msg.extend_from_slice(&line);
        }
        prev_blank = line == b"\n" || line == b"\r\n";
        off += n as u64;
    }
    flush(start, &mut msg, p)
}

fn mail_record(raw: &[u8], src: &str) -> Option<Record> {
    use mail_parser::MimeHeaders;
    let m = mail_parser::MessageParser::default().parse(raw)?;
    let addrs = |a: Option<&mail_parser::Address>| -> Vec<String> {
        a.map(|a| a.iter().map(|x| match (x.name(), x.address()) { (Some(n), Some(e)) => format!("{n} <{e}>"), (None, Some(e)) => e.to_string(), (Some(n), None) => n.to_string(), _ => String::new() }).filter(|s| !s.is_empty()).collect()).unwrap_or_default()
    };
    let from = addrs(m.from());
    let to = addrs(m.to());
    let cc = addrs(m.cc());
    let id = m.message_id().map(|s| format!("mail:{s}")).unwrap_or_else(|| format!("mail:{}", blake3::hash(&raw[..raw.len().min(4096)]).to_hex()));
    let time = m.date().and_then(|d| chrono::DateTime::from_timestamp(d.to_timestamp(), 0));
    let body = m.body_text(0).map(|b| b.to_string()).or_else(|| m.body_html(0).map(|h| html_text(&h))).unwrap_or_default();
    let mut r = Record::new(id, "mail").at(time).titled(m.subject().unwrap_or("").to_string()).body(clip(body.trim(), 2000).to_string()).from(src)
        .with("from", from.clone()).with("to", to.clone());
    if !cc.is_empty() { r = r.with("cc", cc.clone()); }
    let header = |k: &str| m.header_raw(k).map(|s| s.trim().to_string());
    if let Some(l) = header("X-Gmail-Labels") { r = r.with("labels", l.split(',').map(|s| s.trim().to_string()).collect::<Vec<_>>()); }
    if let Some(t) = header("X-GM-THRID") { r = r.with("thread", t); }
    let atts: Vec<String> = m.attachments().filter_map(|a| a.attachment_name().map(String::from)).collect();
    if !atts.is_empty() { r = r.with("attachments", atts); }
    r.people = from.into_iter().chain(to).chain(cc).collect();
    Some(r)
}

// ── Chrome ──

fn chrome(p: &mut Pass, base: &str, s: &str, src: &str) -> Result<(), ConnError> {
    if base == "History.json" {
        let v = json_of(s.as_bytes(), "Chrome History.json")?;
        for h in v["Browser History"].as_array().into_iter().flatten() {
            let Some(us) = h["time_usec"].as_i64() else { continue };
            let url = h["url"].as_str().unwrap_or("").to_string();
            let mut r = Record::new(format!("chrome:{us}:{}", &blake3::hash(url.as_bytes()).to_hex()[..12]), "visit").at(text::unix_micros(us))
                .titled(h["title"].as_str().unwrap_or("").to_string()).from(src);
            if let Some(t) = h["page_transition"].as_str() { r = r.with("transition", t.to_ascii_lowercase()); }
            r.url = Some(url);
            p.put("chrome-visits", Layout::Month, r)?;
        }
        return Ok(());
    }
    // Netscape bookmark file: <H3>folder</H3> … <DL> … <A HREF="" ADD_DATE="">title</A> … </DL>
    let (stream, kind) = if base.starts_with("Reading") { ("chrome-reading-list", "reading") } else { ("chrome-bookmarks", "bookmark") };
    let mut folders: Vec<String> = Vec::new();
    let mut pending: Option<String> = None;
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        rest = &rest[i..];
        let up = rest.get(..4).unwrap_or("").to_ascii_uppercase();
        if up.starts_with("<H3") {
            let close = rest.find('>').unwrap_or(0);
            let end = rest.to_ascii_uppercase().find("</H3>").unwrap_or(rest.len());
            pending = Some(html_text(&rest[close + 1..end.max(close + 1)]));
        } else if up.starts_with("<DL") {
            folders.push(pending.take().unwrap_or_default());
        } else if up.starts_with("</DL") {
            folders.pop();
        } else if up.starts_with("<A ") {
            let close = rest.find('>').unwrap_or(0);
            let tag = &rest[..close];
            let end = rest.to_ascii_uppercase().find("</A>").unwrap_or(rest.len());
            let title = html_text(&rest[close + 1..end.max(close + 1)]);
            let attr = |k: &str| tag.to_ascii_uppercase().find(&format!("{k}=\"")).map(|j| { let v = &tag[j + k.len() + 2..]; text::unescape(&v[..v.find('"').unwrap_or(v.len())]) });
            let url = attr("HREF").unwrap_or_default();
            let t = attr("ADD_DATE").and_then(|d| d.parse::<i64>().ok()).and_then(|d| if d > 100_000_000_000 { text::unix_micros(d) } else { chrono::DateTime::from_timestamp(d, 0) });
            let folder = folders.iter().filter(|f| !f.is_empty()).cloned().collect::<Vec<_>>().join("/");
            let mut r = Record::new(format!("{stream}:{}", blake3::hash(format!("{folder}|{url}").as_bytes()).to_hex()[..20].to_string()), kind).at(t).titled(title).from(src).with("folder", folder);
            r.url = Some(url);
            p.put(stream, Layout::Month, r)?;
        }
        rest = &rest[1..];
    }
    Ok(())
}

// ── Keep ──

fn keep(p: &mut Pass, b: &[u8], src: &str) -> Result<(), ConnError> {
    let v = json_of(b, "Keep note")?;
    if v.get("textContent").is_none() && v.get("listContent").is_none() && v.get("title").is_none() { p.unknown(); return Ok(()); }
    let mut body = v["textContent"].as_str().unwrap_or("").to_string();
    for item in v["listContent"].as_array().into_iter().flatten() {
        body.push_str(&format!("\n- [{}] {}", if item["isChecked"] == true { "x" } else { " " }, item["text"].as_str().unwrap_or("")));
    }
    for a in v["annotations"].as_array().into_iter().flatten() {
        if let Some(u) = a["url"].as_str() { body.push_str(&format!("\n\n<{u}> {}", a["title"].as_str().unwrap_or(""))); }
    }
    let created = v["createdTimestampUsec"].as_i64().and_then(text::unix_micros);
    let edited = v["userEditedTimestampUsec"].as_i64().and_then(text::unix_micros);
    let file = src.rsplit(['/', '#']).next().unwrap_or(src);
    let mut r = Record::new(format!("keep:{file}"), "note").at(created.or(edited)).titled(v["title"].as_str().unwrap_or("").to_string()).body(body.trim().to_string()).from(src);
    r.updated = edited;
    for k in ["isTrashed", "isArchived", "isPinned", "color"] { if let Some(x) = v.get(k).filter(|x| !x.is_null() && **x != false) { r = r.with(k, x.clone()); } }
    if let Some(l) = v["labels"].as_array() { r = r.with("labels", l.iter().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>()); }
    if let Some(a) = v["attachments"].as_array() { r = r.with("attachments", a.iter().filter_map(|x| x["filePath"].as_str()).collect::<Vec<_>>()); }
    p.put("keep", Layout::Doc, r)
}

// ── My Activity (and YouTube history, same format) ──

/// One activity: header (product), the lines before the date (what happened, with links),
/// the date, and whatever follows (Gemini's reply).
pub struct Activity { pub product: String, pub title: String, pub detail: String, pub url: Option<String>, pub links: Vec<String>, pub time: Option<chrono::DateTime<chrono::Utc>>, pub after: String, pub caption: String }

pub fn parse_activity_html(s: &str) -> Vec<Activity> {
    let mut out = Vec::new();
    for cell in s.split("<div class=\"outer-cell").skip(1) {
        let product = cell.split_once("mdl-typography--title\">").map(|x| html_text(x.1.split("</p>").next().unwrap_or(""))).unwrap_or_default();
        let Some((_, body)) = cell.split_once("mdl-typography--body-1\">") else { continue };
        let (body, rest) = body.split_once("</div><div class=\"content-cell").unwrap_or((body, ""));
        let caption = rest.split_once("mdl-typography--caption\">").map(|x| html_text(x.1.split("</div>").next().unwrap_or(""))).unwrap_or_default();
        let parts: Vec<&str> = body.split("<br>").collect();
        let di = parts.iter().position(|l| l.len() < 60 && !l.contains('<') && text::loose_date(&text::unescape(l)).is_some());
        let (before, time, after) = match di {
            Some(i) => (&parts[..i], text::loose_date(&text::unescape(parts[i])), parts[i + 1..].join("<br>")),
            None => (&parts[..], None, String::new()),
        };
        let before_html = before.join("<br>");
        let lines: Vec<String> = before.iter().map(|l| html_text(l)).filter(|l| !l.is_empty()).collect();
        let links = hrefs(&before_html);
        out.push(Activity {
            product, title: lines.first().cloned().unwrap_or_default(), detail: lines.get(1..).unwrap_or(&[]).join("\n"),
            url: links.first().cloned(), links, time, after: html_text(&after), caption,
        });
    }
    out
}

fn parse_activity_json(v: &Value) -> Vec<Activity> {
    v.as_array().into_iter().flatten().map(|a| {
        let subs: Vec<&Value> = a["subtitles"].as_array().map(|x| x.iter().collect()).unwrap_or_default();
        let mut links: Vec<String> = a["titleUrl"].as_str().map(|s| vec![s.to_string()]).unwrap_or_default();
        links.extend(subs.iter().filter_map(|s| s["url"].as_str().map(String::from)));
        Activity {
            product: a["header"].as_str().unwrap_or("").to_string(), title: a["title"].as_str().unwrap_or("").to_string(),
            detail: subs.iter().filter_map(|s| s["name"].as_str()).collect::<Vec<_>>().join("\n"),
            url: a["titleUrl"].as_str().map(String::from), links, time: a["time"].as_str().and_then(text::iso), after: String::new(),
            caption: a["details"].as_array().map(|d| d.iter().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default(),
        }
    }).collect()
}

fn activity(p: &mut Pass, inner: &str, s: &str, src: &str) -> Result<(), ConnError> {
    let acts = if inner.ends_with(".json") {
        parse_activity_json(&json_of(s.as_bytes(), inner)?)
    } else {
        if !s.contains("outer-cell") { return Err(ConnError::SchemaDrift(format!("{inner}: no activity cells"))); }
        parse_activity_html(s)
    };
    let folder = inner.split('/').next().unwrap_or("");
    let lowinner = inner.to_ascii_lowercase();
    let stream = if lowinner.starts_with("history/watch-history") { "youtube-watch".to_string() }
        else if lowinner.starts_with("history/search-history") { "youtube-search".to_string() }
        else { format!("activity-{}", text::slug(folder, 40)) };
    if folder == "Gemini Apps" { return gemini_days(p, acts, src); }
    for a in acts {
        let id = format!("{stream}:{}:{}", a.time.map(|t| t.timestamp()).unwrap_or(0), &blake3::hash(format!("{}|{:?}", a.title, a.url).as_bytes()).to_hex()[..12]);
        let kind = a.title.split_whitespace().next().unwrap_or("activity").to_ascii_lowercase();
        let mut r = Record::new(id, &kind).at(a.time).titled(a.title).body(a.detail).from(src).with("product", a.product);
        if a.links.len() > 1 { r = r.with("links", a.links); }
        if !a.caption.is_empty() { r = r.with("details", a.caption); }
        r.url = a.url;
        p.put(&stream, Layout::Month, r)?;
    }
    Ok(())
}

/// Gemini Apps activity has no conversation ids: one doc per day, prompts and replies in order.
fn gemini_days(p: &mut Pass, mut acts: Vec<Activity>, src: &str) -> Result<(), ConnError> {
    acts.sort_by_key(|a| a.time);
    let mut days: BTreeMap<String, Vec<Activity>> = BTreeMap::new();
    for a in acts { days.entry(a.time.map(|t| t.format("%Y-%m-%d").to_string()).unwrap_or_default()).or_default().push(a); }
    for (day, acts) in days {
        let mut turns = Vec::new();
        for a in &acts {
            let mut prompt = a.title.trim_start_matches("Prompted").trim().to_string();
            if !a.detail.is_empty() { prompt.push('\n'); prompt.push_str(&a.detail); }
            turns.push(Turn { who: "you".into(), time: a.time, text: prompt });
            turns.push(Turn { who: "gemini".into(), time: None, text: a.after.clone() });
        }
        let title = acts.first().map(|a| clip(a.title.trim_start_matches("Prompted").trim(), 80).to_string()).unwrap_or_default();
        let mut r = Record::new(format!("gemini:{day}"), "conversation").at(acts.first().and_then(|a| a.time)).titled(title).body(crate::render_turns(&turns)).from(src).with("prompts", acts.len());
        r.updated = acts.last().and_then(|a| a.time);
        p.put("gemini", Layout::Doc, r)?;
    }
    Ok(())
}

// ── CSVs, places, photos, chat ──

fn csv_stream(p: &mut Pass, stream: &str, b: &[u8], src: &str) -> Result<(), ConnError> {
    for row in formats::csv_rows(b) {
        let url = row.iter().find(|(k, _)| k.to_ascii_lowercase().contains("url")).and_then(|(_, v)| v.as_str()).map(String::from);
        let title = ["Title", "Video Title", "Playlist Title (Original)", "Channel Title", "Name", "title"].iter().find_map(|k| row.get(*k)).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let time = row.iter().find(|(k, _)| { let k = k.to_ascii_lowercase(); k.contains("time") || k.contains("date") || k.contains("created") })
            .and_then(|(_, v)| v.as_str()).and_then(|s| text::iso(s).or_else(|| text::loose_date(s)));
        let id = format!("{stream}:{}", &blake3::hash(serde_json::to_string(&row).unwrap_or_default().as_bytes()).to_hex()[..20]);
        let mut r = Record::new(id, "row").at(time).titled(title).from(src);
        r.url = url;
        r.extra = Value::Object(row);
        p.put(stream, Layout::Month, r)?;
    }
    Ok(())
}

fn saved_places(p: &mut Pass, b: &[u8], src: &str) -> Result<(), ConnError> {
    let v = json_of(b, "Saved Places.json")?;
    for f in v["features"].as_array().into_iter().flatten() {
        let pr = &f["properties"];
        let c = &f["geometry"]["coordinates"];
        let name = pr["location"]["name"].as_str().or(pr["Title"].as_str()).unwrap_or("").to_string();
        let url = pr["google_maps_url"].as_str().map(String::from);
        let id = format!("saved-place:{}", &blake3::hash(format!("{name}|{url:?}|{c}").as_bytes()).to_hex()[..20]);
        let mut r = Record::new(id, "place").at(pr["date"].as_str().and_then(text::iso)).titled(name).from(src)
            .with("lat", c[1].clone()).with("lng", c[0].clone()).with("address", pr["location"]["address"].clone());
        if let Some(cm) = pr["Comment"].as_str() { r.text = cm.to_string(); }
        r.url = url;
        p.put("places-saved", Layout::Month, r)?;
    }
    Ok(())
}

/// `"43.6532°, -79.3832°"` or `"geo:43.6,-79.3"` → (lat, lng).
fn latlng(s: &str) -> Option<(f64, f64)> {
    let s = s.trim_start_matches("geo:").replace('°', "");
    let (a, b) = s.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

fn timeline(p: &mut Pass, b: &[u8], src: &str) -> Result<(), ConnError> {
    let v = json_of(b, "Timeline")?;
    let put = |p: &mut Pass, kind: &str, start: Option<chrono::DateTime<chrono::Utc>>, end: Value, name: String, extra: Value| -> Result<(), ConnError> {
        let id = format!("place:{kind}:{}:{}", start.map(|t| t.timestamp()).unwrap_or(0), &blake3::hash(extra.to_string().as_bytes()).to_hex()[..10]);
        let mut r = Record::new(id, kind).at(start).titled(name).from(src).with("end", end);
        if let Value::Object(m) = extra { for (k, x) in m { r = r.with(&k, x); } }
        p.put("places", Layout::Month, r)
    };
    // Semantic Location History (Takeout until 2024)
    for o in v["timelineObjects"].as_array().into_iter().flatten() {
        if let Some(pv) = o.get("placeVisit") {
            let l = &pv["location"];
            put(p, "visit", pv["duration"]["startTimestamp"].as_str().and_then(text::iso), pv["duration"]["endTimestamp"].clone(), l["name"].as_str().unwrap_or("").to_string(),
                json!({"lat": l["latitudeE7"].as_f64().map(|x| x / 1e7), "lng": l["longitudeE7"].as_f64().map(|x| x / 1e7), "address": l["address"], "place_id": l["placeId"]}))?;
        } else if let Some(a) = o.get("activitySegment") {
            put(p, "move", a["duration"]["startTimestamp"].as_str().and_then(text::iso), a["duration"]["endTimestamp"].clone(), a["activityType"].as_str().unwrap_or("").to_ascii_lowercase(),
                json!({"meters": a["distance"], "from": [a["startLocation"]["latitudeE7"].as_f64().map(|x| x / 1e7), a["startLocation"]["longitudeE7"].as_f64().map(|x| x / 1e7)], "to": [a["endLocation"]["latitudeE7"].as_f64().map(|x| x / 1e7), a["endLocation"]["longitudeE7"].as_f64().map(|x| x / 1e7)]}))?;
        }
    }
    // On-device Timeline export (2024+): {semanticSegments:[…]} or a bare list
    let segs = v["semanticSegments"].as_array().or(v.as_array());
    for s in segs.into_iter().flatten() {
        let start = s["startTime"].as_str().and_then(text::iso);
        if let Some(vi) = s.get("visit") {
            let c = &vi["topCandidate"];
            let ll = c["placeLocation"]["latLng"].as_str().or(c["placeLocation"].as_str()).and_then(latlng);
            put(p, "visit", start, s["endTime"].clone(), c["semanticType"].as_str().unwrap_or("").to_ascii_lowercase(),
                json!({"lat": ll.map(|x| x.0), "lng": ll.map(|x| x.1), "place_id": c["placeId"].as_str().or(c["placeID"].as_str())}))?;
        } else if let Some(a) = s.get("activity") {
            let f = a["start"]["latLng"].as_str().or(a["start"].as_str()).and_then(latlng);
            let t = a["end"]["latLng"].as_str().or(a["end"].as_str()).and_then(latlng);
            put(p, "move", start, s["endTime"].clone(), a["topCandidate"]["type"].as_str().unwrap_or("").to_ascii_lowercase(),
                json!({"meters": a["distanceMeters"], "from": f.map(|x| [x.0, x.1]), "to": t.map(|x| [x.0, x.1])}))?;
        }
    }
    Ok(())
}

fn photo_sidecar(p: &mut Pass, b: &[u8], src: &str) -> Result<(), ConnError> {
    let v = json_of(b, "photo sidecar")?;
    let Some(ts) = v["photoTakenTime"]["timestamp"].as_str().and_then(|s| s.parse::<i64>().ok()) else { p.unknown(); return Ok(()) };
    let title = v["title"].as_str().unwrap_or("").to_string();
    let mut r = Record::new(format!("gphoto:{title}:{ts}"), "photo").at(chrono::DateTime::from_timestamp(ts, 0)).titled(title.clone()).from(src);
    let g = &v["geoData"];
    if g["latitude"].as_f64().is_some_and(|x| x != 0.0) { r = r.with("lat", g["latitude"].clone()).with("lng", g["longitude"].clone()); }
    if let Some(d) = v["description"].as_str().filter(|d| !d.is_empty()) { r.text = d.to_string(); }
    r.people = v["people"].as_array().into_iter().flatten().filter_map(|x| x["name"].as_str().map(String::from)).collect();
    r.url = v["url"].as_str().map(String::from);
    // the media file sits next to the sidecar under (about) its title
    let dir = src.rsplit_once(['/', '#']).map(|x| x.0).unwrap_or("");
    r = r.with("media", format!("{dir}/{title}"));
    p.put("photos", Layout::Month, r)
}

fn google_chat(p: &mut Pass, b: &[u8], info: Option<&[u8]>, folder: &str, src: &str) -> Result<(), ConnError> {
    let v = json_of(b, "Google Chat messages.json")?;
    let info: Value = info.and_then(|i| serde_json::from_slice(i).ok()).unwrap_or(Value::Null);
    let name = info["name"].as_str().map(String::from).unwrap_or_else(|| {
        let m: Vec<&str> = info["members"].as_array().into_iter().flatten().filter_map(|m| m["name"].as_str()).collect();
        if m.is_empty() { folder.to_string() } else { m.join(", ") }
    });
    let msgs: Vec<super::whatsapp::Msg> = v["messages"].as_array().into_iter().flatten().map(|m| {
        let mut t = m["text"].as_str().unwrap_or("").to_string();
        for f in m["attached_files"].as_array().into_iter().flatten() { if let Some(n) = f["export_name"].as_str() { t.push_str(&format!("\n[file: {n}]")); } }
        super::whatsapp::Msg { time: m["created_date"].as_str().and_then(text::loose_date), who: m["creator"]["name"].as_str().map(String::from), text: t }
    }).collect();
    for mut r in super::whatsapp::records(&name, &msgs, src) {
        r.id = r.id.replacen("whatsapp:", &format!("google-chat:{folder}:"), 1);
        p.put("google-chat", Layout::Doc, r)?;
    }
    Ok(())
}
