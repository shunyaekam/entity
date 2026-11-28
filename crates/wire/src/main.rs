//! entity-wire CLI. `serve` runs the node and listens on `<data>/wire/ctl.sock`;
//! other commands go through that socket when a node is running, or start one in-process.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Result};
use entity_wire::{load_config, load_key, load_peers, Node, Paths};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

const USAGE: &str = "usage: entity-wire [--data DIR] <command>
  id                      print this node's id
  pair                    print a one-time ticket for another node
  accept <ticket>         pair with the node that printed the ticket
  serve                   run the node (blobs, event-log sync, rpc)
  add <file>              serve a local file, print its b3 hash
  fetch <hash> --out <f>  pull a blob from any peer (resumes)
  peers                   list paired peers
  ping <peer>             caps + rtt + direct/relay of a peer
  emit <kind> <json>      append an event to this node's log";

#[tokio::main]
async fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut flag = |name: &str| -> Option<String> {
        let i = args.iter().position(|a| a == name)?;
        let v = args.get(i + 1).cloned();
        args.drain(i..(i + 2).min(args.len()));
        v
    };
    let data = flag("--data").map(PathBuf::from).or_else(|| std::env::var_os("ENTITY_DATA").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".entity"));
    let out = flag("--out");
    let paths = Paths(data.clone());
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        ["id"] => println!("{}", load_key(&paths)?.public()),
        ["peers"] => {
            for p in load_peers(&paths) {
                println!("{}  {}", p.name, p.id);
            }
        }
        ["emit", kind, body] => {
            let name = load_config(&paths).name;
            let ev = entity_proto::Event::new(&name, "wire.cli", kind, serde_json::from_str(body)?);
            std::fs::create_dir_all(paths.events())?;
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(paths.events().join(format!("{name}.jsonl")))?;
            writeln!(f, "{}", serde_json::to_string(&ev)?)?;
        }
        ["serve"] => serve(&data).await?,
        ["pair"] => call(&data, json!({"cmd":"pair"})).await?,
        ["accept", t] => call(&data, json!({"cmd":"accept","ticket":t})).await?,
        ["add", f] => call(&data, json!({"cmd":"add","path":std::path::absolute(f)?})).await?,
        ["ping", p] => call(&data, json!({"cmd":"ping","peer":p})).await?,
        ["fetch", h] => {
            let Some(out) = out else { bail!("fetch needs --out <file>") };
            call(&data, json!({"cmd":"fetch","hash":h,"out":std::path::absolute(out)?})).await?
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
    Ok(())
}

/// Run one command on a node. Progress lines go to `log`; the result is returned.
async fn handle(node: &Node, req: &Value, log: &(dyn Fn(String) + Sync)) -> Result<Value> {
    let s = |k: &str| req[k].as_str().unwrap_or_default().to_string();
    Ok(match s("cmd").as_str() {
        "pair" => json!({"ticket": node.pair_ticket().await, "hint": "run on the other node: entity-wire accept <ticket>"}),
        "accept" => json!(node.accept(&s("ticket")).await?),
        "add" => json!({"hash": node.add(Path::new(&s("path"))).await?}),
        "ping" => node.ping(&s("peer")).await?,
        "fetch" => node.fetch(&s("hash"), Path::new(&s("out")), log).await?,
        c => bail!("unknown command {c}"),
    })
}

async fn serve(data: &Path) -> Result<()> {
    let node = Node::start(data).await?;
    tokio::time::timeout(std::time::Duration::from_secs(10), node.endpoint.online()).await.ok();
    println!("node {} ({}) serving {}", node.name, node.id(), data.display());
    let sock = node.paths.socket();
    std::fs::remove_file(&sock).ok();
    let listener = UnixListener::bind(&sock)?;
    tokio::spawn(node.clone().run());
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            Ok((stream, _)) = listener.accept() => { tokio::spawn(client(node.clone(), stream)); }
        }
    }
    std::fs::remove_file(&sock).ok();
    node.shutdown().await;
    Ok(())
}

/// One control-socket client: a request line in, `{"log":..}` lines and one `{"ok"|"err":..}` out.
async fn client(node: Arc<Node>, stream: UnixStream) -> Result<()> {
    let (r, mut w) = stream.into_split();
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await?;
    let req: Value = serde_json::from_str(&line)?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let n = node.clone();
    let job = tokio::spawn(async move {
        let log = move |s: String| { tx.send(json!({"log": s}).to_string()).ok(); };
        handle(&n, &req, &log).await
    });
    while let Some(l) = rx.recv().await {
        w.write_all(format!("{l}\n").as_bytes()).await?;
    }
    let out = match job.await? {
        Ok(v) => json!({"ok": v}),
        Err(e) => json!({"err": e.to_string()}),
    };
    w.write_all(format!("{out}\n").as_bytes()).await?;
    Ok(())
}

/// Send a command to the running node, or run it on a temporary in-process node.
async fn call(data: &Path, req: Value) -> Result<()> {
    let print = |v: &Value| println!("{}", serde_json::to_string_pretty(v).unwrap());
    if let Ok(stream) = UnixStream::connect(Paths(data.into()).socket()).await {
        let (r, mut w) = stream.into_split();
        w.write_all(format!("{req}\n").as_bytes()).await?;
        let mut lines = BufReader::new(r).lines();
        while let Some(l) = lines.next_line().await? {
            let v: Value = serde_json::from_str(&l)?;
            if let Some(s) = v["log"].as_str() {
                eprintln!("{s}");
            } else if let Some(e) = v.get("err") {
                bail!("{}", e.as_str().unwrap_or("error"));
            } else {
                print(&v["ok"]);
            }
        }
        return Ok(());
    }
    let node = Node::start(data).await?;
    let res = handle(&node, &req, &|s| eprintln!("{s}")).await;
    if let Ok(v) = &res {
        print(v);
        if req["cmd"] == "pair" {
            eprintln!("waiting for the other node to accept (no `serve` running here)...");
            node.paired.notified().await;
            eprintln!("paired");
        }
    }
    node.shutdown().await;
    res.map(|_| ())
}
