//! Placement: given a job and the fleet's adverts, pick a node.
//! `Rules` is v1 (a few readable rules). `Scorer` is v2 (one cost in seconds).
//! Both sit behind `Placer`, so either can be swapped without touching the rest.
use crate::node::Node;
use entity_proto::{Hash, Job, NodeId, WorkKind};

#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub node: NodeId,
    /// One short human line: why here.
    pub why: String,
}

pub trait Placer {
    /// `inputs` pairs each input hash with its size in bytes.
    fn place(&self, job: &Job, inputs: &[(Hash, u64)], nodes: &[Node]) -> Option<Placement>;
}

/// Hard filters both placers share: can this node run the job at all?
pub fn eligible(job: &Job, n: &Node) -> bool {
    if job.needs.gpu && n.caps.gpu.is_none() {
        return false;
    }
    if job.needs.ram_gb > 0.0 && n.state.ram_free_gb < job.needs.ram_gb {
        return false;
    }
    // Never drain a battery that is already low.
    if !n.state.on_ac && n.state.battery_pct.is_some_and(|b| b < 20.0) {
        return false;
    }
    true
}

/// `needs.kind` pins work before any placer runs: real-time work runs only at the node
/// holding the sensor (`near`, required); interactive work only on `near`, else on the
/// device asking (`local`). Sessions and batch jobs stay free to move.
pub fn pin(job: &Job, local: &str, nodes: &mut Vec<Node>) -> anyhow::Result<()> {
    let only = match (job.needs.kind, &job.needs.near) {
        (Some(WorkKind::Realtime), Some(near)) => near.as_str(),
        (Some(WorkKind::Realtime), None) => anyhow::bail!("realtime work needs `near` (the node with the sensor)"),
        (Some(WorkKind::Interactive), near) => near.as_deref().unwrap_or(local),
        _ => return Ok(()),
    };
    nodes.retain(|n| n.id == only);
    Ok(())
}

fn free_power(n: &Node) -> f32 {
    n.caps.cores as f32 * n.state.idle_pct / 100.0 * n.caps.speed
}

/// v1: near > holds the data > free, plugged-in, untouched, strongest.
pub struct Rules;

impl Placer for Rules {
    fn place(&self, job: &Job, inputs: &[(Hash, u64)], nodes: &[Node]) -> Option<Placement> {
        let ok: Vec<&Node> = nodes.iter().filter(|n| eligible(job, n)).collect();
        if let Some(near) = &job.needs.near {
            if let Some(n) = ok.iter().find(|n| &n.id == near) {
                return Some(Placement { node: n.id.clone(), why: format!("asked to run near {near}") });
            }
        }
        // Most input bytes already there; ties go to the node with more free power.
        let data = ok.iter().map(|n| (n, n.holds_bytes(inputs))).filter(|(_, b)| *b > 0);
        if let Some((n, b)) = data.max_by(|a, b| a.1.cmp(&b.1).then(free_power(a.0).total_cmp(&free_power(b.0)))) {
            return Some(Placement { node: n.id.clone(), why: format!("holds {} of the input", human(b)) });
        }
        let n = ok.iter().max_by(|a, b| {
            let k = |n: &Node| (!n.state.user_active, n.state.on_ac, free_power(n));
            let (ka, kb) = (k(a), k(b));
            (ka.0, ka.1).cmp(&(kb.0, kb.1)).then(ka.2.total_cmp(&kb.2))
        })?;
        Some(Placement { node: n.id.clone(), why: format!("most free power ({:.1} cores free)", free_power(n)) })
    }
}

/// v2: estimated cost in seconds = move + run + energy + "you are using it" + money.
pub struct Scorer {
    /// Core-seconds of work at speed 1.0 (from past runs of the same command, else a guess).
    pub work_s: f32,
    /// Bytes per second to move data onto a node that lacks it.
    pub link_bps: fn(&Node) -> f32,
    /// Seconds the user would trade for one dollar.
    pub s_per_usd: f32,
}

impl Default for Scorer {
    fn default() -> Self {
        Self { work_s: 10.0, link_bps: |n| if n.caps.avail == "rented" { 20e6 } else { 50e6 }, s_per_usd: 360.0 }
    }
}

impl Scorer {
    pub fn cost(&self, job: &Job, inputs: &[(Hash, u64)], n: &Node) -> f32 {
        let total: u64 = inputs.iter().map(|(_, s)| s).sum();
        let missing = total - n.holds_bytes(inputs);
        let mv = missing as f32 / (self.link_bps)(n);
        let run = self.work_s / free_power(n).max(0.25);
        let mut pen = 0.0;
        if !n.state.on_ac {
            pen += run * (1.0 - n.state.battery_pct.unwrap_or(100.0) / 100.0) * 2.0;
        }
        pen += run * n.state.heat;
        if n.state.user_active {
            pen += 30.0 + run;
        }
        let usd = (mv + run) / 3600.0 * n.caps.usd_per_hr;
        let near = match &job.needs.near {
            Some(id) if id != &n.id => 5.0,
            _ => 0.0,
        };
        mv + run + pen + usd * self.s_per_usd + near
    }
}

