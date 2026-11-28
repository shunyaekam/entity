//! The node advert: what a machine can do (caps, slow-changing) and how it is right now
//! (state, refreshed every few seconds). One JSON object, small enough to gossip.
use entity_proto::{Hash, NodeId, Time};
use serde::{Deserialize, Serialize};
use std::process::Command;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Caps {
    /// "aarch64-macos", "x86_64-linux", "aarch64-android" ... selects binaries (Plan 9 style).
    pub arch: String,
    pub cores: u32,
    pub ram_gb: f32,
    /// "metal", "cuda:H100" ...; None = no usable GPU.
    #[serde(default)]
    pub gpu: Option<String>,
    /// "ane", "hexagon" ...; usable only for model inference.
    #[serde(default)]
    pub npu: Option<String>,
    /// Relative single-core speed, backdesk = 1.0. Measured once by a tiny benchmark.
    #[serde(default = "one")]
    pub speed: f32,
    /// "always" (server, plugged-in phone), "awake" (laptop), "foreground" (iOS), "rented".
    #[serde(default)]
    pub avail: String,
    /// USD per hour while it exists (cloud only).
    #[serde(default)]
    pub usd_per_hr: f32,
}

fn one() -> f32 {
    1.0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct State {
    /// 0..100: share of cores not busy.
    pub idle_pct: f32,
    pub ram_free_gb: f32,
    pub on_ac: bool,
    /// None = no battery.
    #[serde(default)]
    pub battery_pct: Option<f32>,
    /// A human touched this device in the last couple of minutes.
    #[serde(default)]
    pub user_active: bool,
    /// Thermal pressure 0 (cool) .. 1 (throttling).
    #[serde(default)]
    pub heat: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Node {
    pub id: NodeId,
    pub caps: Caps,
    pub state: State,
    /// Of the hashes asked about, the ones this node holds (a full list would not scale).
    #[serde(default)]
    pub holds: Vec<Hash>,
    /// The env hash the asked-about command would run in here (see `env`).
    #[serde(default)]
    pub env: Option<Hash>,
    pub time: Option<Time>,
}

/// What an advert request asks about one job: which of these hashes are held,
/// and what env this command would run in.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Ask {
    #[serde(default)]
    pub holds: Vec<Hash>,
    #[serde(default)]
    pub run: Vec<String>,
}

impl Ask {
    pub fn job(job: &entity_proto::Job) -> Self {
        Self { holds: job.inputs.clone(), run: job.run.clone() }
    }
}

impl Node {
    pub fn holds_bytes(&self, inputs: &[(Hash, u64)]) -> u64 {
        inputs.iter().filter(|(h, _)| self.holds.contains(h)).map(|(_, s)| s).sum()
    }
}

fn sh(cmd: &str, args: &[&str]) -> String {
    Command::new(cmd)
        .args(args)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// Probe this machine. Best effort: anything unknown stays at a safe default.
pub fn probe(id: &str) -> Node {
    let cores = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);
    let load1: f32 = if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/loadavg").unwrap_or_default().split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0.0)
    } else {
        // "{ 1.23 1.10 0.98 }"
        sh("sysctl", &["-n", "vm.loadavg"]).split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0.0)
    };
    let idle_pct = (100.0 * (1.0 - load1 / cores as f32)).clamp(0.0, 100.0);
    let arch = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
    let (ram_gb, ram_free_gb, on_ac, battery_pct, user_active, gpu, npu) = if cfg!(target_os = "macos") {
        let total: f64 = sh("sysctl", &["-n", "hw.memsize"]).trim().parse().unwrap_or(0.0);
        let vm = sh("vm_stat", &[]);
        let page: f64 = vm.split("page size of ").nth(1).and_then(|s| s.split_whitespace().next()).and_then(|s| s.parse().ok()).unwrap_or(16384.0);
        let pages = |k: &str| -> f64 {
            vm.lines().find(|l| l.starts_with(k)).and_then(|l| l.split(':').nth(1)).map(|s| s.trim().trim_end_matches('.')).and_then(|s| s.parse().ok()).unwrap_or(0.0)
        };
        let free = (pages("Pages free") + pages("Pages inactive") + pages("Pages purgeable")) * page;
        let batt = sh("pmset", &["-g", "batt"]);
        let on_ac = batt.contains("AC Power");
        let pct = batt.split('%').next().and_then(|s| s.rsplit(|c: char| !c.is_ascii_digit()).next()).and_then(|s| s.parse().ok());
        // HIDIdleTime is in nanoseconds.
        let idle_ns: f64 = sh("ioreg", &["-c", "IOHIDSystem", "-d", "4"]).lines().find(|l| l.contains("\"HIDIdleTime\"")).and_then(|l| l.rsplit('=').next()).and_then(|s| s.trim().parse().ok()).unwrap_or(f64::MAX);
        let apple = cfg!(target_arch = "aarch64");
        (total / 1e9, free / 1e9, on_ac, pct, idle_ns < 120e9, apple.then(|| "metal".into()), apple.then(|| "ane".into()))
    } else {
        let mi = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let kb = |k: &str| -> f64 { mi.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse().ok()).unwrap_or(0.0) };
        let mut on_ac = true;
        let mut pct = None;
        for e in std::fs::read_dir("/sys/class/power_supply").into_iter().flatten().flatten() {
            let p = e.path();
            let t = std::fs::read_to_string(p.join("type")).unwrap_or_default();
            if t.trim() == "Battery" {
                pct = std::fs::read_to_string(p.join("capacity")).ok().and_then(|s| s.trim().parse().ok());
                on_ac = std::fs::read_to_string(p.join("status")).map(|s| s.trim() != "Discharging").unwrap_or(true);
            }
        }
        let gpu = std::path::Path::new("/dev/nvidia0").exists().then(|| "cuda".to_string());
        (kb("MemTotal:") / 1e6, kb("MemAvailable:") / 1e6, on_ac, pct, false, gpu, None)
    };
    let avail = if battery_pct.is_some() { "awake" } else { "always" };
    Node {
        id: id.into(),
        caps: Caps { arch, cores, ram_gb: ram_gb as f32, gpu, npu, speed: 1.0, avail: avail.into(), usd_per_hr: 0.0 },
        state: State { idle_pct, ram_free_gb: ram_free_gb as f32, on_ac, battery_pct, user_active, heat: 0.0 },
        holds: vec![],
        env: None,
        time: Some(entity_proto::now()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn probe_is_sane() {
        let n = super::probe("me");
        assert!(n.caps.cores >= 1);
        assert!(n.caps.ram_gb > 0.1, "{n:?}");
        assert!((0.0..=100.0).contains(&n.state.idle_pct));
        let s = serde_json::to_string(&n).unwrap();
        assert_eq!(serde_json::from_str::<super::Node>(&s).unwrap(), n);
    }
}
