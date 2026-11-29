//! `entity-connect` (also `entity connect …` / `entity import …`): run connectors.
use anyhow::{bail, Result};
use entity_connectors::conn::{self, Spec};
use entity_connectors::{land, read_health, run_once, text, Backoff, Ctx, Report};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const USAGE: &str = "usage:
  entity connect                          list connectors (connectors.json, or this machine's defaults) and their health
  entity connect <name>… | --all | --live [--watch] [--no-mirror] [--origin <o>]
      run once (or keep running: live kinds every 60 s, exports every 6 h); --live runs only live local connectors
  entity connect --kinds                  the kinds this build knows
  entity connect add <name> <kind> [path…] [--origin o] [--every s]   save an instance to connectors.json
  entity import <path> [--as <kind>] [--origin o] [--name n] [--land]
      parse an export (zip or folder) in place; --land first copies it, verified, into in/<origin>/<date> <what>/
env: ENTITY_DATA (~/.entity) · ENTITY_SELF (<data>/self) · ENTITY_IN (~/in) · ENTITY_NODE";

fn take(args: &mut Vec<String>, flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    if i + 1 >= args.len() { return None; }
    let v = args.remove(i + 1);
    args.remove(i);
    Some(v)
}

fn flag(args: &mut Vec<String>, f: &str) -> bool {
    let n = args.len();
    args.retain(|a| a != f);
    n != args.len()
}

fn specs(cx: &Ctx) -> Result<Vec<Spec>> { Ok(entity_connectors::load_config(cx)?.unwrap_or_else(conn::defaults)) }

fn span(r: &Report) -> String {
    match r.span { (Some(a), Some(b)) => format!("{}…{}", a.format("%Y-%m-%d"), b.format("%Y-%m-%d")), _ => "-".into() }
}

fn print(r: &Report) {
    let c = &r.health.last;
    println!("{:<28} {:<12} +{} new  ~{} changed  ={} same  inputs {} (skipped {} unchanged, {} not understood)  {}  {:.1}s",
        r.name, r.health.state, c.new, c.changed, c.same, c.inputs, c.skipped, c.unknown, span(r), c.ms as f64 / 1000.0);
    for (s, n) in &c.streams { println!("    {s:<40} {n}"); }
    if !r.health.error.is_empty() { println!("    error: {}", r.health.error); }
}

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut cx = Ctx::from_env();
    if flag(&mut args, "--no-events") { cx.events = false; }
    if args.iter().any(|a| a == "-h" || a == "--help") { println!("{USAGE}"); return Ok(()); }
    if flag(&mut args, "--kinds") { for (k, d) in conn::KINDS { println!("{k:<12} {d}"); } return Ok(()); }

    match args.first().map(String::as_str) {
        Some("import") => {
            args.remove(0);
            let kind = take(&mut args, "--as");
            let origin = take(&mut args, "--origin");
            let name = take(&mut args, "--name");
            let do_land = flag(&mut args, "--land");
            let [path] = args.as_slice() else { bail!("{USAGE}") };
            let mut path = PathBuf::from(path);
            if !path.exists() { bail!("{} not found", path.display()); }
            let kind = match kind { Some(k) => k, None => conn::detect(&path).map(String::from).ok_or_else(|| anyhow::anyhow!("could not tell what {} is; pass --as <kind> (see --kinds)", path.display()))? };
            let origin = origin.unwrap_or_else(|| kind.clone());
            if do_land {
                let what = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
                let dest = land::land_export(&cx.inbox_root, &origin, &what, &path)?;
                eprintln!("landed in {}", dest.display());
                path = if path.is_dir() { dest } else { dest.join(path.file_name().unwrap()) };
            }
            let name = name.unwrap_or_else(|| format!("{kind}-{}", text::slug(&path.file_stem().unwrap_or_default().to_string_lossy(), 40)));
            // an import reads a copy that already exists: never mirror it again (no replicas)
            let mut spec = Spec::new(&name, &kind, &[path], Some(origin));
            spec.mirror = Some(false);
            let c = conn::build(&spec, &cx.node)?;
            let r = run_once(&cx, c.as_ref(), Backoff::default());
            print(&r);
            if r.health.state != "ok" { std::process::exit(1); }
        }
        Some("add") => {
            args.remove(0);
            let origin = take(&mut args, "--origin");
            let every = take(&mut args, "--every").and_then(|s| s.parse().ok());
            if args.len() < 2 { bail!("{USAGE}"); }
            let mut s = Spec::new(&args[0], &args[1], &args[2..].iter().map(PathBuf::from).collect::<Vec<_>>(), origin);
            s.every = every;
            conn::build(&s, &cx.node)?;
            let mut all = entity_connectors::load_config(&cx)?.unwrap_or_default();
            all.retain(|x| x.name != s.name);
            all.push(s);
            std::fs::create_dir_all(&cx.data)?;
            std::fs::write(cx.data.join("connectors.json"), serde_json::to_vec_pretty(&serde_json::json!({"connectors": all}))?)?;
            println!("saved {}", cx.data.join("connectors.json").display());
        }
        None => {
            for s in specs(&cx)? {
                let h = read_health(&cx, &s.name);
                let lag = h.last_ok.map(|t| format!("{}m ago", (chrono::Utc::now() - t).num_minutes())).unwrap_or_else(|| "never".into());
                println!("{:<28} {:<12} {:<12} last ok {:<12} newest {}  {}", s.name, s.kind, h.state, lag,
                    h.newest_item.map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_else(|| "-".into()), if h.error.is_empty() { String::new() } else { format!("· {}", h.error) });
            }
        }
        Some(_) => {
            let watch = flag(&mut args, "--watch");
            let all = flag(&mut args, "--all");
            let live = flag(&mut args, "--live");
            let no_mirror = flag(&mut args, "--no-mirror");
            let origin = take(&mut args, "--origin");
            let known = specs(&cx)?;
            let mut chosen = select_specs(known, &args, all, live, no_mirror, origin)?;
            if chosen.is_empty() {
                if live { eprintln!("entity-connect: no live connectors found on this machine"); return Ok(()); }
                bail!("{USAGE}");
            }
            let built: Vec<(Spec, Box<dyn entity_connectors::Connector>)> = chosen.drain(..).map(|s| { let c = conn::build(&s, &cx.node)?; Ok((s, c)) }).collect::<Result<_>>()?;
            if !watch {
                let mut bad = false;
                for (_, c) in &built { let r = run_once(&cx, c.as_ref(), Backoff::default()); print(&r); bad |= r.health.state != "ok"; }
                if bad { std::process::exit(1); }
                return Ok(());
            }
            // keep going: each connector on its own clock; failures back off (2 s … 1 h, jittered)
            let mut due: HashMap<String, Instant> = HashMap::new();
            let fail = Backoff { base: Duration::from_secs(30), cap: Duration::from_secs(3600), tries: 1 };
            loop {
                for (s, c) in &built {
                    if due.get(&s.name).is_some_and(|t| Instant::now() < *t) { continue; }
                    let r = run_once(&cx, c.as_ref(), Backoff::default());
                    if r.health.last.new + r.health.last.changed > 0 || r.health.state != "ok" { print(&r); }
                    let wait = if r.health.state == "ok" { s.every() } else { s.every().max(fail.delay(r.health.failures)) };
                    due.insert(s.name.clone(), Instant::now() + wait);
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
    Ok(())
}

fn select_specs(known: Vec<Spec>, names: &[String], all: bool, live: bool, no_mirror: bool, origin: Option<String>) -> Result<Vec<Spec>> {
    let mut chosen: Vec<Spec> = if live {
        let from_known: Vec<Spec> = known.into_iter().filter(|s| s.live()).collect();
        if from_known.is_empty() { conn::defaults() } else { from_known }
    } else if all {
        known
    } else {
        names.iter().map(|n| known.iter().find(|s| &s.name == n).cloned()
            .or_else(|| conn::KINDS.iter().any(|(k, _)| k == n).then(|| Spec::new(n, n, &[], None)))
            .ok_or_else(|| anyhow::anyhow!("no connector named {n:?} (see `entity connect`)"))).collect::<Result<_>>()?
    };
    for s in &mut chosen {
        if no_mirror { s.mirror = Some(false); }
        if let Some(o) = &origin { s.origin = Some(o.clone()); }
    }
    Ok(chosen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_filters_and_applies_overrides() {
        let known = vec![
            Spec::new("takeout-1", "takeout", &[], None),
            Spec::new("claude-code", "claude-code", &[], None),
            Spec::new("chrome", "chrome", &[], None),
        ];
        let got = select_specs(known, &[], false, true, true, Some("mac".into())).unwrap();
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|s| s.live() && s.mirror == Some(false) && s.origin.as_deref() == Some("mac")));
    }
}
