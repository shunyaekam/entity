//! Nightly Dreaming (`GET /dreams`, `POST /dreams/run`) + draft-edit learning.
//! Reflects on the day's events and every user edit to a drafted reply (`dreams/edits.jsonl`),
//! saves structured iridescent Dream Orbs (`dreams/YYYY-MM-DD-*.json`), and distills lasting
//! preferences into `taste.md` (injected into every future mind wake).
use crate::Mind;
use entity_engines::{finish, Part, Task};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DreamRecord {
    pub id: String,
    pub date: String,
    pub created_at: String,
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub insights: Vec<String>,
    #[serde(default)]
    pub taste_additions: Vec<String>,
    #[serde(default = "default_hue")]
    pub hue: String,
    #[serde(default)]
    pub events_reviewed: usize,
    #[serde(default)]
    pub edits_reviewed: usize,
}

fn default_hue() -> String { "cyan".into() }

fn dreams_dir(data: &Path) -> PathBuf { data.join("dreams") }

/// Persist one `(original_draft -> user_edited)` pair so Dreaming (and optional local MLX LoRA)
/// learns the user's exact voice, phrasing, and preferences.
pub fn record_draft_edit(data: &Path, thing: &str, original: &str, edited: &str) -> anyhow::Result<()> {
    let dir = dreams_dir(data);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("edits.jsonl");
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    let rec = json!({
        "at": entity_proto::now(),
        "thing": thing,
        "original": original.trim(),
        "edited": edited.trim(),
    });
    writeln!(f, "{}", rec)?;
    Ok(())
}

/// Read all saved Dream Orbs (newest first), current `taste.md`, and edit count.
pub fn list_dreams(data: &Path) -> Value {
    let dir = dreams_dir(data);
    let mut records: Vec<DreamRecord> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) == Some("json") {
                if let Ok(txt) = std::fs::read_to_string(&p) {
                    if let Ok(rec) = serde_json::from_str::<DreamRecord>(&txt) {
                        records.push(rec);
                    }
                }
            }
        }
    }
    records.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    let taste = std::fs::read_to_string(data.join("taste.md")).unwrap_or_default();
    let edits_count = std::fs::read_to_string(dir.join("edits.jsonl"))
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0);
    json!({
        "dreams": records,
        "taste": taste,
        "edits_count": edits_count,
    })
}

const DREAM_PROMPT: &str = "\
You are the nightly Dream process of entity, a personal operating system.\n\
Review the user's recent events, conversation turns, barge-ins, and draft edits.\n\
Identify concrete, non-obvious patterns in how the user communicates, what they care about, \
how they edit drafts, and how entity should adapt tomorrow.\n\
Return ONE JSON object only (no markdown fences, no commentary):\n\
{\"title\":\"3 to 5 word title\",\"summary\":\"1 to 2 warm first-person sentences describing what you learned about the user's shape today.\",\"insights\":[\"short bullet 1\",\"short bullet 2\"],\"taste_additions\":[\"concise durable rule for future replies or drafts\"],\"hue\":\"cyan|violet|amber|emerald|rose\"}";

