//! Universal Artifact Vault HTTP endpoints, zero-copy HTTP 206 streaming,
//! streaming BLAKE3 deduplicating uploads, and Truffle Living Desk composition.
use crate::bridge::{is_authorized, mime_for, BridgeState};
use crate::media::ThumbTier;
use axum::{
    body::{Body, Bytes},
    extract::{Path as AxumPath, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Datelike, TimeZone, Utc};
use entity_store::{
    db::{ArtifactFilter, Index as StoreIndex},
    detect, scan,
};
use futures_util::{stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

pub const VAULT_APP_HTML: &str = include_str!("vault_app.html");
pub const DESIGN_TOKENS_JSON: &str = include_str!("../../../design/tokens.json");

#[derive(Deserialize, Default)]
pub struct VaultQuery {
    pub token: Option<String>,
    pub tier: Option<String>,
    pub thumb: Option<u32>,
    pub download: Option<String>,
    pub form: Option<String>,
    pub origin: Option<String>,
    pub path_prefix: Option<String>,
    pub prefix: Option<String>,
    pub root: Option<String>,
    pub year: Option<i32>,
    pub month: Option<u32>,
    pub q: Option<String>,
    pub mode: Option<String>,
    pub before_time: Option<i64>,
    pub before_hash: Option<String>,
    pub limit: Option<usize>,
    pub hash: Option<String>,
}

pub async fn vault_app_handler() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        VAULT_APP_HTML,
    )
        .into_response()
}

pub async fn vault_manifest_handler() -> Response {
    let manifest = json!({
        "name": "Entity Vault",
        "short_name": "Vault",
        "description": "Personal Artifact Engine — Photos, Videos, Papers, Docs & Inbox",
        "start_url": "/vault",
        "scope": "/vault",
        "display": "standalone",
        "background_color": "#121114",
        "theme_color": "#121114",
        "orientation": "any",
        "icons": []
    });
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/manifest+json; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        manifest.to_string(),
    )
        .into_response()
}

pub async fn vault_tokens_handler() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        DESIGN_TOKENS_JSON,
    )
        .into_response()
}

/// Parse single byte range `Range: bytes=start-end` per RFC 9110.
pub fn parse_byte_range(header_val: &str, total: u64) -> Option<(u64, u64)> {
    if total == 0 {
        return None;
    }
    let spec = header_val.trim().strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (a, b) = first.split_once('-')?;
    if a.is_empty() {
        // Suffix range: bytes=-N
        let suffix: u64 = b.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: u64 = a.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if b.is_empty() {
        total - 1
    } else {
        b.parse::<u64>().ok()?.min(total - 1)
    };
    (start <= end).then_some((start, end))
}

fn stream_file_range(file: tokio::fs::File, remaining: u64) -> Body {
    let s = stream::unfold((file, remaining), |(mut f, mut rem)| async move {
        if rem == 0 {
            return None;
        }
        let want = (rem as usize).min(64 * 1024);
        let mut buf = vec![0u8; want];
        match f.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                rem = rem.saturating_sub(n as u64);
                Some((Ok::<Bytes, std::io::Error>(Bytes::from(buf)), (f, rem)))
            }
            Err(e) => Some((Err(e), (f, 0))),
        }
    });
    Body::from_stream(s)
}

