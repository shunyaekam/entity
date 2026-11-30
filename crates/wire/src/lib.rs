//! entity-wire: moves bytes between the user's devices (iroh).
//!
//! One endpoint per node, one secret key at `<data>/wire/key`, and three protocols:
//! blobs (BLAKE3 verified streaming), gossip ("a log grew") and a JSON RPC channel.
//! Only peers listed in `<data>/wire/peers.json` may connect, except to the RPC
//! `pair` method, which needs a one-time token from a ticket.
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use iroh::endpoint::{presets, AfterHandshakeOutcome, Connection, EndpointHooks};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey};
use iroh_blobs::api::blobs::{AddPathOptions, ImportMode};
use iroh_blobs::store::fs::FsStore;
use iroh_blobs::{BlobFormat, BlobsProtocol};
use iroh_tickets::endpoint::EndpointTicket;
use iroh_gossip::{Event as GossipEvent, Gossip, GossipSender, TopicId};
use n0_future::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

pub const RPC_ALPN: &[u8] = b"entity/rpc/0";
const LOG_CHUNK: usize = 4 << 20;

// ---------- hashes ----------

/// proto `b3:<hex>` -> iroh-blobs hash (both are plain BLAKE3 of the content).
pub fn to_blob_hash(h: &str) -> Result<iroh_blobs::Hash> {
    let hex = h.strip_prefix("b3:").unwrap_or(h);
    let b = blake3::Hash::from_hex(hex).context("bad hash")?;
    Ok(iroh_blobs::Hash::from_bytes(*b.as_bytes()))
}

/// iroh-blobs hash -> proto `b3:<hex>`.
pub fn from_blob_hash(h: &iroh_blobs::Hash) -> entity_proto::Hash {
    format!("b3:{}", h.to_hex())
}

// ---------- files ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Peer {
    pub id: EndpointId,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    /// This node's name, used for `events/<name>.jsonl`. Defaults to the hostname.
    #[serde(default)]
    pub name: String,
    /// A self-hosted relay URL. None = n0's public relays.
    #[serde(default)]
    pub relay: Option<String>,
}

pub struct Paths(pub PathBuf);
impl Paths {
    pub fn wire(&self) -> PathBuf { self.0.join("wire") }
    pub fn key(&self) -> PathBuf { self.wire().join("key") }
    pub fn peers(&self) -> PathBuf { self.wire().join("peers.json") }
    pub fn config(&self) -> PathBuf { self.wire().join("config.json") }
    pub fn socket(&self) -> PathBuf { self.wire().join("ctl.sock") }
    pub fn blobs(&self) -> PathBuf { self.wire().join("blobs") }
    pub fn events(&self) -> PathBuf { self.0.join("events") }
}

