//! Agent Management Science (AMS) orchestrator + Shepherd reversible runs + Graduated Standing Delegation:
//! - Decoupled Exploration (N independent explorers, zero cross-talk -> escapes idea basins / groupthink)
//! - Independent Cross-Lab Judge (reviews all candidates, re-runs checks, surfaces disagreements)
//! - Reversible run traces saved under `<data>/runs/<run_id>.json`
//! - Standing delegation rules (`<data>/delegation.json`) so low-stakes green tasks run without waking you.
use crate::{clip, Mind, WORKER_RULES, WORKER_TOOLS};
use entity_engines::{finish, Part, Task};
use entity_kernel::{Agent, AgentState, Transcript};
use entity_proto::{LineType, TranscriptLine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExplorerRecord {
    pub index: usize,
    pub frame: String,
    pub agent_id: String,
    pub model: String,
    pub ok: bool,
    pub output: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JudgeRecord {
    pub agent_id: String,
    pub model: String,
    pub ok: bool,
    pub verdict: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AmsRun {
    pub id: String,
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    pub mode: String,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub explorers: Vec<ExplorerRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judge: Option<JudgeRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DelegationRule {
    pub id: String,
    pub rule: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default = "default_true")]
    pub auto: bool,
    pub created_at: i64,
}

fn default_true() -> bool { true }
fn now_unix() -> i64 { chrono::Utc::now().timestamp() }

fn save_run(data: &Path, run: &AmsRun) {
    let dir = data.join("runs");
    if std::fs::create_dir_all(&dir).is_err() { return; }
    let tmp = dir.join(format!(".{}.json.tmp", run.id));
    if let Ok(bytes) = serde_json::to_vec_pretty(run) {
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(tmp, dir.join(format!("{}.json", run.id)));
        }
    }
}

pub fn list_runs(data: &Path, limit: usize) -> Vec<AmsRun> {
    let dir = data.join("runs");
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return out };
    for e in entries.flatten() {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") { continue; }
        if let Ok(text) = std::fs::read_to_string(&p) {
            if let Ok(r) = serde_json::from_str::<AmsRun>(&text) {
                out.push(r);
            }
        }
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    out.truncate(limit.clamp(1, 50));
    out
}

/// Pick an independent judge model from a different provider when available (anti-sycophancy).
pub fn pick_judge_model(explorer_model: &str, requested: Option<&str>, mind: &Mind) -> String {
    if let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        if (mind.pick)(req).ready().is_ok() {
            return req.to_string();
        }
    }
    let low = explorer_model.to_ascii_lowercase();
    let candidates: &[&str] = if low.contains("claude") || low.contains("sonnet") || low.contains("opus") || low.contains("haiku") {
        &["codex", "gemini", "claude"]
    } else if low.contains("codex") || low.contains("gpt") {
        &["claude", "gemini", "codex"]
    } else {
        &["claude", "codex", "gemini"]
    };
    for c in candidates {
        if !low.contains(c) && (mind.pick)(c).ready().is_ok() {
            return (*c).to_string();
        }
    }
    explorer_model.to_string()
}

const EXPLORER_FRAMES: &[(&str, &str)] = &[
    ("First-principles", "Solve from minimal first principles. Ignore conventional assumptions; prefer the simplest exact mechanism with verifiable checks."),
    ("Adversarial", "Attack the obvious approach first. Find edge cases, hidden failure modes, or alternative hypotheses that could beat the default answer."),
    ("Empirical", "Inspect real files, run concrete checks/tests/data queries first, and build strictly from measured evidence."),
    ("Synthesis", "Explore an unconventional cross-domain framing and verify whether it beats standard baselines."),
];