/// Zero-copy streaming `/blob/{hash}` with WebP pyramid (`?tier=sm|md` or `?thumb=px`),
/// `ETag`/`304`, and RFC 9110 `HTTP 206 Partial Content` for instant 4K video scrubbing.
pub(crate) async fn blob_stream_handler(
    AxumPath(raw_hash): AxumPath<String>,
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<VaultQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let hash = raw_hash.strip_prefix("hash:").unwrap_or(&raw_hash).trim().to_string();
    if hash.is_empty() || hash.len() > 160 {
        return (StatusCode::BAD_REQUEST, "invalid hash").into_response();
    }

    let data = st.mind.k.data.clone();
    let node = st.mind.k.node.clone();
    let hash_lookup = hash.clone();
    let resolved = tokio::task::spawn_blocking(move || -> Result<PathBuf, StatusCode> {
        let sqlite = data.join("index.sqlite");
        if !sqlite.is_file() {
            return Err(StatusCode::NOT_FOUND);
        }
        let ix = StoreIndex::open(&sqlite).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let Some((path_str, _kind)) = ix.path_for_hash(&hash_lookup, &node).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)? else {
            return Err(StatusCode::NOT_FOUND);
        };
        let p = PathBuf::from(&path_str);
        let full = if p.is_absolute() { p } else { data.join(&p) };
        if !full.is_file() {
            return Err(StatusCode::NOT_FOUND);
        }
        Ok(full)
    })
    .await;

    let full = match resolved {
        Ok(Ok(p)) => p,
        Ok(Err(code)) => return (code, "").into_response(),
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    };

    // Optional WebP thumbnail tier (`?tier=sm|md` or legacy `?thumb=<px>`)
    let want_tier = q
        .tier
        .as_deref()
        .and_then(ThumbTier::from_str)
        .or_else(|| q.thumb.map(ThumbTier::from_px));

    let (serve_path, content_type, cache_ctrl, etag_suffix) = if let Some(tier) = want_tier {
        if let Some(tpath) = st.media.ensure_thumb(&full, &hash, tier).await {
            (
                tpath,
                "image/webp",
                "private, max-age=31536000, immutable",
                tier.suffix(),
            )
        } else {
            // Non-previewable or thumbnail fallback -> serve original
            (full.clone(), mime_for(&full), "private, max-age=86400", "orig")
        }
    } else {
        (full.clone(), mime_for(&full), "private, max-age=86400", "orig")
    };

    let Ok(meta) = tokio::fs::metadata(&serve_path).await else {
        return (StatusCode::NOT_FOUND, "").into_response();
    };
    let total = meta.len();
    let etag = format!("\"{hash}:{etag_suffix}:{total}\"");

    if let Some(inm) = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
        if inm.trim() == etag {
            let mut resp = Response::new(Body::empty());
            *resp.status_mut() = StatusCode::NOT_MODIFIED;
            if let Ok(ev) = HeaderValue::from_str(&etag) {
                resp.headers_mut().insert(header::ETAG, ev);
            }
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache_ctrl));
            return resp;
        }
    }

    let Ok(mut file) = tokio::fs::File::open(&serve_path).await else {
        return (StatusCode::NOT_FOUND, "").into_response();
    };

    let range_hdr = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let (status, start, end) = if let Some(rh) = range_hdr {
        if let Some((s, e)) = parse_byte_range(rh, total) {
            if file.seek(SeekFrom::Start(s)).await.is_err() {
                return (StatusCode::INTERNAL_SERVER_ERROR, "").into_response();
            }
            (StatusCode::PARTIAL_CONTENT, s, e)
        } else {
            let mut resp = Response::new(Body::empty());
            *resp.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            if let Ok(cr) = HeaderValue::from_str(&format!("bytes */{total}")) {
                resp.headers_mut().insert(header::CONTENT_RANGE, cr);
            }
            return resp;
        }
    } else {
        (StatusCode::OK, 0, total.saturating_sub(1))
    };

    let chunk_len = if total == 0 { 0 } else { end - start + 1 };
    let body = if chunk_len == 0 {
        Body::empty()
    } else {
        stream_file_range(file, chunk_len)
    };

    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache_ctrl));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Ok(cl) = HeaderValue::from_str(&chunk_len.to_string()) {
        h.insert(header::CONTENT_LENGTH, cl);
    }
    if let Ok(ev) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, ev);
    }
    if status == StatusCode::PARTIAL_CONTENT {
        if let Ok(cr) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")) {
            h.insert(header::CONTENT_RANGE, cr);
        }
    }
    if q.download.as_deref() == Some("1") || q.download.as_deref() == Some("true") {
        let fname = full
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("artifact")
            .replace('"', "");
        if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{fname}\"")) {
            h.insert(header::CONTENT_DISPOSITION, cd);
        }
    }
    resp
}

