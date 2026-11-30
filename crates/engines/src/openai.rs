//! OpenAI-compatible `/v1/chat/completions` HTTP driver for local and uncensored models
//! (`ollama`, `llama.cpp`, `vllm`, `mlx_lm.server`, OpenRouter, Venice, etc.).
//!
//! Model selectors in `by_name`:
//! - `ollama[:<model>]` → `ENTITY_OLLAMA_URL` or `http://127.0.0.1:11434/v1`
//! - `local[:<model>]`  → `ENTITY_LOCAL_URL` or `http://127.0.0.1:8080/v1`
//! - `openai[:<model>]` → `ENTITY_OPENAI_URL` or `https://api.openai.com/v1`
//!
//! Optional API key: `ENTITY_OPENAI_KEY` (or `OPENAI_API_KEY`). Local endpoints need no key.
use crate::{classify, line, Engine, EngineError, Run, Task};
use entity_proto::LineType;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc;

pub struct OpenAiCompat {
    pub label: String,
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
}

fn env_nonempty(k: &str) -> Option<String> {
    std::env::var(k).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn init_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

impl OpenAiCompat {
    pub fn from_spec(kind: &str, model: Option<String>) -> Self {
        let (default_url, url_env, model_env, default_model) = match kind {
            "ollama" => ("http://127.0.0.1:11434/v1", "ENTITY_OLLAMA_URL", "ENTITY_OLLAMA_MODEL", "llama3.2"),
            "local" => ("http://127.0.0.1:8080/v1", "ENTITY_LOCAL_URL", "ENTITY_LOCAL_MODEL", "local"),
            _ => ("https://api.openai.com/v1", "ENTITY_OPENAI_URL", "ENTITY_OPENAI_MODEL", "default"),
        };
        let base_url = env_nonempty(url_env)
            .or_else(|| if kind != "openai" { None } else { env_nonempty("OPENAI_BASE_URL") })
            .unwrap_or_else(|| default_url.into())
            .trim_end_matches('/')
            .to_string();
        let model = model.filter(|m| !m.trim().is_empty())
            .or_else(|| env_nonempty(model_env))
            .unwrap_or_else(|| default_model.into());
        let api_key = env_nonempty("ENTITY_OPENAI_KEY").or_else(|| env_nonempty("OPENAI_API_KEY"));
        Self { label: kind.to_string(), base_url, model, api_key }
    }

    fn client(&self, timeout: Duration) -> Result<reqwest::Client, String> {
        init_tls();
        reqwest::Client::builder().timeout(timeout).build().map_err(|e| format!("http client: {e}"))
    }

    fn is_local_url(&self) -> bool {
        let u = self.base_url.to_lowercase();
        u.starts_with("http://127.0.0.1") || u.starts_with("http://localhost") || u.starts_with("http://[::1]")
    }
}

impl Engine for OpenAiCompat {
    fn name(&self) -> String { format!("{}:{}", self.label, self.model) }

    fn ready(&self) -> Result<(), String> {
        if !self.is_local_url() && self.api_key.is_none() && self.base_url.contains("api.openai.com") {
            return Err("ENTITY_OPENAI_KEY / OPENAI_API_KEY is not set".into());
        }
        // Quick reachability check on `/models` for local servers (avoid hanging if ollama/llama.cpp isn't running).
        if self.is_local_url() {
            let url = format!("{}/models", self.base_url);
            let client = self.client(Duration::from_secs(2))?;
            let mut req = client.get(&url);
            if let Some(k) = &self.api_key { req = req.bearer_auth(k); }
            let res = match tokio::runtime::Handle::try_current() {
                Ok(h) => tokio::task::block_in_place(|| h.block_on(req.send())),
                Err(_) => tokio::runtime::Runtime::new()
                    .map_err(|e| format!("runtime: {e}"))?
                    .block_on(req.send()),
            };
            return match res {
                Ok(_) => Ok(()),
                Err(e) => Err(format!("{} unreachable at {}: {e}", self.name(), self.base_url)),
            };
        }
        Ok(())
    }

    fn run(&self, task: Task) -> Run {
        let (tx, rx) = mpsc::channel(16);
        let engine = self.name();
        let url = format!("{}/chat/completions", self.base_url);
        let model = self.model.clone();
        let api_key = self.api_key.clone();
        let client_res = self.client(Duration::from_secs(300));
        let (system, user) = task.prompt();

        tokio::spawn(async move {
            let client = match client_res {
                Ok(c) => c,
                Err(message) => { let _ = tx.send(Err(EngineError::Failed { engine, message })).await; return; }
            };
            let mut messages = Vec::new();
            if !system.trim().is_empty() {
                messages.push(json!({"role": "system", "content": system}));
            }
            messages.push(json!({"role": "user", "content": user}));
            let payload = json!({
                "model": model,
                "messages": messages,
                "stream": false,
            });
            let mut req = client.post(&url).json(&payload);
            if let Some(k) = &api_key { req = req.bearer_auth(k); }

            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    let err = if e.is_connect() {
                        EngineError::Missing { engine, message: format!("cannot connect to {url}: {e}") }
                    } else {
                        EngineError::Failed { engine, message: e.to_string() }
                    };
                    let _ = tx.send(Err(err)).await;
                    return;
                }
            };

            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                let msg = serde_json::from_str::<Value>(&body).ok()
                    .and_then(|v| v["error"]["message"].as_str().map(String::from))
                    .unwrap_or_else(|| format!("HTTP {}: {}", status.as_u16(), body.chars().take(400).collect::<String>()));
                let err = if status.as_u16() == 429 {
                    EngineError::Limited { engine, message: msg, resets_at: None }
                } else {
                    classify(&engine, msg)
                };
                let _ = tx.send(Err(err)).await;
                return;
            }

            let v: Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(e) => {
                    let _ = tx.send(Err(EngineError::Failed { engine, message: format!("bad json response: {e}") })).await;
                    return;
                }
            };

            let text = v["choices"][0]["message"]["content"].as_str().unwrap_or_default().to_string();
            let _ = tx.send(Ok(line(&task, &engine, LineType::Text, json!(text)))).await;
            let mut done = json!({"text": text});
            if !v["usage"].is_null() { done["usage"] = v["usage"].clone(); }
            let _ = tx.send(Ok(line(&task, &engine, LineType::Done, done))).await;
        });
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{by_name, finish, Part};
    use axum::{http::StatusCode, routing::{get, post}, Json, Router};

    #[test]
    fn by_name_routes_local_ollama_openai() {
        assert_eq!(by_name("local:qwen-uncensored").name(), "local:qwen-uncensored");
        assert_eq!(by_name("ollama:dolphin-mistral").name(), "ollama:dolphin-mistral");
        assert_eq!(by_name("openai:meta-llama/llama-3.3-70b").name(), "openai:meta-llama/llama-3.3-70b");
    }

    #[tokio::test]
    async fn completions_and_rate_limit_work_against_mock_http() {
        let app = Router::new()
            .route("/v1/models", get(|| async { Json(json!({"data": [{"id": "dolphin"}]})) }))
            .route("/v1/chat/completions", post(|Json(req): Json<Value>| async move {
                let model = req["model"].as_str().unwrap_or_default();
                if model == "limited" {
                    return (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error": {"message": "rate limit exceeded"}})));
                }
                let sys = req["messages"][0]["content"].as_str().unwrap_or_default();
                let usr = req["messages"][1]["content"].as_str().unwrap_or_default();
                assert!(sys.contains("rules"));
                assert!(usr.contains("say hi"));
                (StatusCode::OK, Json(json!({
                    "choices": [{"message": {"role": "assistant", "content": "{\"say\":\"hello from local\"}"}}],
                    "usage": {"prompt_tokens": 12, "completion_tokens": 5}
                })))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });

        let eng = OpenAiCompat {
            label: "local".into(),
            base_url: format!("http://{addr}/v1"),
            model: "dolphin".into(),
            api_key: Some("test-key".into()),
        };
        let task = Task {
            agent: "mind".into(),
            brief: "say hi".into(),
            context: vec![Part::stable("rules", "be brief")],
            ..Default::default()
        };
        let mut lines = vec![];
        let (text, _) = finish(eng.run(task.clone()), |l| lines.push(l.clone())).await.unwrap();
        assert_eq!(text, "{\"say\":\"hello from local\"}");
        assert!(lines.iter().any(|l| l.r#type == LineType::Done && l.content["usage"]["completion_tokens"] == 5));

        let lim = OpenAiCompat { model: "limited".into(), ..eng };
        let err = finish(lim.run(task), |_| {}).await.unwrap_err();
        assert!(matches!(err, EngineError::Limited { .. }), "429 maps to Limited, got {err:?}");
    }
}