pub fn load_key(p: &Paths) -> Result<SecretKey> {
    if let Ok(b) = std::fs::read(p.key()) {
        let b: [u8; 32] = b.try_into().map_err(|_| anyhow!("bad key file"))?;
        return Ok(SecretKey::from_bytes(&b));
    }
    std::fs::create_dir_all(p.wire())?;
    let k = SecretKey::generate();
    std::fs::write(p.key(), k.to_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p.key(), std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(k)
}

pub fn load_peers(p: &Paths) -> Vec<Peer> {
    std::fs::read(p.peers()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn load_config(p: &Paths) -> Config {
    let mut c: Config =
        std::fs::read(p.config()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if c.name.is_empty() {
        let h = std::process::Command::new("hostname").output().map(|o| o.stdout).unwrap_or_default();
        let h = String::from_utf8_lossy(&h).trim().to_lowercase();
        c.name = h.split('.').next().filter(|s| !s.is_empty()).unwrap_or("node").to_string();
    }
    c
}

fn file_len(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

/// Safe log name: one path component, no dots-only tricks.
fn log_path(p: &Paths, node: &str) -> Result<PathBuf> {
    if node.is_empty() || !node.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        bail!("bad node name {node:?}");
    }
    Ok(p.events().join(format!("{node}.jsonl")))
}

// ---------- caps ----------

/// What this machine is: {node, os, cpus, ram, gpu}. `ram` is in GB.
pub fn caps(node: &str) -> Value {
    let sh = |c: &str| {
        std::process::Command::new("sh").arg("-c").arg(c).output().ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty())
    };
    let ram_bytes: u64 = if cfg!(target_os = "macos") {
        sh("sysctl -n hw.memsize").and_then(|s| s.parse().ok()).unwrap_or(0)
    } else {
        sh("awk '/MemTotal/{print $2*1024}' /proc/meminfo").and_then(|s| s.parse().ok()).unwrap_or(0)
    };
    let gpu = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        sh("sysctl -n machdep.cpu.brand_string").map(|s| format!("{s} (Metal)"))
    } else {
        sh("nvidia-smi --query-gpu=name --format=csv,noheader 2>/dev/null")
    };
    json!({
        "node": node,
        "os": std::env::consts::OS,
        "cpus": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        "ram": (ram_bytes as f64 / 1e9 * 10.0).round() / 10.0,
        "gpu": gpu,
    })
}

// ---------- node ----------

/// A JSON RPC method served to paired peers. Gets (caller, request), returns the response.
pub type Handler =
    Arc<dyn Fn(EndpointId, Value) -> Pin<Box<dyn Future<Output = Result<Value>> + Send>> + Send + Sync>;

#[derive(Debug, Clone, Default)]
struct Allow(Arc<RwLock<HashSet<EndpointId>>>);

impl EndpointHooks for Allow {
    async fn after_handshake<'a>(&'a self, conn: &'a Connection) -> AfterHandshakeOutcome {
        // RPC is open so `pair` works; RPC itself checks the peer list for everything else.
        if conn.alpn() == RPC_ALPN || self.0.read().unwrap().contains(&conn.remote_id()) {
            AfterHandshakeOutcome::accept()
        } else {
            AfterHandshakeOutcome::Reject { error_code: 403u32.into(), reason: b"not paired".to_vec() }
        }
    }
}

pub struct Node {
    pub paths: Paths,
    pub name: String,
    pub endpoint: Endpoint,
    pub store: FsStore,
    router: RwLock<Option<Router>>,
    gossip: Gossip,
    sender: tokio::sync::Mutex<Option<GossipSender>>,
    allow: Allow,
    pending: RwLock<HashSet<String>>,
    handlers: RwLock<HashMap<String, Handler>>,
    sync_lock: tokio::sync::Mutex<()>,
    pub paired: tokio::sync::Notify,
}

#[derive(Clone)]
struct Rpc(Arc<Node>);
impl std::fmt::Debug for Rpc {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("Rpc") }
}

impl ProtocolHandler for Rpc {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let peer = conn.remote_id();
        while let Ok((mut send, mut recv)) = conn.accept_bi().await {
            let node = self.0.clone();
            tokio::spawn(async move {
                let res = match recv.read_to_end(16 << 20).await {
                    Ok(b) => match serde_json::from_slice::<Value>(&b) {
                        Ok(req) => node.serve_rpc(peer, req).await,
                        Err(e) => Err(e.into()),
                    },
                    Err(e) => Err(e.into()),
                };
                let out = match res {
                    Ok(v) => json!({ "ok": v }),
                    Err(e) => json!({ "err": e.to_string() }),
                };
                send.write_all(&serde_json::to_vec(&out).unwrap()).await.ok();
                send.finish().ok();
            });
        }
        Ok(())
    }
}

/// The gossip topic all of one user's nodes share. Only paired peers can connect anyway.
fn topic() -> TopicId {
    TopicId::from_bytes(*blake3::hash(b"entity/events/0").as_bytes())
}

/// Options for `Node::start_with`. The default is what `Node::start` does.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Let paired peers push blobs into our store (iroh-blobs push; every byte is
    /// BLAKE3-verified). Compute nodes use this so a caller can send a job's inputs
    /// without the runner having to dial back.
    pub accept_push: bool,
}

