//! `entity setup telegram`: write `secrets/telegram` + `secrets/telegram_allow`, checked against the Bot API.
//!
//! 1. The token is checked with `getMe` (prints the bot's @name).
//! 2. The owner's numeric user id is given, or found by asking them to message the bot once
//!    (read with `getUpdates`; that message is then marked as seen so it does not wake the mind).
//!
//! Nothing is ever sent to anyone.
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

/// What setup wrote.
#[derive(Debug, Clone, PartialEq)]
pub struct Done { pub bot: String, pub allow: Vec<i64> }

/// Talks to the person running setup: `ask` shows a prompt and returns their answer, `say` shows a line.
pub trait Prompt {
    fn ask(&mut self, q: &str) -> String;
    fn say(&mut self, line: &str);
}

/// Prompts on the terminal.
pub struct Terminal;

impl Prompt for Terminal {
    fn ask(&mut self, q: &str) -> String {
        use std::io::Write;
        print!("{q}");
        let _ = std::io::stdout().flush();
        let mut s = String::new();
        let _ = std::io::stdin().read_line(&mut s);
        s.trim().to_string()
    }
    fn say(&mut self, line: &str) { println!("{line}"); }
}

/// Write a secret file readable only by the owner.
pub fn write_secret(data: &Path, name: &str, value: &str) -> anyhow::Result<()> {
    let dir = data.join("secrets");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(name);
    std::fs::write(&path, format!("{}\n", value.trim()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

async fn call(http: &reqwest::Client, api: &str, token: &str, method: &str, q: &[(&str, String)]) -> anyhow::Result<Value> {
    let res: Value = http.get(format!("{api}/bot{token}/{method}")).query(q).send().await?.json().await?;
    anyhow::ensure!(res["ok"] == true, "{method}: {}", res["description"].as_str().unwrap_or("not ok"));
    Ok(res["result"].clone())
}

/// Run Telegram setup. `api` is the Bot API base (the real one, or a mock in tests);
/// `wait_s` is how long one wait for the owner's first message lasts (long poll), tried 6 times.
pub async fn telegram(data: &Path, api: &str, token: Option<String>, user: Option<i64>, wait_s: u64, p: &mut dyn Prompt) -> anyhow::Result<Done> {
    let api = api.trim_end_matches('/');
    let token = match token {
        Some(t) => t,
        None => {
            p.say("1. In Telegram, open @BotFather, send /newbot, pick a name. It replies with a token.");
            p.ask("Paste the bot token: ")
        }
    };
    let token = token.trim().to_string();
    anyhow::ensure!(token.contains(':') && !token.contains(char::is_whitespace), "that does not look like a bot token (it has the form 123456:ABC-…)");
    let http = crate::http(Duration::from_secs(wait_s + 20));
    let me = call(&http, api, &token, "getMe", &[]).await
        .map_err(|e| anyhow::anyhow!("Telegram did not accept the token ({e})"))?;
    let bot = me["username"].as_str().unwrap_or("your bot").to_string();
    p.say(&format!("Token works: this is @{bot}."));

    let user = match user {
        Some(u) => u,
        None => {
            let typed = p.ask("Your numeric Telegram user id (press Enter to find it by messaging the bot): ");
            match typed.parse::<i64>() {
                Ok(u) => u,
                Err(_) => find_owner(&http, data, api, &token, &bot, wait_s, p).await?,
            }
        }
    };
    let mut allow: Vec<i64> = std::fs::read_to_string(data.join("secrets/telegram_allow")).unwrap_or_default()
        .split_whitespace().filter_map(|x| x.parse().ok()).collect();
    if !allow.contains(&user) { allow.push(user); }
    write_secret(data, "telegram", &token)?;
    write_secret(data, "telegram_allow", &allow.iter().map(|u| u.to_string()).collect::<Vec<_>>().join("\n"))?;
    p.say(&format!("Done. Wrote secrets/telegram and secrets/telegram_allow ({}).", allow.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(", ")));
    p.say(&format!("Start `entity run`: messages to @{bot} from these ids become things on screen; replies go out only after you choose."));
    Ok(Done { bot, allow })
}

/// Wait for one private message to the bot and take its sender as the owner (after asking).
async fn find_owner(http: &reqwest::Client, data: &Path, api: &str, token: &str, bot: &str, wait_s: u64, p: &mut dyn Prompt) -> anyhow::Result<i64> {
    p.say(&format!("2. Now send any message to @{bot} from your own Telegram account. Waiting…"));
    let mut offset: i64 = 0;
    for _ in 0..6 {
        let updates = call(http, api, token, "getUpdates", &[("offset", offset.to_string()), ("timeout", wait_s.to_string()),
            ("allowed_updates", r#"["message"]"#.into())]).await?;
        for u in updates.as_array().into_iter().flatten() {
            if let Some(id) = u["update_id"].as_i64() { offset = offset.max(id + 1); }
            let m = &u["message"];
            let (Some(id), Some("private")) = (m["from"]["id"].as_i64(), m["chat"]["type"].as_str()) else { continue };
            let name = [m["from"]["first_name"].as_str(), m["from"]["last_name"].as_str()].into_iter().flatten().collect::<Vec<_>>().join(" ");
            let handle = m["from"]["username"].as_str().map(|u| format!(" @{u}")).unwrap_or_default();
            let yes = p.ask(&format!("Got a message from {name}{handle} (id {id}). Is that you? [Y/n] "));
            if yes.is_empty() || yes.to_lowercase().starts_with('y') {
                // Mark everything so far as seen, on Telegram and in the sense's cursor.
                let _ = call(http, api, token, "getUpdates", &[("offset", offset.to_string()), ("timeout", "0".into())]).await;
                crate::Ctx::new(data, "setup").save_state("telegram.offset", &offset.to_string());
                return Ok(id);
            }
        }
    }
    anyhow::bail!("no message arrived; run `entity setup telegram` again, or pass --user <your id>")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{Path as AxPath, Query};
    use axum::routing::get;
    use axum::{Json, Router};
    use serde_json::json;
    use std::collections::HashMap;

    struct Script(Vec<String>, Vec<String>);
    impl Prompt for Script {
        fn ask(&mut self, q: &str) -> String { self.1.push(q.into()); self.0.remove(0) }
        fn say(&mut self, l: &str) { self.1.push(l.into()); }
    }

    async fn mock() -> String {
        let app = Router::new()
            .route("/{bot}/getMe", get(|AxPath(bot): AxPath<String>| async move {
                if bot == "bot1:GOOD" { Json(json!({"ok": true, "result": {"id": 1, "is_bot": true, "username": "entity_test_bot"}})) }
                else { Json(json!({"ok": false, "description": "Unauthorized"})) }
            }))
            .route("/{bot}/getUpdates", get(|Query(q): Query<HashMap<String, String>>| async move {
                let offset: i64 = q["offset"].parse().unwrap();
                let r = if offset <= 5 { json!([{"update_id": 5, "message": {"message_id": 1, "from": {"id": 4242, "first_name": "Owner"},
                    "chat": {"id": 4242, "type": "private"}, "text": "hi"}}]) } else { json!([]) };
                Json(json!({"ok": true, "result": r}))
            }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn finds_the_owner_by_their_first_message() {
        let t = tempfile::tempdir().unwrap();
        let api = mock().await;
        let mut p = Script(vec!["1:GOOD".into(), "".into(), "y".into()], vec![]);
        let done = telegram(t.path(), &api, None, None, 0, &mut p).await.unwrap();
        assert_eq!(done, Done { bot: "entity_test_bot".into(), allow: vec![4242] });
        assert_eq!(std::fs::read_to_string(t.path().join("secrets/telegram")).unwrap(), "1:GOOD\n");
        assert_eq!(std::fs::read_to_string(t.path().join("secrets/telegram_allow")).unwrap(), "4242\n");
        assert_eq!(crate::Ctx::new(t.path(), "x").load_state("telegram.offset").as_deref(), Some("6"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(t.path().join("secrets/telegram")).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[tokio::test]
    async fn given_id_and_bad_token() {
        let t = tempfile::tempdir().unwrap();
        let api = mock().await;
        let mut p = Script(vec![], vec![]);
        let done = telegram(t.path(), &api, Some("1:GOOD".into()), Some(7), 0, &mut p).await.unwrap();
        assert_eq!(done.allow, vec![7]);
        // A second owner id is added, not replacing the first.
        telegram(t.path(), &api, Some("1:GOOD".into()), Some(8), 0, &mut p).await.unwrap();
        assert_eq!(std::fs::read_to_string(t.path().join("secrets/telegram_allow")).unwrap(), "7\n8\n");
        let e = telegram(t.path(), &api, Some("1:BAD".into()), Some(7), 0, &mut p).await.unwrap_err();
        assert!(e.to_string().contains("did not accept"), "{e}");
        assert!(telegram(t.path(), &api, Some("nonsense".into()), Some(7), 0, &mut p).await.is_err());
    }
}
