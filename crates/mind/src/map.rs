//! Semantic Context Map (`GET /map?q=...&mode=all|now&limit=420`).
//! Projects all indexed personal data (`index.sqlite` via `entity-store` + live agent sessions)
//! into organic 2D Voronoi-like life clusters with instant full-archive search & pull-to-center scoring.
use entity_sessions::Index as SessionIndex;
use entity_store::Index as StoreIndex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Clone, Copy)]
struct ClusterSpec {
    id: &'static str,
    label: &'static str,
    cx: f64,
    cy: f64,
    radius: f64,
    color: &'static str,
}

const CLUSTERS: &[ClusterSpec] = &[
    ClusterSpec { id: "photos", label: "Photos & Media", cx: 0.49, cy: 0.45, radius: 0.175, color: "#00D9FF" },
    ClusterSpec { id: "notes", label: "Notes & Ideas", cx: 0.21, cy: 0.30, radius: 0.135, color: "#A78BFA" },
    ClusterSpec { id: "docs", label: "Docs & Papers", cx: 0.78, cy: 0.31, radius: 0.145, color: "#2BE59C" },
    ClusterSpec { id: "mail", label: "Mail & People", cx: 0.23, cy: 0.68, radius: 0.135, color: "#FFAD2B" },
    ClusterSpec { id: "web", label: "Web & Saves", cx: 0.76, cy: 0.67, radius: 0.130, color: "#60A5FA" },
    ClusterSpec { id: "code", label: "Code & Agents", cx: 0.50, cy: 0.79, radius: 0.115, color: "#F472B6" },
    ClusterSpec { id: "audio", label: "Audio & Voice", cx: 0.50, cy: 0.16, radius: 0.095, color: "#34D399" },
];

fn cluster_for_kind(kind: &str) -> &'static ClusterSpec {
    let id = match kind {
        "photo" | "video" => "photos",
        "note" => "notes",
        "doc" | "pdf" | "archive" => "docs",
        "mail" | "contact" | "message" => "mail",
        "web" | "link" => "web",
        "code" | "session" => "code",
        "audio" => "audio",
        _ => "docs",
    };
    CLUSTERS.iter().find(|c| c.id == id).unwrap_or(&CLUSTERS[2])
}

fn stable_hash(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Organic sunflower / Vogel spiral placement inside each cluster's territory.
fn place_in_cluster(spec: &ClusterSpec, idx: usize, total: usize, seed_key: &str) -> (f64, f64) {
    let golden = 2.399963229728653_f64;
    let t = (idx as f64 + 0.5) / (total.max(1) as f64);
    let r = spec.radius * t.sqrt();
    let jitter = ((stable_hash(seed_key) % 1000) as f64 / 1000.0 - 0.5) * 0.22;
    let theta = (idx as f64) * golden + jitter;
    let aspect = 1.12;
    let x = (spec.cx + r * theta.cos() * aspect).clamp(0.05, 0.95);
    let y = (spec.cy + r * theta.sin()).clamp(0.07, 0.93);
    (x, y)
}

fn short_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
        .to_string()
}

fn query_terms(raw: &str) -> Vec<String> {
    let stop: HashSet<&str> = [
        "the", "a", "an", "of", "to", "for", "with", "about", "from", "my", "me", "in", "on", "at",
        "show", "find", "make", "give", "pull", "up", "all", "what", "was", "that", "this", "some",
        "moodboard", "board", "photos", "photo", "images", "image", "videos", "video", "notes", "docs",
    ]
    .into_iter()
    .collect();
    raw.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() >= 2 && !stop.contains(s.as_str()))
        .take(6)
        .collect()
}

struct RawNode {
    hash: String,
    kind: String,
    name: String,
    path: String,
    cluster_id: &'static str,
    time: i64,
    snippet: String,
    matched: bool,
    score: f64,
}

