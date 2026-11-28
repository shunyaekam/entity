//! entity-compute
//!
//!   run [--needs gpu=false,ram=2,near=backdesk,kind=batch] [--in FILE]... [--scorer] [--no-cache] -- CMD...
//!   nodes                      show every node's live advert
//!   serve                      answer compute.* over the wire (iroh) until Ctrl-C
//!   pair | accept TICKET       pair this node's wire identity with another's
//!   advert | missing | put H | cat H | exec    (what a node answers over ssh)
//!
//! Global: --home DIR (default $ENTITY_COMPUTE_HOME or ~/.entity/compute), --node ID (default hostname).
//! Nodes are listed in <home>/nodes.json; without it the fleet is just this machine.
//! The wire identity (key, peers, blob store) lives in <home>/wire, so one `serve` per home.
use anyhow::{bail, Context, Result};
use entity_compute::place::{human, Placer, Rules, Scorer};
use entity_compute::run::Runner;
use entity_compute::transport::{cached_here, Fleet, Local, NodeConf, Ssh, Transport};
use entity_compute::wire::{find_peer, Wire};
use entity_proto::{Job, JobState, Needs, WorkKind};
use std::sync::Arc;
use std::io::{Read, Write};
use std::path::PathBuf;

fn main() {
    // RUST_LOG=iroh=debug shows what the wire is doing.
    if std::env::var_os("RUST_LOG").is_some() {
        tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).with_writer(std::io::stderr).init();
    }
    if let Err(e) = real_main() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn stdin_lines() -> Result<Vec<String>> {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s)?;
    Ok(s.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
}

fn hostname() -> String {
    let h = std::process::Command::new("hostname").arg("-s").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_lowercase()).unwrap_or_default();
    if h.is_empty() { "local".into() } else { h }
}

fn parse_needs(s: &str) -> Result<Needs> {
    let mut n = Needs::default();
    for kv in s.split(',').filter(|s| !s.is_empty()) {
        let (k, v) = kv.split_once('=').with_context(|| format!("bad need {kv:?}, want k=v"))?;
        match k {
            "gpu" => n.gpu = v.parse()?,
            "ram" | "ram_gb" => n.ram_gb = v.parse()?,
            "near" => n.near = Some(v.into()),
            "kind" => n.kind = Some(serde_json::from_value::<WorkKind>(serde_json::json!(v)).with_context(|| format!("kind {v:?}: realtime|interactive|session|batch"))?),
            _ => bail!("unknown need {k:?} (gpu, ram, near, kind)"),
        }
    }
    Ok(n)
}