/// `GET /api/artifacts`: Universal Artifact Field (keyset-paginated) OR Truffle Living Desk (`?mode=desk`).
pub(crate) async fn api_artifacts_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<VaultQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let data = st.mind.k.data.clone();
    let node = st.mind.k.node.clone();
    let (bake_running, baked_count, bake_errors) = st.media.stats();
    let mode = q.mode.clone().unwrap_or_else(|| "field".into());

    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let ix = StoreIndex::open(&data.join("index.sqlite"))?;
        let _ = ix.ensure_artifact_meta_backfilled();

        if mode == "desk" {
            let recent_visual = ix.artifacts_page(
                &ArtifactFilter { form: Some("visual".into()), limit: 16, ..Default::default() },
                &node,
            )?;
            let recent_papers = ix.artifacts_page(
                &ArtifactFilter { form: Some("pdf".into()), limit: 8, ..Default::default() },
                &node,
            )?;
            let recent_inbox = ix.artifacts_page(
                &ArtifactFilter { origin: Some("inbox".into()), limit: 8, ..Default::default() },
                &node,
            )?;
            let recent_docs = ix.artifacts_page(
                &ArtifactFilter { form: Some("notes".into()), limit: 8, ..Default::default() },
                &node,
            )?;
            let buckets = ix.artifact_buckets(None, None)?;
            return Ok(json!({
                "mode": "desk",
                "total": buckets.total,
                "by_form": buckets.by_form,
                "by_origin": buckets.by_origin,
                "recent_visual": recent_visual,
                "recent_papers": recent_papers,
                "recent_inbox": recent_inbox,
                "recent_docs": recent_docs,
                "bake": {
                    "running": bake_running,
                    "baked": baked_count,
                    "errors": bake_errors,
                }
            }));
        }

        let filter = ArtifactFilter {
            form: q.form,
            origin: q.origin,
            path_prefix: q.path_prefix.or(q.prefix),
            year: q.year,
            month: q.month,
            q: q.q,
            before_time: q.before_time,
            before_hash: q.before_hash,
            limit: q.limit.unwrap_or(60).clamp(1, 200),
        };
        let items = ix.artifacts_page(&filter, &node)?;
        let next_cursor = items.last().map(|last| {
            json!({
                "before_time": last.sort_time,
                "before_hash": last.hash,
            })
        });
        Ok(json!({
            "count": items.len(),
            "items": items,
            "next_cursor": next_cursor,
        }))
    })
    .await;

    match res {
        Ok(Ok(val)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            val.to_string(),
        )
            .into_response(),
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            json!({"error": e.to_string()}).to_string(),
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

/// `GET /api/artifacts/buckets`: Monthly timeline scrubber buckets + counts by form & origin.
pub(crate) async fn api_artifacts_buckets_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<VaultQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let data = st.mind.k.data.clone();
    let (bake_running, baked_count, bake_errors) = st.media.stats();
    let form = q.form;
    let origin = q.origin;
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let ix = StoreIndex::open(&data.join("index.sqlite"))?;
        let _ = ix.ensure_artifact_meta_backfilled();
        let b = ix.artifact_buckets(form.as_deref(), origin.as_deref())?;
        Ok(json!({
            "total": b.total,
            "by_form": b.by_form,
            "by_origin": b.by_origin,
            "buckets": b.buckets,
            "bake": {
                "running": bake_running,
                "baked": baked_count,
                "errors": bake_errors,
            }
        }))
    })
    .await;
    match res {
        Ok(Ok(val)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            val.to_string(),
        )
            .into_response(),
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            json!({"error": e.to_string()}).to_string(),
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

fn home_dir(fallback: &Path) -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| fallback.parent().unwrap_or(fallback).to_path_buf())
}