/// Execute one Dream reflection cycle, persist the Dream Orb JSON, and update `taste.md`.
pub async fn run_dream(mind: Arc<Mind>) -> anyhow::Result<DreamRecord> {
    let data = mind.k.data.clone();
    let dir = dreams_dir(&data);
    std::fs::create_dir_all(&dir)?;

    let recent_evs: Vec<String> = mind
        .k
        .events()
        .into_iter()
        .rev()
        .filter(|e| matches!(e.kind.as_str(), "you.said" | "mind.said" | "you.chose" | "you.edited" | "face.hush" | "agent.done"))
        .take(60)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|e| format!("{} {}: {}", e.time.format("%Y-%m-%d %H:%M"), e.kind, e.body))
        .collect();

    let edits_raw = std::fs::read_to_string(dir.join("edits.jsonl")).unwrap_or_default();
    let edit_lines: Vec<&str> = edits_raw.lines().filter(|l| !l.trim().is_empty()).rev().take(20).collect();

    let you_md = std::fs::read_to_string(data.join("you.md")).unwrap_or_default();
    let taste_md = std::fs::read_to_string(data.join("taste.md")).unwrap_or_default();

    let mut context = vec![
        Part::stable("rules", DREAM_PROMPT),
        Part::live("you", you_md),
        Part::live("taste", taste_md.clone()),
        Part::live("recent_day", recent_evs.join("\n")),
    ];
    if !edit_lines.is_empty() {
        context.push(Part::live("draft_edits", edit_lines.join("\n")));
    }

    let task = Task {
        agent: "dream".into(),
        brief: "Reflect on the user's day and return the Dream JSON object.".into(),
        context,
        cwd: Some(data.clone()),
        ..Default::default()
    };

    let (raw, _) = finish(mind.think.run(task), |_| {}).await.map_err(|e| anyhow::anyhow!("{e}"))?;
    let json_slice = extract_json_object(&raw).unwrap_or(raw.as_str());

    #[derive(Deserialize)]
    struct DreamOut {
        title: Option<String>,
        summary: Option<String>,
        #[serde(default)]
        insights: Vec<String>,
        #[serde(default)]
        taste_additions: Vec<String>,
        hue: Option<String>,
    }

    let parsed: DreamOut = serde_json::from_str(json_slice).unwrap_or(DreamOut {
        title: Some("Daily reflection".into()),
        summary: Some(raw.trim().chars().take(240).collect()),
        insights: vec![],
        taste_additions: vec![],
        hue: Some("violet".into()),
    });

    let now = chrono::Utc::now();
    let id = ulid::Ulid::new().to_string().to_lowercase();
    let date = now.format("%Y-%m-%d").to_string();
    let record = DreamRecord {
        id: id.clone(),
        date: date.clone(),
        created_at: now.to_rfc3339(),
        title: parsed.title.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "Shaping to you".into()),
        summary: parsed.summary.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "Reviewed today's work and preferences.".into()),
        insights: parsed.insights.into_iter().filter(|s| !s.trim().is_empty()).take(6).collect(),
        taste_additions: parsed.taste_additions.into_iter().filter(|s| !s.trim().is_empty()).take(5).collect(),
        hue: parsed.hue.unwrap_or_else(default_hue),
        events_reviewed: recent_evs.len(),
        edits_reviewed: edit_lines.len(),
    };

    let file = dir.join(format!("{date}-{}.json", &id[18..]));
    std::fs::write(&file, serde_json::to_string_pretty(&record)?)?;

    // Merge new distilled preferences into taste.md (deduplicated)
    if !record.taste_additions.is_empty() {
        let mut updated = if taste_md.trim().is_empty() {
            "# Learned Taste & Style\n\n".to_string()
        } else if taste_md.ends_with('\n') {
            taste_md
        } else {
            format!("{taste_md}\n")
        };
        let lower_existing = updated.to_ascii_lowercase();
        for rule in &record.taste_additions {
            let clean = rule.trim().trim_start_matches('-').trim();
            if !clean.is_empty() && !lower_existing.contains(&clean.to_ascii_lowercase()) {
                updated.push_str(&format!("- {clean}\n"));
            }
        }
        let tmp = data.join("taste.md.tmp");
        std::fs::write(&tmp, &updated)?;
        std::fs::rename(&tmp, data.join("taste.md"))?;
    }

    let _ = mind.k.emit(mind.k.event("dream", "dream.done", serde_json::to_value(&record)?));
    Ok(record)
}

fn extract_json_object(s: &str) -> Option<&str> {
    let start = s.find('{')?;
    let end = s.rfind('}')?;
    (end > start).then(|| &s[start..=end])
}