impl Node {
    pub async fn start(data: &Path) -> Result<Arc<Node>> {
        Self::start_with(data, Options::default()).await
    }

    pub async fn start_with(data: &Path, opts: Options) -> Result<Arc<Node>> {
        let paths = Paths(data.to_path_buf());
        let key = load_key(&paths)?;
        let cfg = load_config(&paths);
        std::fs::create_dir_all(paths.events())?;
        let allow = Allow::default();
        *allow.0.write().unwrap() = load_peers(&paths).into_iter().map(|p| p.id).collect();
        let mut b = Endpoint::builder(presets::N0).secret_key(key).hooks(allow.clone());
        if let Some(url) = &cfg.relay {
            b = b.relay_mode(RelayMode::Custom(RelayMap::from(url.parse::<RelayUrl>()?)));
        }
        let endpoint = b.bind().await?;
        let store = FsStore::load(paths.blobs()).await?;
        let gossip = Gossip::builder().spawn(endpoint.clone());
        let node = Arc::new(Node {
            paths, name: cfg.name, endpoint: endpoint.clone(), store, router: RwLock::new(None),
            gossip: gossip.clone(), sender: Default::default(), allow, pending: Default::default(),
            handlers: Default::default(), sync_lock: Default::default(), paired: Default::default(),
        });
        // Only paired peers reach the blobs ALPN at all (see `Allow`).
        let events = opts.accept_push.then(|| {
            let mask = iroh_blobs::provider::events::EventMask { push: iroh_blobs::provider::events::RequestMode::None, ..Default::default() };
            let (tx, mut rx) = tokio::sync::mpsc::channel(16);
            tokio::spawn(async move { while rx.recv().await.is_some() {} });
            iroh_blobs::provider::events::EventSender::new(tx, mask)
        });
        let router = Router::builder(endpoint)
            .accept(iroh_blobs::ALPN, BlobsProtocol::new(&node.store, events))
            .accept(iroh_gossip::ALPN, gossip)
            .accept(RPC_ALPN, Rpc(node.clone()))
            .spawn();
        *node.router.write().unwrap() = Some(router);
        Ok(node)
    }

    pub fn id(&self) -> EndpointId { self.endpoint.id() }
    pub fn peers(&self) -> Vec<Peer> { load_peers(&self.paths) }

    pub async fn shutdown(&self) {
        let r = self.router.write().unwrap().take();
        if let Some(r) = r {
            r.shutdown().await.ok();
        }
    }

    /// Register a JSON RPC method for paired peers (for compute / hands).
    pub fn on(&self, method: &str, h: Handler) {
        self.handlers.write().unwrap().insert(method.into(), h);
    }

    fn find_peer(&self, who: &str) -> Result<EndpointId> {
        self.peers().into_iter().find(|p| p.name == who || p.id.to_string() == who).map(|p| p.id)
            .or_else(|| who.parse().ok()).ok_or_else(|| anyhow!("unknown peer {who}"))
    }

    /// Add or replace a peer (same id or same name: a reinstalled node replaces its old entry).
    fn add_peer(&self, peer: Peer) -> Result<()> {
        let (mut peers, old): (Vec<Peer>, Vec<Peer>) =
            self.peers().into_iter().partition(|p| p.id != peer.id && p.name != peer.name);
        let mut allow = self.allow.0.write().unwrap();
        old.iter().for_each(|p| { allow.remove(&p.id); });
        allow.insert(peer.id);
        drop(allow);
        peers.push(peer);
        std::fs::write(self.paths.peers(), serde_json::to_vec_pretty(&peers)?)?;
        Ok(())
    }

    // ----- rpc -----

    /// Send one JSON request to a peer and wait for the JSON response.
    pub async fn rpc(&self, peer: EndpointId, req: Value) -> Result<Value> {
        let conn = self.endpoint.connect(peer, RPC_ALPN).await?;
        let r = rpc_on(&conn, &req).await;
        conn.close(0u32.into(), b"done");
        r
    }