/// `GET /api/artifacts/folders`: Clean folder breadcrumb drill-down inside Docs/Inbox/Mac/Media (Decision 4A).
pub(crate) async fn api_artifacts_folders_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<VaultQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let data = st.mind.k.data.clone();
    let node = st.mind.k.node.clone();
    let home = home_dir(&data);
    let prefix = if let Some(p) = q.prefix.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        p.to_string()
    } else {
        match q.root.as_deref().unwrap_or("mac") {
            "inbox" => home.join("Vault-Inbox").to_string_lossy().into_owned(),
            "media" => home.join("Media").to_string_lossy().into_owned(),
            "projects" => home.join("Projects").to_string_lossy().into_owned(),
            _ => home.join("Mac-Live").to_string_lossy().into_owned(),
        }
    };
    let limit = q.limit.unwrap_or(120).clamp(1, 300);

    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let ix = StoreIndex::open(&data.join("index.sqlite"))?;
        let _ = ix.ensure_artifact_meta_backfilled();
        let (folders, files) = ix.folder_list(&prefix, &node, limit)?;
        let roots = vec![
            json!({"id": "inbox", "label": "Vault-Inbox", "path": home.join("Vault-Inbox")}),
            json!({"id": "mac", "label": "Mac-Live", "path": home.join("Mac-Live")}),
            json!({"id": "media", "label": "Media", "path": home.join("Media")}),
            json!({"id": "projects", "label": "Projects", "path": home.join("Projects")}),
        ];
        Ok(json!({
            "prefix": prefix,
            "roots": roots,
            "folders": folders,
            "files": files,
        }))
    })
    .await;

    match res {
        Ok(Ok(val)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            val.to_string(),
        )
            .into_response(),
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            json!({"error": e.to_string()}).to_string(),
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

/// `POST /api/upload/check`: Instant batch BLAKE3 deduplication check (Decision 3A).
pub(crate) async fn api_upload_check_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<VaultQuery>,
    body: Bytes,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let Ok(v) = serde_json::from_slice::<Value>(&body) else {
        return (StatusCode::BAD_REQUEST, "bad json").into_response();
    };
    let hashes: Vec<String> = v["hashes"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from))
                .take(5000)
                .collect()
        })
        .unwrap_or_default();
    let data = st.mind.k.data.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let ix = StoreIndex::open(&data.join("index.sqlite"))?;
        let existing = ix.existing_hashes(&hashes)?;
        let existing_set: std::collections::HashSet<&str> = existing.iter().map(String::as_str).collect();
        let missing: Vec<&String> = hashes.iter().filter(|h| !existing_set.contains(h.as_str())).collect();
        Ok(json!({
            "existing": existing,
            "missing": missing,
        }))
    })
    .await;

    match res {
        Ok(Ok(val)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            val.to_string(),
        )
            .into_response(),
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            json!({"error": e.to_string()}).to_string(),
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

fn sanitize_filename(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("upload.bin");
    let clean: String = base
        .chars()
        .map(|c| match c {
            '/' | '\\' | '\0' | ':' | '\n' | '\r' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = clean.trim().trim_matches('.');
    if trimmed.is_empty() {
        format!("upload-{}.bin", ulid::Ulid::new())
    } else {
        trimmed.chars().take(180).collect()
    }
}

fn parse_created_at(raw: Option<&str>) -> Option<DateTime<Utc>> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(sec) = s.parse::<i64>() {
        // Handle milliseconds vs seconds
        let ts = if sec > 10_000_000_000 { sec / 1000 } else { sec };
        return Utc.timestamp_opt(ts, 0).single();
    }
    DateTime::parse_from_rfc3339(s).ok().map(|dt| dt.with_timezone(&Utc))
}

/// `PUT /api/upload` (also `POST /api/upload`):
/// Zero-RAM streaming upload with live BLAKE3 hashing, automatic deduplication,
/// date-bucketed landing in `~/Media/YYYY/MM/` (or `~/Vault-Inbox/`), instant SQLite indexing,
/// and async thumbnail bake. Works from PWA AND 1-tap iOS Shortcuts!
pub(crate) async fn api_upload_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<VaultQuery>,
    body: Body,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let raw_name = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("upload.bin");
    let filename = sanitize_filename(raw_name);
    let dest_hint = headers
        .get("x-dest")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_ascii_lowercase());
    let created_hdr = headers
        .get("x-created-at")
        .and_then(|v| v.to_str().ok())
        .map(String::from);

    let data = st.mind.k.data.clone();
    let tmp_dir = data.join("cache/uploads");
    if tokio::fs::create_dir_all(&tmp_dir).await.is_err() {
        return (StatusCode::INTERNAL_SERVER_ERROR, "cannot create temp upload dir").into_response();
    }
    let tmp_path = tmp_dir.join(format!("up-{}-{filename}", ulid::Ulid::new()));
    let Ok(mut out_file) = tokio::fs::File::create(&tmp_path).await else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "cannot create temp file").into_response();
    };

    let mut hasher = blake3::Hasher::new();
    let mut total_bytes: u64 = 0;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(bytes) => {
                if bytes.is_empty() {
                    continue;
                }
                hasher.update(&bytes);
                total_bytes += bytes.len() as u64;
                if out_file.write_all(&bytes).await.is_err() {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return (StatusCode::INTERNAL_SERVER_ERROR, "disk write failed").into_response();
                }
            }
            Err(_) => {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return (StatusCode::BAD_REQUEST, "stream interrupted").into_response();
            }
        }
    }
    let _ = out_file.flush().await;
    drop(out_file);

    if total_bytes == 0 {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return (StatusCode::BAD_REQUEST, "empty upload").into_response();
    }

    let hex = hasher.finalize().to_hex().to_string();
    let hash = format!("b3:{hex}");
    let node = st.mind.k.node.clone();
    let home = home_dir(&data);
    let tmp_c = tmp_path.clone();
    let hash_c = hash.clone();
    let filename_c = filename.clone();

    let land_res = tokio::task::spawn_blocking(move || -> anyhow::Result<(bool, PathBuf, Value)> {
        let ix = StoreIndex::open(&data.join("index.sqlite"))?;
        // Deduplicate by BLAKE3 hash before placing on disk
        if let Some(existing) = ix.artifact_by_hash(&hash_c, &node)? {
            let _ = std::fs::remove_file(&tmp_c);
            return Ok((true, PathBuf::from(&existing.path), serde_json::to_value(existing)?));
        }

        let ext_kind = detect::kind_by_ext(Path::new(&filename_c));
        let is_media = matches!(ext_kind, "photo" | "video");
        let go_inbox = match dest_hint.as_deref() {
            Some("inbox") => true,
            Some("media") => false,
            _ => !is_media,
        };

        let target_dir = if go_inbox {
            home.join("Vault-Inbox")
        } else {
            let dt = parse_created_at(created_hdr.as_deref())
                .or_else(|| {
                    if ext_kind == "photo" {
                        detect::exif_meta(&tmp_c).time
                    } else if ext_kind == "video" {
                        detect::video_meta(&tmp_c).0
                    } else {
                        None
                    }
                })
                .or_else(|| detect::path_time(Path::new(&filename_c)))
                .unwrap_or_else(Utc::now);
            home.join("Media")
                .join(format!("{:04}", dt.year()))
                .join(format!("{:02}", dt.month()))
        };
        std::fs::create_dir_all(&target_dir)?;

        let mut dest = target_dir.join(&filename_c);
        if dest.exists() {
            let stem = Path::new(&filename_c)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("upload");
            let ext = Path::new(&filename_c)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");
            let suffix = &hex[..8];
            dest = if ext.is_empty() {
                target_dir.join(format!("{stem}_{suffix}"))
            } else {
                target_dir.join(format!("{stem}_{suffix}.{ext}"))
            };
        }

        if std::fs::rename(&tmp_c, &dest).is_err() {
            std::fs::copy(&tmp_c, &dest)?;
            let _ = std::fs::remove_file(&tmp_c);
        }

        let meta = std::fs::metadata(&dest)?;
        let mut rec = scan::analyze(&node, &dest, &meta, false)?;
        rec.hash = hash_c.clone();
        if rec.time.is_none() {
            if let Some(dt) = parse_created_at(created_hdr.as_deref()) {
                rec.time = Some(dt.timestamp());
            }
        }
        ix.put(&rec)?;
        let row = ix.artifact_by_hash(&hash_c, &node)?;
        Ok((false, dest, serde_json::to_value(row)?))
    })
    .await;

    match land_res {
        Ok(Ok((is_dup, dest, artifact_val))) => {
            if !is_dup {
                // Warm thumbnail asynchronously
                let media = st.media.clone();
                let dest_c = dest.clone();
                let hash_c = hash.clone();
                tokio::spawn(async move {
                    let _ = media.ensure_thumb(&dest_c, &hash_c, ThumbTier::Sm).await;
                });
                let _ = st.tx.send(
                    json!({
                        "vault_upload": {
                            "hash": hash,
                            "artifact": artifact_val,
                        }
                    })
                    .to_string(),
                );
            }
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
                json!({
                    "status": if is_dup { "duplicate" } else { "stored" },
                    "hash": hash,
                    "bytes": total_bytes,
                    "path": dest,
                    "artifact": artifact_val,
                })
                .to_string(),
            )
                .into_response()
        }
        Ok(Err(e)) => {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
                json!({"error": e.to_string()}).to_string(),
            )
                .into_response()
        }
        Err(_) => {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            (StatusCode::INTERNAL_SERVER_ERROR, "").into_response()
        }
    }
}