impl Placer for Scorer {
    fn place(&self, job: &Job, inputs: &[(Hash, u64)], nodes: &[Node]) -> Option<Placement> {
        let (n, c) = nodes
            .iter()
            .filter(|n| eligible(job, n))
            .map(|n| (n, self.cost(job, inputs, n)))
            .min_by(|a, b| a.1.total_cmp(&b.1))?;
        Some(Placement { node: n.id.clone(), why: format!("lowest cost ({c:.1}s)") })
    }
}

pub fn human(b: u64) -> String {
    match b {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{b} B"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::{Caps, State};
    use entity_proto::{JobState, Needs};

    fn node(id: &str, cores: u32, idle: f32, ac: bool, batt: Option<f32>, active: bool) -> Node {
        Node {
            id: id.into(),
            caps: Caps { cores, ram_gb: 16.0, speed: 1.0, ..Default::default() },
            state: State { idle_pct: idle, ram_free_gb: 8.0, on_ac: ac, battery_pct: batt, user_active: active, heat: 0.0 },
            holds: vec![],
            env: None,
            time: None,
        }
    }
    fn job(needs: Needs) -> Job {
        Job { id: "j".into(), run: vec!["true".into()], inputs: vec![], needs, env: None, cache: true, state: JobState::Queued, node: None, output: vec![] }
    }
    fn fleet() -> Vec<Node> {
        vec![node("backdesk", 4, 90.0, true, None, false), node("mac", 12, 80.0, true, Some(90.0), true), node("mini1", 8, 100.0, true, Some(100.0), false)]
    }

    #[test]
    fn near_wins() {
        let p = Rules.place(&job(Needs { near: Some("backdesk".into()), ..Default::default() }), &[], &fleet()).unwrap();
        assert_eq!(p.node, "backdesk");
    }
    #[test]
    fn data_wins() {
        let mut f = fleet();
        f[2].holds = vec!["b3:x".into()];
        let p = Rules.place(&job(Needs::default()), &[("b3:x".into(), 1 << 20)], &f).unwrap();
        assert_eq!(p.node, "mini1");
    }
    #[test]
    fn avoid_the_device_you_touch() {
        // The mac is strongest but in use; the idle 8-core mini wins.
        assert_eq!(Rules.place(&job(Needs::default()), &[], &fleet()).unwrap().node, "mini1");
    }
    #[test]
    fn gpu_filter_and_low_battery() {
        assert!(Rules.place(&job(Needs { gpu: true, ..Default::default() }), &[], &fleet()).is_none());
        let f = vec![node("phone", 8, 100.0, false, Some(10.0), false)];
        assert!(Rules.place(&job(Needs::default()), &[], &f).is_none());
    }
    #[test]
    fn scorer_moves_work_to_data_unless_much_stronger() {
        let mut f = fleet();
        f[0].holds = vec!["b3:big".into()];
        f[1].state.user_active = false;
        let s = Scorer::default();
        // 5 GB input on backdesk: moving it costs 100 s, so stay with the data.
        assert_eq!(s.place(&job(Needs::default()), &[("b3:big".into(), 5_000_000_000)], &f).unwrap().node, "backdesk");
        // 1 KB input and heavy work: the 12-core mac wins.
        let heavy = Scorer { work_s: 600.0, ..Default::default() };
        assert_eq!(heavy.place(&job(Needs::default()), &[("b3:big".into(), 1000)], &f).unwrap().node, "mac");
    }
    #[test]
    fn kind_pins_realtime_to_the_sensor_and_interactive_to_you() {
        let rt = |near: Option<&str>| job(Needs { kind: Some(WorkKind::Realtime), near: near.map(String::from), ..Default::default() });
        let mut f = fleet();
        pin(&rt(Some("mini1")), "mac", &mut f).unwrap();
        assert_eq!(f.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["mini1"]);
        assert!(pin(&rt(None), "mac", &mut fleet()).is_err());
        // Interactive stays on the device asking even though it is in use.
        let mut f = fleet();
        pin(&job(Needs { kind: Some(WorkKind::Interactive), ..Default::default() }), "mac", &mut f).unwrap();
        assert_eq!(Rules.place(&job(Needs::default()), &[], &f).unwrap().node, "mac");
        // Batch is free to move.
        let mut f = fleet();
        pin(&job(Needs { kind: Some(WorkKind::Batch), ..Default::default() }), "mac", &mut f).unwrap();
        assert_eq!(f.len(), 3);
    }
}