    async fn serve_rpc(self: &Arc<Self>, peer: EndpointId, req: Value) -> Result<Value> {
        let method = req["method"].as_str().unwrap_or_default().to_string();
        if method == "pair" {
            let token = req["token"].as_str().unwrap_or_default();
            if !self.pending.write().unwrap().remove(token) {
                bail!("bad or used pairing token");
            }
            let name = req["name"].as_str().unwrap_or("peer").to_string();
            self.add_peer(Peer { id: peer, name })?;
            self.join_gossip(vec![peer]).await;
            self.paired.notify_waiters();
            return Ok(json!({ "name": self.name }));
        }
        if !self.allow.0.read().unwrap().contains(&peer) {
            bail!("not paired");
        }
        match method.as_str() {
            "caps" | "ping" => Ok(caps(&self.name)),
            "logs" => {
                let mut m = serde_json::Map::new();
                for e in std::fs::read_dir(self.paths.events())?.flatten() {
                    let n = e.file_name().to_string_lossy().to_string();
                    if let Some(n) = n.strip_suffix(".jsonl") {
                        m.insert(n.into(), json!(e.metadata()?.len()));
                    }
                }
                Ok(Value::Object(m))
            }
            "log" => {
                let path = log_path(&self.paths, req["node"].as_str().unwrap_or_default())?;
                let off = req["offset"].as_u64().unwrap_or(0);
                let mut f = tokio::fs::File::open(path).await?;
                f.seek(std::io::SeekFrom::Start(off)).await?;
                let mut buf = Vec::new();
                tokio::io::AsyncReadExt::read_to_end(&mut tokio::io::AsyncReadExt::take(f, LOG_CHUNK as u64), &mut buf).await?;
                // only whole lines
                let end = buf.iter().rposition(|&c| c == b'\n').map(|i| i + 1).unwrap_or(0);
                buf.truncate(end);
                Ok(json!({ "data": String::from_utf8(buf)? }))
            }
            _ => {
                let h = self.handlers.read().unwrap().get(&method).cloned();
                match h {
                    Some(h) => h(peer, req).await,
                    None => bail!("unknown method {method}"),
                }
            }
        }
    }

    // ----- pairing -----

    /// A one-time ticket another node can `accept`.
    /// It carries our current addresses (relay + direct) so the first dial needs no lookup.
    pub async fn pair_ticket(&self) -> String {
        tokio::time::timeout(Duration::from_secs(10), self.endpoint.online()).await.ok();
        // a fresh random 32 bytes; reuse the key generator as the RNG
        let token = iroh_blobs::Hash::from_bytes(SecretKey::generate().to_bytes()).to_hex();
        self.pending.write().unwrap().insert(token.clone());
        format!("{}-{}", EndpointTicket::new(self.endpoint.addr()), token)
    }

    pub async fn accept(&self, ticket: &str) -> Result<Peer> {
        let (addr, token) = ticket.trim().rsplit_once('-').ok_or_else(|| anyhow!("bad ticket"))?;
        let addr = addr.parse::<EndpointTicket>()?.endpoint_addr().clone();
        let id = addr.id;
        let conn = self.endpoint.connect(addr, RPC_ALPN).await?;
        let res = rpc_on(&conn, &json!({"method":"pair","token":token,"name":self.name})).await;
        conn.close(0u32.into(), b"done");
        let res = res?;
        let peer = Peer { id, name: res["name"].as_str().unwrap_or("peer").into() };
        self.add_peer(peer.clone())?;
        self.join_gossip(vec![id]).await;
        Ok(peer)
    }

    // ----- blobs -----

    /// Add a local file to the store (referenced in place, not copied). Returns `b3:<hex>`.
    pub async fn add(&self, path: &Path) -> Result<String> {
        let path = std::path::absolute(path)?;
        let opts = AddPathOptions { path, format: BlobFormat::Raw, mode: ImportMode::TryReference };
        let tag = self.store.blobs().add_path_with_opts(opts).await?;
        Ok(from_blob_hash(&tag.hash))
    }