/// Build the full 2D semantic map JSON from `index.sqlite` + live sessions.
pub fn build_map(data: &Path, query: Option<&str>, mode: &str, kind_filter_raw: Option<&str>, limit: usize) -> Value {
    let sqlite = data.join("index.sqlite");
    let now_only = mode.eq_ignore_ascii_case("now");
    let query_clean = query.map(str::trim).filter(|s| !s.is_empty());
    let cluster_filter = kind_filter_raw.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));
    let limit = limit.clamp(60, 800);

    let mut total_indexed: i64 = 0;
    let mut cluster_totals: HashMap<&'static str, i64> = HashMap::new();
    let mut nodes: Vec<RawNode> = Vec::new();
    let mut seen_hashes: HashSet<String> = HashSet::new();

    if sqlite.is_file() {
        if let Ok(ix) = StoreIndex::open(&sqlite) {
            if let Ok((total, by_kind)) = ix.kind_counts() {
                total_indexed = total;
                for (k, cnt) in by_kind {
                    let c = cluster_for_kind(&k);
                    *cluster_totals.entry(c.id).or_default() += cnt;
                }
            }

            // 1. Natural-language full-archive search across all 41k+ items
            if let Some(q) = query_clean {
                let lower_q = q.to_ascii_lowercase();
                let wants_photos = ["photo", "image", "picture", "moodboard", "glow", "visual", "camera", "pic"]
                    .iter()
                    .any(|w| lower_q.contains(w));
                let wants_video = ["video", "movie", "clip", "watch", "youtube", "film"]
                    .iter()
                    .any(|w| lower_q.contains(w));
                let year = lower_q
                    .split(|c: char| !c.is_ascii_digit())
                    .find(|s| s.len() == 4 && (s.starts_with("20") || s.starts_with("19")));

                let terms = query_terms(q);
                let kind_opt = if wants_photos {
                    Some("photo")
                } else if wants_video {
                    Some("video")
                } else {
                    None
                };

                if !terms.is_empty() {
                    if let Ok(hits) = ix.fts_search_filtered(&terms, kind_opt, year, 64) {
                        for (rank, (hash, kind, name, path, snippet)) in hits.into_iter().enumerate() {
                            if seen_hashes.insert(hash.clone()) {
                                let c = cluster_for_kind(&kind);
                                nodes.push(RawNode {
                                    hash,
                                    kind,
                                    name: if name.trim().is_empty() { short_name(&path) } else { name },
                                    path,
                                    cluster_id: c.id,
                                    time: 0,
                                    snippet: snippet.trim().to_string(),
                                    matched: true,
                                    score: (1.0 - (rank as f64) * 0.015).max(0.25),
                                });
                            }
                        }
                    }
                    // Also search file paths directly (great for photo folders, repo names, PDFs)
                    if nodes.len() < 24 {
                        if let Ok(path_hits) = ix.search_paths(&terms[0], 24) {
                            for (rank, (hash, kind, path, time)) in path_hits.into_iter().enumerate() {
                                if seen_hashes.insert(hash.clone()) {
                                    let c = cluster_for_kind(&kind);
                                    nodes.push(RawNode {
                                        hash,
                                        kind,
                                        name: short_name(&path),
                                        path,
                                        cluster_id: c.id,
                                        time,
                                        snippet: String::new(),
                                        matched: true,
                                        score: (0.88 - (rank as f64) * 0.02).max(0.25),
                                    });
                                }
                            }
                        }
                    }
                }

                // Pure media/year moodboard query (e.g. "glow moodboard" or "photos from 2024")
                if nodes.len() < 16 && (wants_photos || wants_video || year.is_some()) {
                    let ks: &[&str] = if wants_photos {
                        &["photo"]
                    } else if wants_video {
                        &["video"]
                    } else {
                        &["photo", "note", "doc"]
                    };
                    if let Ok(samples) = ix.sample_items(ks, year, 24) {
                        for (rank, (hash, kind, path, date_iso)) in samples.into_iter().enumerate() {
                            if seen_hashes.insert(hash.clone()) {
                                let c = cluster_for_kind(&kind);
                                nodes.push(RawNode {
                                    hash,
                                    kind,
                                    name: short_name(&path),
                                    path,
                                    cluster_id: c.id,
                                    time: 0,
                                    snippet: date_iso,
                                    matched: true,
                                    score: (0.82 - (rank as f64) * 0.02).max(0.25),
                                });
                            }
                        }
                    }
                }
            }

            // 2. Stratified ambient galaxy sample across all life domains
            let cutoff: i64 = if now_only {
                chrono::Utc::now().timestamp() - 60 * 86400
            } else {
                0
            };

            let quotas: &[(&[&str], usize)] = &[
                (&["photo", "video"], limit * 30 / 100),
                (&["note"], limit * 18 / 100),
                (&["doc", "pdf"], limit * 18 / 100),
                (&["mail", "contact"], limit * 14 / 100),
                (&["web"], limit * 10 / 100),
                (&["code"], limit * 6 / 100),
                (&["audio"], limit * 4 / 100),
            ];

            for (kinds, quota) in quotas {
                if let Ok(items) = ix.recent_by_kinds(kinds, cutoff, *quota) {
                    for (hash, kind, path, time) in items {
                        if seen_hashes.insert(hash.clone()) {
                            let c = cluster_for_kind(&kind);
                            nodes.push(RawNode {
                                hash,
                                kind,
                                name: short_name(&path),
                                path,
                                cluster_id: c.id,
                                time,
                                snippet: String::new(),
                                matched: false,
                                score: 0.0,
                            });
                        }
                    }
                }
            }
        }
    }

    // 3. Always include live coding/research agent sessions in the "Code & Agents" cluster
    let sess_ix = SessionIndex::load(&SessionIndex::path(data));
    for s in sess_ix.sessions().into_iter().filter(|s| s.parent.is_none() && !s.headless()).take(24) {
        let key = format!("session:{}", s.key());
        if !seen_hashes.insert(key.clone()) { continue; }
        let cwd = s.cwd.as_deref().unwrap_or("").to_string();
        let title = s.title.as_deref().or(s.first.as_deref()).unwrap_or(&cwd).trim().to_string();
        let title = if title.is_empty() { cwd.clone() } else { title };
        let q_match = query_clean.is_some_and(|q| {
            let lq = q.to_ascii_lowercase();
            title.to_ascii_lowercase().contains(&lq) || cwd.to_ascii_lowercase().contains(&lq)
        });
        *cluster_totals.entry("code").or_default() += 1;
        nodes.push(RawNode {
            hash: key,
            kind: "session".into(),
            name: title,
            path: cwd,
            cluster_id: "code",
            time: s.last.map_or(0, |t| t.timestamp()),
            snippet: format!("{} · {} turns", s.engine, s.turns),
            matched: q_match,
            score: if q_match { 0.95 } else { 0.0 },
        });
    }

    let mut by_cluster: HashMap<&'static str, Vec<usize>> = HashMap::new();
    for (i, n) in nodes.iter().enumerate() {
        by_cluster.entry(n.cluster_id).or_default().push(i);
    }

    let mut out_nodes: Vec<Value> = Vec::with_capacity(nodes.len());
    let mut match_count = 0usize;
    for c in CLUSTERS {
        if let Some(cf) = cluster_filter {
            if c.id != cf { continue; }
        }
        let idxs = by_cluster.get(c.id).map(Vec::as_slice).unwrap_or(&[]);
        let total_in_c = idxs.len();
        for (pos, &i) in idxs.iter().enumerate() {
            let n = &nodes[i];
            let (x, y) = place_in_cluster(c, pos, total_in_c, &n.hash);
            let is_match = n.matched || (cluster_filter.is_some() && query_clean.is_none());
            if is_match { match_count += 1; }
            out_nodes.push(json!({
                "hash": n.hash,
                "kind": n.kind,
                "name": n.name,
                "path": n.path,
                "cluster": c.id,
                "x": (x * 10000.0).round() / 10000.0,
                "y": (y * 10000.0).round() / 10000.0,
                "time": n.time,
                "snippet": n.snippet,
                "matched": n.matched,
                "score": (n.score * 1000.0).round() / 1000.0,
            }));
        }
    }

    let out_clusters: Vec<Value> = CLUSTERS
        .iter()
        .map(|c| {
            let shown = by_cluster.get(c.id).map_or(0, Vec::len);
            let total = *cluster_totals.get(c.id).unwrap_or(&(shown as i64));
            json!({
                "id": c.id,
                "label": c.label,
                "cx": c.cx,
                "cy": c.cy,
                "radius": c.radius,
                "color": c.color,
                "shown": shown,
                "total": total,
            })
        })
        .collect();

    json!({
        "mode": if now_only { "now" } else { "all" },
        "query": query_clean,
        "total_indexed": total_indexed,
        "shown": out_nodes.len(),
        "matches": match_count,
        "clusters": out_clusters,
        "nodes": out_nodes,
    })
}