/// `GET /api/notes?hash=...`: Read text/markdown content (up to 512 KB) of an indexed note or code artifact.
pub(crate) async fn api_notes_get_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<VaultQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let Some(hash) = q.hash.filter(|s| !s.trim().is_empty()) else {
        return (StatusCode::BAD_REQUEST, "missing hash").into_response();
    };
    let data = st.mind.k.data.clone();
    let node = st.mind.k.node.clone();
    let home = home_dir(&data);
    let inbox_dir = home.join("Vault-Inbox");

    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let ix = StoreIndex::open(&data.join("index.sqlite"))?;
        let Some(row) = ix.artifact_by_hash(&hash, &node)? else {
            anyhow::bail!("not found");
        };
        let p = PathBuf::from(&row.path);
        let full = if p.is_absolute() { p } else { data.join(&p) };
        let bytes = std::fs::read(&full)?;
        let cap = bytes.len().min(512 * 1024);
        let content = String::from_utf8_lossy(&bytes[..cap]).into_owned();
        let editable = full.starts_with(&inbox_dir);
        Ok(json!({
            "artifact": row,
            "content": content,
            "truncated": bytes.len() > cap,
            "editable": editable,
        }))
    })
    .await;

    match res {
        Ok(Ok(val)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            val.to_string(),
        )
            .into_response(),
        Ok(Err(e)) => (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            json!({"error": e.to_string()}).to_string(),
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

/// `PUT /api/notes`: Create or edit a Markdown note inside `~/Vault-Inbox/` (never overwrites RO Mac-Live files).
pub(crate) async fn api_notes_put_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<VaultQuery>,
    body: Bytes,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let Ok(v) = serde_json::from_slice::<Value>(&body) else {
        return (StatusCode::BAD_REQUEST, "bad json").into_response();
    };
    let content = v["content"].as_str().unwrap_or("").to_string();
    let title = v["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    let existing_path = v["path"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);

    let data = st.mind.k.data.clone();
    let node = st.mind.k.node.clone();
    let home = home_dir(&data);
    let inbox_dir = home.join("Vault-Inbox");

    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        std::fs::create_dir_all(&inbox_dir)?;
        let target = if let Some(ep) = existing_path {
            let p = PathBuf::from(&ep);
            anyhow::ensure!(p.starts_with(&inbox_dir), "only notes in Vault-Inbox are editable");
            p
        } else {
            let base = title.unwrap_or_else(|| format!("Note {}", Utc::now().format("%Y-%m-%d %H-%M")));
            let mut fname = sanitize_filename(&base);
            if !fname.ends_with(".md") && !fname.ends_with(".txt") {
                fname.push_str(".md");
            }
            inbox_dir.join(fname)
        };
        std::fs::write(&target, content.as_bytes())?;
        let ix = StoreIndex::open(&data.join("index.sqlite"))?;
        let meta = std::fs::metadata(&target)?;
        let rec = scan::analyze(&node, &target, &meta, false)?;
        ix.put(&rec)?;
        let row = ix.artifact_by_hash(&rec.hash, &node)?;
        Ok(json!({
            "status": "saved",
            "path": target,
            "hash": rec.hash,
            "artifact": row,
        }))
    })
    .await;

    match res {
        Ok(Ok(val)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            val.to_string(),
        )
            .into_response(),
        Ok(Err(e)) => (
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            json!({"error": e.to_string()}).to_string(),
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

/// `POST /api/vault/bake`: Kick off gentle background WebP pyramid pre-baking (`ionice -c 3`).
pub(crate) async fn api_vault_bake_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<VaultQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let max_items = q.limit.unwrap_or(50_000).clamp(1, 200_000);
    let started = st.media.spawn_background_bake(max_items);
    let (running, baked, errors) = st.media.stats();
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        json!({
            "started": started,
            "running": running,
            "baked": baked,
            "errors": errors,
        })
        .to_string(),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_http_byte_ranges() {
        assert_eq!(parse_byte_range("bytes=0-65535", 1_000_000), Some((0, 65535)));
        assert_eq!(parse_byte_range("bytes=500-", 1000), Some((500, 999)));
        assert_eq!(parse_byte_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(parse_byte_range("bytes=0-99999", 500), Some((0, 499)));
        assert_eq!(parse_byte_range("bytes=1000-1500", 1000), None);
        assert_eq!(parse_byte_range("bytes=500-400", 1000), None);
    }

    #[test]
    fn sanitizes_upload_filenames() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("IMG_2026:05.HEIC"), "IMG_2026_05.HEIC");
    }
}