fn real_main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let home: PathBuf = take(&mut args, "--home")
        .map(|h| PathBuf::from(shellexpand(&h)))
        .or_else(|| std::env::var_os("ENTITY_COMPUTE_HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".entity/compute"));
    let me = take(&mut args, "--node").unwrap_or_else(hostname);
    let local = Runner::open(&me, &home)?;
    let sub = if args.is_empty() { String::new() } else { args.remove(0) };
    let out = &mut std::io::stdout();
    match sub.as_str() {
        // --- node side (called over ssh) ---
        "advert" => {
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s)?;
            let ask = if s.trim().is_empty() { Default::default() } else { serde_json::from_str(&s)? };
            serde_json::to_writer(out, &Local(local).advert(&ask)?)?;
        }
        // --- wire ---
        "serve" => {
            let rt = runtime()?;
            rt.block_on(async {
                let node = entity_wire::Node::start_with(&home, entity_wire::Options { accept_push: true }).await?;
                entity_compute::wire::serve(&node, &me, home.clone())?;
                tokio::time::timeout(std::time::Duration::from_secs(10), node.endpoint.online()).await.ok();
                eprintln!("compute node {me} serving over the wire as {} ({} peers)", node.id(), node.peers().len());
                tokio::signal::ctrl_c().await?;
                node.shutdown().await;
                anyhow::Ok(())
            })?;
        }
        "pair" => {
            let rt = runtime()?;
            rt.block_on(async {
                let node = entity_wire::Node::start(&home).await?;
                println!("{}", node.pair_ticket().await);
                eprintln!("on the other node: entity-compute accept <ticket>   (waiting...)");
                node.paired.notified().await;
                eprintln!("paired: {:?}", node.peers().iter().map(|p| &p.name).collect::<Vec<_>>());
                node.shutdown().await;
                anyhow::Ok(())
            })?;
        }
        "accept" => {
            let t = args.first().context("accept TICKET")?.clone();
            let rt = runtime()?;
            rt.block_on(async {
                let node = entity_wire::Node::start(&home).await?;
                let p = node.accept(&t).await?;
                eprintln!("paired with {} ({})", p.name, p.id);
                node.shutdown().await;
                anyhow::Ok(())
            })?;
        }
        "missing" => {
            for h in stdin_lines()?.into_iter().filter(|h| !local.blobs.has(h)) {
                writeln!(out, "{h}")?;
            }
        }
        "put" => {
            let h = args.first().context("put HASH")?;
            if !local.blobs.has(h) {
                local.blobs.put_verified(h, std::io::stdin().lock())?;
            }
        }
        "cat" => {
            let h = args.first().context("cat HASH")?;
            std::io::copy(&mut std::fs::File::open(local.blobs.path(h)?).with_context(|| format!("{h} not held"))?, out)?;
        }
        "exec" => {
            let job: Job = serde_json::from_reader(std::io::stdin().lock())?;
            serde_json::to_writer(out, &local.run(&job)?)?;
        }
        // --- user side ---
        "nodes" => {
            let w = WireCtx::start(&home)?;
            let fleet = fleet(&home, &me, &local, Box::new(Rules), &w)?;
            for t in &fleet.nodes {
                match t.advert(&Default::default()) {
                    Ok(n) => writeln!(out, "{}", serde_json::to_string(&n)?)?,
                    Err(e) => writeln!(out, "{}: offline ({e:#})", t.id())?,
                }
            }
        }
        "run" => {
            let needs = parse_needs(&take(&mut args, "--needs").unwrap_or_default())?;
            let scorer = args.iter().take_while(|a| *a != "--").any(|a| a == "--scorer");
            let cache = !args.iter().take_while(|a| *a != "--").any(|a| a == "--no-cache");
            let mut inputs = vec![];
            while let Some(f) = take(&mut args, "--in") {
                inputs.push(local.blobs.put_file(f.as_ref())?);
            }
            let cmd: Vec<String> = match args.iter().position(|a| a == "--") {
                Some(i) => args[i + 1..].to_vec(),
                None => bail!("usage: entity-compute run [--needs ...] [--in FILE]... -- CMD..."),
            };
            if cmd.is_empty() {
                bail!("no command after --");
            }
            let placer: Box<dyn Placer> = if scorer { Box::new(Scorer::default()) } else { Box::new(Rules) };
            let job = Job { id: ulid::Ulid::new().to_string(), run: cmd, inputs, needs, env: None, cache, state: JobState::Queued, node: None, output: vec![] };
            let t = std::time::Instant::now();
            // A local hit needs no wire node at all.
            let (o, p, wall) = match cached_here(&local, &job) {
                Some(o) => (o, None, t.elapsed().as_millis()),
                None => {
                    let w = WireCtx::start(&home)?;
                    let (o, p) = fleet(&home, &me, &local, placer, &w)?.submit(&job)?;
                    (o, p, t.elapsed().as_millis())
                }
            };
            std::io::copy(&mut std::fs::File::open(local.blobs.path(o.output("stdout").unwrap())?)?, out)?;
            out.flush()?;
            std::io::copy(&mut std::fs::File::open(local.blobs.path(o.output("stderr").unwrap())?)?, &mut std::io::stderr())?;
            let size = |h: &str| human(local.blobs.size(h));
            match (p, o.cached) {
                (Some(p), false) => eprintln!("▸ ran on {} — {} — {} ms there, {wall} ms total", o.node, p.why, o.ms),
                (p, _) => eprintln!("▸ cache hit — computed on {} earlier, {wall} ms now, nothing re-run{}", o.node, p.map(|p| format!(" (placed on {}: same env)", p.node)).unwrap_or_default()),
            }
            eprintln!("  key {:.20}…  exit {}{}", o.key, o.exit, if job.cache { "" } else { "  (cache off)" });
            for (name, h) in o.outputs.iter().filter(|(n, h)| !n.starts_with("std") || local.blobs.size(h) > 0) {
                eprintln!("  {name} = {h:.20}… ({})", size(h));
            }
            if !o.ok() {
                std::process::exit(o.exit.max(1));
            }
        }
        _ => bail!("usage: entity-compute [--home DIR] [--node ID] run|nodes|serve|pair|accept|advert|missing|put|cat|exec"),
    }
    Ok(())
}