    /// Pull a blob from any paired peer that has it, resuming from what is already local,
    /// then copy it to `out`. Progress lines go to `log`.
    pub async fn fetch(&self, hash: &str, out: &Path, log: &(dyn Fn(String) + Sync)) -> Result<Value> {
        let h = to_blob_hash(hash)?;
        for peer in self.peers() {
            if self.store.blobs().has(h).await? {
                break;
            }
            let have = self.store.remote().local(h).await?.local_bytes();
            log(format!("trying {} (already have {} MB locally)", peer.name, have / 1_000_000));
            let conn = match self.endpoint.connect(peer.id, iroh_blobs::ALPN).await {
                Ok(c) => c,
                Err(e) => { log(format!("  {}: {e}", peer.name)); continue; }
            };
            let t0 = Instant::now();
            let (mut last, mut got) = (Instant::now(), 0u64);
            let mut s = self.store.remote().fetch(conn.clone(), h).stream();
            while let Some(item) = s.next().await {
                match item {
                    iroh_blobs::api::remote::GetProgressItem::Progress(n) => {
                        got = n;
                        if last.elapsed() > Duration::from_secs(10) {
                            last = Instant::now();
                            let mbps = n as f64 / t0.elapsed().as_secs_f64() / 1e6;
                            log(format!("  {} MB  {:.1} MB/s  path={}", (have + n) / 1_000_000, mbps, path_kind(&conn)));
                        }
                    }
                    iroh_blobs::api::remote::GetProgressItem::Done(_) => {}
                    iroh_blobs::api::remote::GetProgressItem::Error(e) => log(format!("  {}: {e}", peer.name)),
                }
            }
            let secs = t0.elapsed().as_secs_f64();
            let path = path_kind(&conn);
            conn.close(0u32.into(), b"done");
            if self.store.blobs().has(h).await? {
                self.store.blobs().export(h, std::path::absolute(out)?).await?;
                return Ok(json!({"hash": hash, "from": peer.name, "resumed_from": have, "bytes": got,
                    "secs": (secs * 100.0).round() / 100.0, "mb_per_s": ((got as f64 / secs / 1e6) * 10.0).round() / 10.0, "path": path}));
            }
        }
        if self.store.blobs().has(h).await? {
            self.store.blobs().export(h, std::path::absolute(out)?).await?;
            return Ok(json!({"hash": hash, "from": "local"}));
        }
        bail!("no peer had {hash}")
    }

    /// Pull a blob from one named peer into the store (BLAKE3-verified while streaming,
    /// resuming from what is already local), then copy it to `out`. Returns bytes moved.
    /// `peer` may be a full address, for a peer that is not discoverable by id alone.
    pub async fn fetch_from(&self, peer: impl Into<iroh::EndpointAddr>, hash: &str, out: &Path) -> Result<u64> {
        let h = to_blob_hash(hash)?;
        let mut got = 0;
        if !self.store.blobs().has(h).await? {
            let conn = self.endpoint.connect(peer, iroh_blobs::ALPN).await?;
            let r = self.store.remote().fetch(conn.clone(), h).await;
            conn.close(0u32.into(), b"done");
            got = r?.total_bytes_read();
        }
        self.store.blobs().export(h, std::path::absolute(out)?).await?;
        Ok(got)
    }

    /// Push a blob we hold to a peer that accepts pushes (`Options::accept_push`).
    /// The peer verifies every chunk against the hash. Returns bytes sent.
    pub async fn push_to(&self, peer: EndpointId, hash: &str) -> Result<u64> {
        let h = to_blob_hash(hash)?;
        let conn = self.endpoint.connect(peer, iroh_blobs::ALPN).await?;
        let req = iroh_blobs::protocol::PushRequest::new(h, iroh_blobs::protocol::ChunkRangesSeq::root());
        let r = self.store.remote().execute_push(conn.clone(), req).await;
        conn.close(0u32.into(), b"done");
        Ok(r?.payload_bytes_written)
    }

