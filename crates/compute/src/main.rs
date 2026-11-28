//! entity-compute
//!
//!   run [--needs gpu=false,ram=2,near=backdesk] [--in FILE]... [--scorer] -- CMD...
//!   nodes                      show every node's advert
//!   advert | missing | put H | cat H | exec    (what a node answers over ssh)
//!
//! Global: --home DIR (default $ENTITY_COMPUTE_HOME or ~/.entity/compute), --node ID (default hostname).
//! Nodes are listed in <home>/nodes.json; without it the fleet is just this machine.
use anyhow::{bail, Context, Result};
use entity_compute::place::{human, Placer, Rules, Scorer};
use entity_compute::run::Runner;
use entity_compute::transport::{Fleet, Local, NodeConf, Ssh, Transport};
use entity_proto::{Job, JobState, Needs};
use std::io::{Read, Write};
use std::path::PathBuf;

fn main() {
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
            _ => bail!("unknown need {k:?} (gpu, ram, near)"),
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
            let ask = stdin_lines()?;
            serde_json::to_writer(out, &Local(local).advert(&ask)?)?;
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
            let fleet = fleet(&home, &me, &local, Box::new(Rules))?;
            for t in &fleet.nodes {
                match t.advert(&[]) {
                    Ok(n) => writeln!(out, "{}", serde_json::to_string(&n)?)?,
                    Err(e) => writeln!(out, "{}: offline ({e:#})", t.id())?,
                }
            }
        }
        "run" => {
            let needs = parse_needs(&take(&mut args, "--needs").unwrap_or_default())?;
            let scorer = args.iter().take_while(|a| *a != "--").any(|a| a == "--scorer");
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
            let job = Job { id: ulid::Ulid::new().to_string(), run: cmd, inputs, needs, env: None, cache: true, state: JobState::Queued, node: None, output: vec![] };
            let fleet = fleet(&home, &me, &local, placer)?;
            let t = std::time::Instant::now();
            let (o, p) = fleet.submit(&job)?;
            let wall = t.elapsed().as_millis();
            std::io::copy(&mut std::fs::File::open(local.blobs.path(o.output("stdout").unwrap())?)?, out)?;
            out.flush()?;
            std::io::copy(&mut std::fs::File::open(local.blobs.path(o.output("stderr").unwrap())?)?, &mut std::io::stderr())?;
            let size = |h: &str| human(local.blobs.size(h));
            match p {
                Some(p) => eprintln!("▸ ran on {} — {} — {} ms there, {wall} ms total{}", o.node, p.why, o.ms, if o.cached { " (its cache)" } else { "" }),
                None => eprintln!("▸ cache hit — computed on {} earlier, {wall} ms now, nothing re-run", o.node),
            }
            eprintln!("  key {:.20}…  exit {}", o.key, o.exit);
            for (name, h) in o.outputs.iter().filter(|(n, h)| !n.starts_with("std") || local.blobs.size(h) > 0) {
                eprintln!("  {name} = {h:.20}… ({})", size(h));
            }
            if !o.ok() {
                std::process::exit(o.exit.max(1));
            }
        }
        _ => bail!("usage: entity-compute [--home DIR] [--node ID] run|nodes|advert|missing|put|cat|exec"),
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

fn fleet<'a>(home: &std::path::Path, me: &str, local: &'a Runner, placer: Box<dyn Placer>) -> Result<Fleet<'a>> {
    let conf_path = home.join("nodes.json");
    let confs: Vec<NodeConf> = match std::fs::read(&conf_path) {
        Ok(b) => serde_json::from_slice(&b).with_context(|| format!("parse {}", conf_path.display()))?,
        Err(_) => vec![],
    };
    let mut nodes: Vec<Box<dyn Transport>> = vec![Box::new(Local(Runner::open(me, home)?))];
    for c in confs.into_iter().filter(|c| c.id != me) {
        match c.ssh {
            Some(target) => nodes.push(Box::new(Ssh { id: c.id, target, bin: c.bin, home: c.home })),
            None => eprintln!("note: node {} has no ssh target; skipped", c.id),
        }
    }
    Ok(Fleet { local, nodes, placer, log: Box::new(|m| eprintln!("  · {m}")) })
}