fn take(args: &mut Vec<String>, flag: &str) -> Option<String> {
    let i = args.iter().take_while(|a| *a != "--").position(|a| a == flag)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn shellexpand(p: &str) -> String {
    match p.strip_prefix("~/") {
        Some(rest) => format!("{}/{rest}", std::env::var("HOME").unwrap_or_default()),
        None => p.into(),
    }
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread().enable_all().build()?)
}

/// The wire node a client uses for one command (started only if nodes.json names a wire peer).
struct WireCtx {
    rt: Option<tokio::runtime::Runtime>,
    node: Option<Arc<entity_wire::Node>>,
}

impl WireCtx {
    fn start(home: &std::path::Path) -> Result<Self> {
        let rt = runtime()?;
        let wants = confs(home)?.iter().any(|c| c.via.as_deref() != Some("ssh"));
        let paired = home.join("wire/peers.json").exists();
        let node = if wants && paired { Some(rt.block_on(entity_wire::Node::start(home)).context("start wire node (is `entity-compute serve` running on this home?)")?) } else { None };
        Ok(Self { rt: Some(rt), node })
    }
    fn handle(&self) -> tokio::runtime::Handle {
        self.rt.as_ref().unwrap().handle().clone()
    }
}

impl Drop for WireCtx {
    fn drop(&mut self) {
        let rt = self.rt.take().unwrap();
        // The store closes first and fast; don't wait out QUIC draining or idle threads.
        if let Some(n) = self.node.take() {
            rt.block_on(async { tokio::time::timeout(std::time::Duration::from_millis(300), n.shutdown()).await.ok() });
        }
        rt.shutdown_timeout(std::time::Duration::from_millis(100));
    }
}

fn confs(home: &std::path::Path) -> Result<Vec<NodeConf>> {
    let conf_path = home.join("nodes.json");
    match std::fs::read(&conf_path) {
        Ok(b) => serde_json::from_slice(&b).with_context(|| format!("parse {}", conf_path.display())),
        Err(_) => Ok(vec![]),
    }
}

fn fleet<'a>(home: &std::path::Path, me: &str, local: &'a Runner, placer: Box<dyn Placer>, w: &WireCtx) -> Result<Fleet<'a>> {
    let mut nodes: Vec<Box<dyn Transport>> = vec![Box::new(Local(Runner::open(me, home)?))];
    for c in confs(home)?.into_iter().filter(|c| c.id != me) {
        let peer = w.node.as_ref().and_then(|n| find_peer(n, c.wire.as_deref().unwrap_or(&c.id)).map(|p| (n, p)));
        match (c.via.as_deref(), peer, c.ssh) {
            (Some("ssh"), _, Some(target)) | (None, None, Some(target)) => nodes.push(Box::new(Ssh { id: c.id, target, bin: c.bin, home: c.home })),
            (Some("wire") | None, Some((n, p)), _) => nodes.push(Box::new(Wire::new(&c.id, p, n.clone(), w.handle()))),
            (via, _, _) => eprintln!("note: node {} unreachable (via {}: not a paired wire peer, no ssh target); skipped", c.id, via.unwrap_or("auto")),
        }
    }
    Ok(Fleet { local, nodes, placer, log: Box::new(|m| eprintln!("  · {m}")) })
}