    /// Whether the store holds the whole blob.
    pub async fn has(&self, hash: &str) -> Result<bool> {
        Ok(self.store.blobs().has(to_blob_hash(hash)?).await?)
    }

    /// Copy a held blob out of the store to `out`.
    pub async fn export(&self, hash: &str, out: &Path) -> Result<()> {
        self.store.blobs().export(to_blob_hash(hash)?, std::path::absolute(out)?).await?;
        Ok(())
    }

    /// Ping a peer: its caps, plus round trip and whether the path is direct or relayed.
    pub async fn ping(&self, who: &str) -> Result<Value> {
        let id = self.find_peer(who)?;
        let conn = self.endpoint.connect(id, RPC_ALPN).await?;
        let t0 = Instant::now();
        let mut v = rpc_on(&conn, &json!({"method":"caps"})).await?;
        v["rtt_ms"] = json!(t0.elapsed().as_millis());
        // give hole punching a moment, then report the selected path
        tokio::time::sleep(Duration::from_secs(2)).await;
        let t1 = Instant::now();
        rpc_on(&conn, &json!({"method":"caps"})).await?;
        v["rtt2_ms"] = json!(t1.elapsed().as_millis());
        v["path"] = json!(path_kind(&conn));
        conn.close(0u32.into(), b"done");
        Ok(v)
    }

    // ----- event logs -----

    async fn join_gossip(&self, peers: Vec<EndpointId>) {
        if let Some(s) = self.sender.lock().await.as_ref() {
            s.join_peers(peers).await.ok();
        }
    }

    /// Copy every log a peer has that is longer than ours (except our own).
    pub async fn sync_from(&self, peer: EndpointId) -> Result<u64> {
        let _g = self.sync_lock.lock().await;
        let conn = self.endpoint.connect(peer, RPC_ALPN).await?;
        let sizes = rpc_on(&conn, &json!({"method":"logs"})).await?;
        let mut total = 0;
        for (node, size) in sizes.as_object().into_iter().flatten() {
            if *node == self.name {
                continue;
            }
            let path = log_path(&self.paths, node)?;
            let size = size.as_u64().unwrap_or(0);
            while file_len(&path) < size {
                let off = file_len(&path);
                let r = rpc_on(&conn, &json!({"method":"log","node":node,"offset":off})).await?;
                let data = r["data"].as_str().unwrap_or_default();
                if data.is_empty() {
                    break;
                }
                let mut f = tokio::fs::OpenOptions::new().create(true).append(true).open(&path).await?;
                f.write_all(data.as_bytes()).await?;
                f.flush().await?;
                total += data.len() as u64;
            }
        }
        conn.close(0u32.into(), b"done");
        Ok(total)
    }