/// Launch an AMS Explore -> Cross-Lab Judge run in the background.
pub fn start_run(
    mind: Arc<Mind>,
    goal: String,
    node: Option<String>,
    explorers: usize,
    mode: String,
    judge_model: Option<String>,
) -> String {
    let n = explorers.clamp(2, 4);
    let run_id = format!("ams_{}", ulid::Ulid::new().to_string()[16..].to_lowercase());
    let now = now_unix();
    let mut run = AmsRun {
        id: run_id.clone(),
        goal: goal.clone(),
        node: node.clone(),
        mode: if mode.trim().is_empty() { "explore_judge".into() } else { mode },
        status: "exploring".into(),
        created_at: now,
        updated_at: now,
        explorers: Vec::new(),
        judge: None,
    };
    save_run(&mind.k.data, &run);
    let _ = mind.k.emit(mind.k.event(
        "ams",
        "ams.started",
        json!({"run_id": run_id, "goal": goal, "node": node, "explorers": n}),
    ));
    if let Some(ref nd) = node {
        mind.mark(nd, 1, true);
    }

    let run_id_bg = run_id.clone();
    tokio::spawn(async move {
        let cwd = mind.k.data.join("work");
        let base_model = mind.worker_model.clone();

        // Phase 1: Decoupled parallel explorers (strictly isolated, zero cross-talk)
        let mut handles = Vec::with_capacity(n);
        for i in 0..n {
            let (frame_name, frame_instr) = EXPLORER_FRAMES[i % EXPLORER_FRAMES.len()];
            let agent_id = format!("{}_e{}", run_id_bg, i + 1);
            let eng = (mind.pick)(&base_model);
            let eng_name = eng.name();
            let k = mind.k.clone();
            let cwd_i = cwd.clone();
            let goal_i = goal.clone();
            let run_parent = run_id_bg.clone();
            handles.push(tokio::spawn(async move {
                k.register(Agent {
                    id: agent_id.clone(),
                    parent: Some(run_parent.clone()),
                    model: eng_name.clone(),
                    state: AgentState::Running,
                });
                let brief = format!(
                    "AMS Decoupled Explorer {}/{} [{}].\nWork completely independently (do not assume any consensus).\n\
                     Directive: {}\n\
                     Before concluding, question one of your own assumptions and run a concrete check.\n\nGoal:\n{}",
                    i + 1, n, frame_name, frame_instr, goal_i
                );
                let mut tr = Transcript::open(&k.data, &agent_id).ok();
                if let Some(ref mut t) = tr {
                    let _ = t.write(&TranscriptLine {
                        time: entity_proto::now(),
                        agent: agent_id.clone(),
                        parent: Some(run_parent.clone()),
                        model: eng_name.clone(),
                        r#type: LineType::Spawn,
                        content: json!({"brief": brief, "frame": frame_name}),
                        fork_at: None,
                    });
                }
                let task = Task {
                    agent: agent_id.clone(),
                    parent: Some(run_parent),
                    brief,
                    context: vec![Part::stable("rules", WORKER_RULES)],
                    tools: WORKER_TOOLS.iter().map(|s| s.to_string()).collect(),
                    cwd: Some(cwd_i),
                    resume: None,
                    fork: false,
                };
                let res = finish(eng.run(task), |l| {
                    if let Some(ref mut t) = tr { let _ = t.write(l); }
                })
                .await;
                let (ok, output) = match res {
                    Ok((text, _)) => (true, clip(&text, 3500)),
                    Err(e) => (false, format!("error: {e}")),
                };
                k.set_state(&agent_id, if ok { AgentState::Done } else { AgentState::Failed });
                ExplorerRecord {
                    index: i + 1,
                    frame: frame_name.to_string(),
                    agent_id,
                    model: eng_name,
                    ok,
                    output,
                }
            }));
        }

        let mut explorer_results = Vec::new();
        for h in handles {
            if let Ok(rec) = h.await {
                explorer_results.push(rec);
            }
        }
        explorer_results.sort_by_key(|r| r.index);
        run.explorers = explorer_results;
        run.status = "judging".into();
        run.updated_at = now_unix();
        save_run(&mind.k.data, &run);

        // Phase 2: Independent Cross-Lab Judge
        let judge_sel = pick_judge_model(&base_model, judge_model.as_deref(), &mind);
        let judge_eng = (mind.pick)(&judge_sel);
        let judge_eng_name = judge_eng.name();
        let judge_id = format!("{}_judge", run_id_bg);
        mind.k.register(Agent {
            id: judge_id.clone(),
            parent: Some(run_id_bg.clone()),
            model: judge_eng_name.clone(),
            state: AgentState::Running,
        });

        let mut dossier = String::new();
        for ex in &run.explorers {
            dossier.push_str(&format!(
                "\n=== CANDIDATE {} ({} · {} · ok={}) ===\n{}\n",
                ex.index, ex.frame, ex.model, ex.ok, ex.output
            ));
        }
        let judge_brief = format!(
            "You are the Independent AMS Judge. You did not take part in exploration.\n\
             1. Compare all candidates below critically.\n\
             2. Explicitly name where candidates disagree and re-run the decisive check/verification if tools help.\n\
             3. Return a concise verdict: winning candidate (or synthesis), concrete evidence, and any open risk.\n\n\
             Goal:\n{}\n{}",
            run.goal, dossier
        );
        let mut jtr = Transcript::open(&mind.k.data, &judge_id).ok();
        let jtask = Task {
            agent: judge_id.clone(),
            parent: Some(run_id_bg.clone()),
            brief: judge_brief,
            context: vec![Part::stable("rules", WORKER_RULES)],
            tools: WORKER_TOOLS.iter().map(|s| s.to_string()).collect(),
            cwd: Some(cwd),
            resume: None,
            fork: false,
        };
        let jres = finish(judge_eng.run(jtask), |l| {
            if let Some(ref mut t) = jtr { let _ = t.write(l); }
        })
        .await;
        let (jok, verdict) = match jres {
            Ok((text, _)) => (true, clip(&text, 4000)),
            Err(e) => (false, format!("judge error: {e}")),
        };
        mind.k.set_state(&judge_id, if jok { AgentState::Done } else { AgentState::Failed });

        run.judge = Some(JudgeRecord {
            agent_id: judge_id,
            model: judge_eng_name.clone(),
            ok: jok,
            verdict: verdict.clone(),
        });
        run.status = if jok { "done" } else { "failed" }.into();
        run.updated_at = now_unix();
        save_run(&mind.k.data, &run);

        if let Some(ref nd) = run.node {
            mind.mark(nd, -1, jok);
        }
        let _ = mind.k.emit(mind.k.event(
            "ams",
            "ams.done",
            json!({
                "run_id": run.id,
                "goal": run.goal,
                "node": run.node,
                "ok": jok,
                "explorers": run.explorers.len(),
                "judge_model": judge_eng_name,
                "verdict": verdict,
            }),
        ));
    });

    run_id
}

