//! Remote & local real-repo execution queue (`POST /jobs`, `GET /jobs`, `POST /jobs/{id}/update`).
//! Lets iPad/iPhone/Web and the Mind dispatch real Claude Code / Codex / shell / doc-edit jobs
//! directly onto the user's MacBook (inside real project folders) and stream live tool logs,
//! automatic Claude -> Codex limit handoffs, and real git diffs back to every screen.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecJob {
    pub id: String,
    pub machine: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub project_name: String,
    pub cwd: String,
    /// auto (claude with auto codex limit handoff) | claude | codex | shell | doc_toggle | doc_append
    pub engine: String,
    pub brief: String,
    /// queued | running | done | failed
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_from: Option<String>,
    #[serde(default)]
    pub log_tail: Vec<String>,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub diff: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    pub created_at: i64,
    pub updated_at: i64,
}

fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 48 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn jobs_dir(data: &Path) -> std::path::PathBuf {
    data.join("jobs")
}

pub fn save_job(data: &Path, job: &ExecJob) -> anyhow::Result<()> {
    let dir = jobs_dir(data);
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!(".{}.json.tmp", job.id));
    std::fs::write(&tmp, serde_json::to_vec_pretty(job)?)?;
    std::fs::rename(tmp, dir.join(format!("{}.json", job.id)))?;
    Ok(())
}

pub fn load_job(data: &Path, id: &str) -> Option<ExecJob> {
    if !valid_id(id) { return None; }
    let p = jobs_dir(data).join(format!("{id}.json"));
    std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok())
}

pub fn create_job(
    data: &Path,
    machine: &str,
    project_id: &str,
    project_name: &str,
    cwd: &str,
    engine: &str,
    brief: &str,
) -> anyhow::Result<ExecJob> {
    let clean_brief = brief.trim();
    if clean_brief.is_empty() {
        anyhow::bail!("job brief required");
    }
    let now = now_unix();
    let job = ExecJob {
        id: format!("job_{}", ulid::Ulid::new().to_string()[16..].to_lowercase()),
        machine: if machine.trim().is_empty() { "mac".into() } else { machine.trim().to_string() },
        project_id: project_id.trim().to_string(),
        project_name: project_name.trim().to_string(),
        cwd: cwd.trim().to_string(),
        engine: if engine.trim().is_empty() { "auto".into() } else { engine.trim().to_string() },
        brief: clean_brief.to_string(),
        status: "queued".into(),
        active_engine: None,
        handoff_from: None,
        log_tail: Vec::new(),
        output: String::new(),
        diff: String::new(),
        exit_code: None,
        created_at: now,
        updated_at: now,
    };
    save_job(data, &job)?;
    Ok(job)
}

pub fn list_jobs(data: &Path, machine: Option<&str>, status: Option<&str>, limit: usize) -> Vec<ExecJob> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(jobs_dir(data)) else { return out };
    for e in entries.flatten() {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") { continue; }
        let Ok(text) = std::fs::read_to_string(&p) else { continue };
        let Ok(j) = serde_json::from_str::<ExecJob>(&text) else { continue };
        if let Some(m) = machine.filter(|s| !s.is_empty()) {
            if !j.machine.eq_ignore_ascii_case(m) { continue; }
        }
        if let Some(st) = status.filter(|s| !s.is_empty()) {
            if !j.status.eq_ignore_ascii_case(st) { continue; }
        }
        out.push(j);
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    out.truncate(limit.clamp(1, 60));
    out
}

pub fn update_job(data: &Path, id: &str, patch: &Value) -> anyhow::Result<ExecJob> {
    let mut job = load_job(data, id).ok_or_else(|| anyhow::anyhow!("job not found: {id}"))?;
    if let Some(s) = patch["status"].as_str() {
        job.status = s.to_string();
    }
    if let Some(ae) = patch["active_engine"].as_str() {
        job.active_engine = Some(ae.to_string());
    }
    if let Some(hf) = patch["handoff_from"].as_str() {
        job.handoff_from = Some(hf.to_string());
    }
    if let Some(lines) = patch["append_logs"].as_array() {
        for l in lines {
            if let Some(s) = l.as_str() {
                job.log_tail.push(s.chars().take(240).collect());
            }
        }
        if job.log_tail.len() > 80 {
            let drop = job.log_tail.len() - 80;
            job.log_tail.drain(0..drop);
        }
    }
    if let Some(out) = patch["output"].as_str() {
        job.output = out.chars().take(12000).collect();
    }
    if let Some(diff) = patch["diff"].as_str() {
        job.diff = diff.chars().take(12000).collect();
    }
    if let Some(code) = patch["exit_code"].as_i64() {
        job.exit_code = Some(code as i32);
    }
    job.updated_at = now_unix();
    save_job(data, &job)?;
    Ok(job)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_lifecycle_and_handoff() {
        let dir = tempfile::tempdir().unwrap();
        let j = create_job(dir.path(), "mac", "ecom-mgmt", "Secondly", "~/Documents/Interfaces Inc/code/ecom-mgmt", "auto", "run tests").unwrap();
        assert_eq!(j.status, "queued");
        assert_eq!(list_jobs(dir.path(), Some("mac"), Some("queued"), 10).len(), 1);
        let j2 = update_job(dir.path(), &j.id, &json!({
            "status": "running",
            "active_engine": "codex",
            "handoff_from": "claude",
            "append_logs": ["claude hit weekly limit -> handing off to codex", "running pytest"]
        })).unwrap();
        assert_eq!(j2.handoff_from.as_deref(), Some("claude"));
        assert_eq!(j2.log_tail.len(), 2);
        let j3 = update_job(dir.path(), &j.id, &json!({"status": "done", "exit_code": 0, "output": "48/48 passed"})).unwrap();
        assert_eq!(j3.status, "done");
        assert_eq!(j3.output, "48/48 passed");
    }
}