    /// Run forever: gossip our log size when it grows, pull when others' grow,
    /// and catch up with peers in a background loop with exponential backoff for offline peers.
    pub async fn run(self: Arc<Self>) -> Result<()> {
        let ids: Vec<EndpointId> = self.peers().iter().map(|p| p.id).collect();
        let (sender, mut receiver) = self.gossip.subscribe(topic(), ids).await?.split();
        *self.sender.lock().await = Some(sender.clone());

        let backoff = Arc::new(std::sync::Mutex::new(HashMap::<EndpointId, PeerBackoff>::new()));

        let me = self.clone();
        let b_gossip = backoff.clone();
        tokio::spawn(async move {
            while let Ok(Some(ev)) = receiver.try_next().await {
                if let GossipEvent::Received(msg) = ev {
                    let Ok(v) = serde_json::from_slice::<Value>(&msg.content) else { continue };
                    let node = v["node"].as_str().unwrap_or_default();
                    let Ok(path) = log_path(&me.paths, node) else { continue };
                    if node != me.name && v["size"].as_u64().unwrap_or(0) > file_len(&path) {
                        match me.sync_from(msg.delivered_from).await {
                            Ok(n) => {
                                b_gossip.lock().unwrap().entry(msg.delivered_from).or_default().on_ok(Instant::now());
                                eprintln!("pulled {n} bytes of {node}'s log");
                            }
                            Err(e) => eprintln!("pull from {}: {e}", msg.delivered_from.fmt_short()),
                        }
                    }
                }
            }
        });

        // Separate catch-up task so an offline peer's connect timeout never stalls gossip broadcasts.
        let me_catchup = self.clone();
        let b_catchup = backoff.clone();
        tokio::spawn(async move {
            loop {
                let peers = me_catchup.peers();
                for p in peers {
                    let now = Instant::now();
                    let due = b_catchup.lock().unwrap().get(&p.id).is_none_or(|s| s.is_due(now));
                    if !due { continue; }
                    match me_catchup.sync_from(p.id).await {
                        Ok(n) => {
                            let recovered = b_catchup.lock().unwrap().entry(p.id).or_default().on_ok(Instant::now());
                            if recovered { eprintln!("peer {} back online", p.name); }
                            if n > 0 { eprintln!("caught up {n} bytes from {}", p.name); }
                        }
                        Err(e) => {
                            let (first, wait) = b_catchup.lock().unwrap().entry(p.id).or_default().on_err(Instant::now());
                            if first {
                                eprintln!("catch-up with {}: {e} (offline; backing off to {}s)", p.name, wait.as_secs());
                            }
                        }
                    }
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });

        let own = log_path(&self.paths, &self.name)?;
        let mut last_size = u64::MAX;
        let mut tick = 0u64;
        loop {
            let size = file_len(&own);
            if size != last_size || tick.is_multiple_of(10) {
                last_size = size;
                let msg = json!({"node": self.name, "size": size});
                sender.broadcast(serde_json::to_vec(&msg)?.into()).await.ok();
            }
            tick += 1;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

/// Per-peer catch-up backoff: 30s when healthy, exponentially backing off up to 600s while offline.
#[derive(Debug, Default)]
struct PeerBackoff {
    failures: u32,
    next_try: Option<Instant>,
}

impl PeerBackoff {
    const BASE_SECS: u64 = 30;
    const MAX_SECS: u64 = 600;

    fn is_due(&self, now: Instant) -> bool {
        self.next_try.is_none_or(|t| now >= t)
    }

    fn on_ok(&mut self, now: Instant) -> bool {
        let was_offline = self.failures > 0;
        self.failures = 0;
        self.next_try = Some(now + Duration::from_secs(Self::BASE_SECS));
        was_offline
    }

    fn on_err(&mut self, now: Instant) -> (bool, Duration) {
        self.failures = self.failures.saturating_add(1);
        let shift = self.failures.min(5); // 60, 120, 240, 480, 600
        let secs = (Self::BASE_SECS << shift).min(Self::MAX_SECS);
        let wait = Duration::from_secs(secs);
        self.next_try = Some(now + wait);
        (self.failures == 1, wait)
    }
}

/// One JSON request on an open RPC connection (to reuse a connection across calls).
pub async fn request(conn: &Connection, req: &Value) -> Result<Value> {
    rpc_on(conn, req).await
}

async fn rpc_on(conn: &Connection, req: &Value) -> Result<Value> {
    let (mut send, mut recv) = conn.open_bi().await?;
    send.write_all(&serde_json::to_vec(req)?).await?;
    send.finish()?;
    let mut v: Value = serde_json::from_slice(&recv.read_to_end(16 << 20).await?)?;
    match v.get("err") {
        Some(e) => bail!("{}", e.as_str().unwrap_or("error")),
        None => Ok(v["ok"].take()),
    }
}

/// "direct" if the connection currently uses a UDP path, "relay" if it goes via a relay.
pub fn path_kind(conn: &Connection) -> &'static str {
    let paths = conn.paths();
    match paths.iter().find(|p| p.is_selected()) {
        Some(p) if p.is_ip() => "direct",
        Some(_) => "relay",
        None => "none",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_roundtrip_matches_proto() {
        let data = b"hello entity";
        let proto = entity_proto::hash_bytes(data);
        let h = to_blob_hash(&proto).unwrap();
        assert_eq!(from_blob_hash(&h), proto);
        // iroh-blobs' hash of the content is the same BLAKE3
        assert_eq!(iroh_blobs::Hash::new(data), h);
    }

    #[test]
    fn log_names_are_safe() {
        let p = Paths("/tmp/x".into());
        assert!(log_path(&p, "mac").is_ok());
        assert!(log_path(&p, "../etc").is_err());
        assert!(log_path(&p, "").is_err());
    }

    #[tokio::test]
    async fn pair_replicate_and_fetch_locally() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("wire-test-{}", std::process::id()));
        let (da, db) = (dir.join("a"), dir.join("b"));
        for (d, n) in [(&da, "a"), (&db, "b")] {
            std::fs::create_dir_all(d.join("wire"))?;
            std::fs::write(d.join("wire/config.json"), format!("{{\"name\":\"{n}\"}}"))?;
        }
        let a = Node::start(&da).await?;
        let b = Node::start(&db).await?;
        // unpaired: blobs and rpc are refused
        let f = dir.join("blob.bin");
        std::fs::write(&f, vec![7u8; 3_000_000])?;
        let h = a.add(&f).await?;
        let conn = b.endpoint.connect(a.endpoint.addr(), iroh_blobs::ALPN).await;
        if let Ok(conn) = conn {
            assert!(b.store.remote().fetch(conn, to_blob_hash(&h)?).await.is_err());
        }
        let conn = b.endpoint.connect(a.endpoint.addr(), RPC_ALPN).await?;
        assert!(rpc_on(&conn, &json!({"method":"caps"})).await.is_err());
        // a one-time ticket pairs both ways
        let t = a.pair_ticket().await;
        assert_eq!(b.accept(&t).await?.name, "a");
        assert!(b.accept(&t).await.is_err(), "tickets are one-time");
        assert_eq!(a.peers()[0].name, "b");
        // rpc caps
        assert_eq!(b.ping("a").await?["node"], "a");
        // event log
        let ev = entity_proto::Event::new("a", "test", "you.said", json!({"text":"hi"}));
        std::fs::write(da.join("events/a.jsonl"), serde_json::to_string(&ev)? + "\n")?;
        b.sync_from(a.id()).await?;
        let line = std::fs::read_to_string(db.join("events/a.jsonl"))?;
        assert_eq!(serde_json::from_str::<entity_proto::Event>(line.trim())?, ev);
        // blobs
        assert_eq!(h, entity_proto::hash_bytes(&std::fs::read(&f)?));
        let out = dir.join("out.bin");
        b.fetch(&h, &out, &|_| {}).await?;
        assert_eq!(std::fs::read(&out)?, std::fs::read(&f)?);
        a.shutdown().await;
        b.shutdown().await;
        std::fs::remove_dir_all(&dir).ok();
        Ok(())
    }

    #[test]
    fn peer_backoff_grows_caps_and_resets() {
        let mut b = PeerBackoff::default();
        let t0 = Instant::now();
        assert!(b.is_due(t0));
        let (first, w1) = b.on_err(t0);
        assert!(first && w1 == Duration::from_secs(60));
        assert!(!b.is_due(t0 + Duration::from_secs(59)));
        assert!(b.is_due(t0 + Duration::from_secs(60)));
        let (first2, w2) = b.on_err(t0 + w1);
        assert!(!first2 && w2 == Duration::from_secs(120));
        for _ in 0..8 { b.on_err(t0); }
        let (_, wmax) = b.on_err(t0);
        assert_eq!(wmax, Duration::from_secs(600));
        assert!(b.on_ok(t0), "recovery from offline reports true");
        assert!(!b.on_ok(t0), "already-online peer reports false");
        assert!(!b.is_due(t0 + Duration::from_secs(29)));
        assert!(b.is_due(t0 + Duration::from_secs(30)));
    }
}