// --- Graduated Standing Delegation (`delegation.json`) ---

pub fn list_delegations(data: &Path) -> Vec<DelegationRule> {
    let p = data.join("delegation.json");
    std::fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_delegations(data: &Path, rules: &[DelegationRule]) -> anyhow::Result<()> {
    let tmp = data.join(".delegation.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(rules)?)?;
    std::fs::rename(tmp, data.join("delegation.json"))?;
    Ok(())
}

pub fn upsert_delegation(data: &Path, id: Option<&str>, rule: &str, scope: &str, auto: bool) -> anyhow::Result<DelegationRule> {
    let clean_rule = rule.trim();
    if clean_rule.is_empty() {
        anyhow::bail!("delegation rule text required");
    }
    let mut rules = list_delegations(data);
    let rid = id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("del_{}", ulid::Ulid::new().to_string()[18..].to_lowercase()));
    let entry = DelegationRule {
        id: rid.clone(),
        rule: clean_rule.to_string(),
        scope: scope.trim().to_string(),
        auto,
        created_at: now_unix(),
    };
    if let Some(existing) = rules.iter_mut().find(|r| r.id == rid) {
        *existing = entry.clone();
    } else {
        rules.push(entry.clone());
    }
    save_delegations(data, &rules)?;
    Ok(entry)
}

pub fn delete_delegation(data: &Path, id: &str) -> anyhow::Result<bool> {
    let mut rules = list_delegations(data);
    let before = rules.len();
    rules.retain(|r| r.id != id.trim());
    if rules.len() != before {
        save_delegations(data, &rules)?;
        return Ok(true);
    }
    Ok(false)
}

pub fn delegation_prompt_block(data: &Path) -> Option<String> {
    let rules = list_delegations(data);
    if rules.is_empty() {
        return None;
    }
    let lines: Vec<String> = rules
        .iter()
        .map(|r| {
            format!(
                "- [{} | {}] {} (id:{})",
                if r.auto { "AUTO" } else { "ASK ✓" },
                if r.scope.is_empty() { "global" } else { &r.scope },
                r.rule,
                r.id
            )
        })
        .collect();
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegation_crud_and_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let r = upsert_delegation(dir.path(), Some("green-merge"), "Auto-ship low-LOC changes when all tests pass", "code", true).unwrap();
        assert_eq!(r.id, "green-merge");
        let block = delegation_prompt_block(dir.path()).unwrap();
        assert!(block.contains("[AUTO | code]"));
        assert!(delete_delegation(dir.path(), "green-merge").unwrap());
        assert!(delegation_prompt_block(dir.path()).is_none());
    }

    #[test]
    fn run_persistence_lists_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let r1 = AmsRun {
            id: "ams_1".into(), goal: "g1".into(), node: None, mode: "explore_judge".into(),
            status: "done".into(), created_at: 10, updated_at: 10, explorers: vec![], judge: None,
        };
        let r2 = AmsRun {
            id: "ams_2".into(), goal: "g2".into(), node: Some("n".into()), mode: "explore_judge".into(),
            status: "done".into(), created_at: 20, updated_at: 25, explorers: vec![], judge: None,
        };
        save_run(dir.path(), &r1);
        save_run(dir.path(), &r2);
        let list = list_runs(dir.path(), 10);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "ams_2");
    }
}
