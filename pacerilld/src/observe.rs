//! Observation log: what the machine, the network and the controller did, written as JSON Lines so
//! that which behaviours help in which environment can be read off real data instead of guessed.
//! Nothing here changes how shaping works.
//!
//! The control loop feeds each tick to an `Aggregator`, which closes the stream into records
//! (idle windows, upload episodes, events). A worker thread owns the file and every slow reading
//! (subprocesses, connects), so the control loop never waits on either.

use crate::control::{Action, BaseSrc, CutFeedback, Params, TrialEnd};
use crate::{net, probes};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Same line as the controller's `active_min_bps` / `idle_rx_max_bps`.
const ACTIVE_MBPS: f64 = 10.0;
const IDLE_RX_MAX_MBPS: f64 = 20.0;
/// An upload episode ends after this long below ACTIVE_MBPS.
pub const QUIET_S: f64 = 5.0;
/// Shorter bursts (a web page, a photo) are not episodes.
const CONFIRM_S: f64 = 3.0;
/// A pause between two ticks this long is a sleep or a stall of the daemon, not a quiet network.
pub const GAP_S: f64 = 2.0;
/// Idle ticks start this long after the last active one, like the controller's.
const IDLE_AFTER_ACTIVE_S: f64 = 2.0;
const IDLE_WINDOW_S: f64 = 300.0;
/// A window cut short by an episode or a network change is still written if it has this much.
const IDLE_MIN_S: f64 = 30.0;
const PING_KEEP: usize = 100_000;
const SERIES_MAX: usize = 60;
/// Spikes this far above the median ping count for the periodicity of delay spikes.
const SPIKE_MS: f64 = 10.0;

/// Looking at the neighbouring networks scans the air and disturbs the link (see
/// `probes::wifi_scan`), so it is rare and never during an upload.
const SCAN_EVERY: Duration = Duration::from_secs(1800);
const SCAN_FIRST: Duration = Duration::from_secs(120);
/// Pings sent up to this long after a scan ends are still affected, and the delay window of a tick
/// reaches back over 1.4 s of them.
const SCAN_MARGIN_S: f64 = 1.5;
const SAMPLE_EVERY: Duration = Duration::from_secs(60);
const CONNECT_EVERY: Duration = Duration::from_secs(5);
const WIFI_EVERY: Duration = Duration::from_secs(300);
const WIFI_MIN_AGE: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Cloudflare's resolver, which the daemon already pings for the path check: answers from nearby
/// everywhere, so the connect time reflects the local link rather than a far server.
const CONNECT_TARGET: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), 443);
const LOG_MAX: u64 = 16 << 20;

/// Wall-clock spans (start, end) in which a Wi-Fi scan ran; the end is infinite while it runs. Pings
/// sent inside are not counted in any delay statistic.
static SCANS: Mutex<Vec<(f64, f64)>> = Mutex::new(Vec::new());

fn scan_begin() {
    let mut s = SCANS.lock().unwrap();
    let now = crate::wall_now();
    s.retain(|&(_, end)| end > now - 600.0);
    s.push((now, f64::INFINITY));
}

fn scan_end() {
    if let Some(last) = SCANS.lock().unwrap().last_mut() {
        last.1 = crate::wall_now() + SCAN_MARGIN_S;
    }
}

fn in_scan(wall: f64) -> bool {
    SCANS
        .lock()
        .unwrap()
        .iter()
        .any(|&(a, b)| wall >= a - 0.2 && wall <= b)
}

#[derive(Clone)]
pub struct Tick {
    pub wall: f64,
    pub mode: &'static str,
    pub shaping: bool,
    pub signal: bool,
    pub src: &'static str,
    /// Why `src` is not the hop although it is wanted; see `Link::hop_why`.
    pub hop_why: Option<&'static str>,
    pub cap_mbps: f64,
    pub tx_mbps: f64,
    pub rx_mbps: f64,
    pub rtt_ms: Option<f64>,
    /// No ping of `rtt_ms`'s window was unanswered. Unanswered pings count as 1000 ms there, which
    /// reads a deep queue correctly under load but is no idle delay.
    pub rtt_complete: bool,
    /// So many were unanswered that `rtt_ms` is that stand-in.
    pub rtt_lost: bool,
    pub base_ms: Option<f64>,
    pub q_ms: Option<f64>,
    pub margin_ms: Option<f64>,
    pub action: Option<Action>,
    pub cut_feedback: Option<CutFeedback>,
    pub trial: bool,
    pub trial_end: Option<TrialEnd>,
    pub base_src: Option<BaseSrc>,
    pub paused: bool,
    pub probe_rtt_ms: Option<f64>,
    pub probe_drained: Option<bool>,
    /// How late the tick ran against its schedule.
    pub late_ms: f64,
    pub target_ms: f64,
    /// Pings settled on this tick: (wall time sent, RTT or None when lost).
    pub gw_pings: Vec<(f64, Option<f64>)>,
    pub hop_pings: Vec<(f64, Option<f64>)>,
    /// An IPv4 router beyond the gateway, where there is no IPv6 hop (`PathProbe`).
    pub hop4_pings: Vec<(f64, Option<f64>)>,
    /// A download runs (the controller's line: received above 20 Mbps and above an upload's ACKs).
    pub down_busy: bool,
    pub down_shaping: bool,
    pub down_cap_mbps: Option<f64>,
    pub down_base_ms: Option<f64>,
    pub down_margin_ms: Option<f64>,
    pub down_action: Option<Action>,
    pub down_cut_feedback: Option<CutFeedback>,
    pub down_trial: bool,
    pub down_trial_end: Option<TrialEnd>,
    pub down_target_ms: f64,
    /// This tick's upload / download is left uncontrolled to compare against (`holdout.rs`).
    pub holdout_up: bool,
    pub holdout_down: bool,
}

type Pings = Vec<(f64, Option<f64>)>;

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn quantile(sorted: &[f64], q: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * q).round() as usize]
}

fn qs(v: &[f64]) -> Value {
    if v.is_empty() {
        return Value::Null;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let at = |q| round2(quantile(&s, q));
    json!({"n": s.len(), "min": at(0.0), "p50": at(0.5), "p90": at(0.9), "p99": at(0.99), "max": at(1.0)})
}

fn answered(p: &Pings) -> Vec<f64> {
    p.iter().filter_map(|&(_, ms)| ms).collect()
}

fn ping_summary(p: &Pings) -> Value {
    json!({"total": p.len(), "lost": p.iter().filter(|x| x.1.is_none()).count(), "ms": qs(&answered(p))})
}

/// How often delay spikes start, in 100 ms bins (the ping interval): Wi-Fi background scans and
/// AWDL show up as a fixed period here. Only the most common gaps are kept.
fn spike_gaps(p: &Pings) -> Value {
    let v = answered(p);
    if v.len() < 100 {
        return Value::Null;
    }
    let mut s = v.clone();
    s.sort_by(f64::total_cmp);
    let thr = quantile(&s, 0.5) + SPIKE_MS;
    let mut onsets: Vec<f64> = Vec::new();
    for &(t, ms) in p {
        if ms.is_some_and(|m| m > thr) && onsets.last().is_none_or(|&l| t - l > 0.3) {
            onsets.push(t);
        }
    }
    let mut bins: HashMap<u32, u32> = HashMap::new();
    let mut gaps = 0;
    for w in onsets.windows(2) {
        let g = w[1] - w[0];
        if g < 5.0 {
            *bins.entry((g * 10.0).round() as u32).or_default() += 1;
            gaps += 1;
        }
    }
    let mut top: Vec<(u32, u32)> = bins.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    json!({
        "threshold_ms": round2(thr),
        "spikes": onsets.len(),
        "gaps": gaps,
        "top_gap_ms": top.iter().take(3).map(|&(b, n)| json!([b * 100, n])).collect::<Vec<_>>(),
    })
}

/// Cuts whose effect was watched, and those after which the delay stayed although the rate fell.
#[derive(Default)]
struct Cuts {
    waiting: u32,
    persisted: u32,
    prev: Option<CutFeedback>,
}

impl Cuts {
    fn add(&mut self, f: Option<CutFeedback>) {
        if f != self.prev {
            match f {
                Some(CutFeedback::Waiting) => self.waiting += 1,
                Some(CutFeedback::DelayPersisted) => self.persisted += 1,
                None => {}
            }
            self.prev = f;
        }
    }

    fn json(&self) -> Value {
        json!({"observed": self.waiting, "delay_persisted": self.persisted})
    }
}

/// Trials of a raised cap. One cut off by a mode or network change counts only as started.
#[derive(Default)]
struct Trials {
    started: u32,
    kept: u32,
    undone: u32,
    on: bool,
}

impl Trials {
    fn add(&mut self, on: bool, end: Option<TrialEnd>) {
        self.started += (on && !self.on) as u32;
        self.on = on;
        match end {
            Some(TrialEnd::Kept) => self.kept += 1,
            Some(TrialEnd::Undone) => self.undone += 1,
            None => {}
        }
    }

    fn json(&self) -> Value {
        json!({"started": self.started, "kept": self.kept, "undone": self.undone})
    }
}

/// Ticks whose signal window missed answers, and those where the delay itself was the stand-in.
#[derive(Default)]
struct Unanswered {
    some: u32,
    most: u32,
}

impl Unanswered {
    fn add(&mut self, t: &Tick) {
        self.some += !t.rtt_complete as u32;
        self.most += t.rtt_lost as u32;
    }

    fn json(&self) -> Value {
        json!({"some": self.some, "most": self.most})
    }
}

#[derive(Default)]
struct Idle {
    start: f64,
    last: f64,
    ticks: u32,
    rtt: Vec<f64>,
    late: Vec<f64>,
    gw: Pings,
    hop: Pings,
    hop4: Pings,
    unanswered: Unanswered,
    signal_lost: u32,
    src_hop: u32,
    hop_why: Option<&'static str>,
    tx: f64,
    rx: f64,
}

#[derive(Default)]
struct Episode {
    /// Ticks below ACTIVE_MBPS since the last active one: part of the upload only if it resumes
    /// (a dip), dropped when the episode ends so the quiet that ends it is not averaged in.
    tail: Vec<Tick>,
    id: u64,
    start: f64,
    last_active: f64,
    last: f64,
    confirmed: bool,
    ticks: u32,
    modes: HashMap<&'static str, u32>,
    src_hop: u32,
    hop_why: Option<&'static str>,
    tx: Vec<f64>,
    cap: Vec<f64>,
    rtt: Vec<f64>,
    rise: Vec<f64>,
    q: Vec<f64>,
    margin: Vec<f64>,
    base: Vec<f64>,
    late: Vec<f64>,
    gw: Pings,
    hop: Pings,
    hop4: Pings,
    unanswered: Unanswered,
    idle_ref: Option<f64>,
    binding: u32,
    shaping_ticks: u32,
    dec: u32,
    inc: u32,
    hold: u32,
    cuts: Cuts,
    trials: Trials,
    signal_lost: u32,
    pauses: u32,
    probes: Vec<f64>,
    probes_undrained: u32,
    base_src: [u32; 3],
    target_ms: f64,
    holdout_ticks: u32,
    series: Vec<[Option<f64>; 4]>,
}

/// A stretch of download: the same lines as an upload episode, on what was received.
#[derive(Default)]
struct Download {
    tail: Vec<Tick>,
    id: u64,
    start: f64,
    last_active: f64,
    last: f64,
    confirmed: bool,
    ticks: u32,
    modes: HashMap<&'static str, u32>,
    hop_why: Option<&'static str>,
    holdout_ticks: u32,
    shaping_ticks: u32,
    binding: u32,
    rx: Vec<f64>,
    tx: Vec<f64>,
    cap: Vec<f64>,
    rtt: Vec<f64>,
    rise: Vec<f64>,
    base: Vec<f64>,
    margin: Vec<f64>,
    late: Vec<f64>,
    gw: Pings,
    hop: Pings,
    hop4: Pings,
    unanswered: Unanswered,
    idle_ref: Option<f64>,
    dec: u32,
    inc: u32,
    hold: u32,
    cuts: Cuts,
    trials: Trials,
    q: Vec<f64>,
    signal_lost: u32,
    target_ms: f64,
    series: Vec<[Option<f64>; 4]>,
}

pub enum Emit {
    Record(Value),
    EpisodeStart(u64),
    EpisodeEnd(u64, Value),
    DownloadStart(u64),
    DownloadEnd(u64, Value),
}

#[derive(Default)]
pub struct Aggregator {
    net: Option<String>,
    last_wall: Option<f64>,
    last_active: f64,
    mode: Option<&'static str>,
    signal: Option<bool>,
    src: Option<&'static str>,
    idle: Option<Idle>,
    idle_ref: Option<f64>,
    ep: Option<Episode>,
    dl: Option<Download>,
    next_id: u64,
    paused_reported: bool,
}

impl Aggregator {
    pub fn new() -> Aggregator {
        Aggregator {
            last_active: f64::NEG_INFINITY,
            ..Default::default()
        }
    }

    fn rec(&self, kind: &str, wall: f64, body: Value) -> Value {
        let mut m = Map::new();
        m.insert("type".into(), kind.into());
        m.insert("wall".into(), round2(wall).into());
        m.insert("net".into(), self.net.clone().into());
        if let Value::Object(b) = body {
            m.extend(b);
        }
        Value::Object(m)
    }

    fn event(&self, wall: f64, name: &str, detail: Value, out: &mut Vec<Emit>) {
        let mut d = json!({ "event": name });
        d.as_object_mut().unwrap().extend(match detail {
            Value::Object(m) => m,
            _ => Map::new(),
        });
        out.push(Emit::Record(self.rec("event", wall, d)));
    }

    /// The default route changed to another network: what was learned about the old one is
    /// written out, then everything starts over for the new one.
    pub fn network(&mut self, wall: f64, id: String, out: &mut Vec<Emit>) {
        self.flush_idle(true, out);
        self.close_episode("network_changed", out);
        self.close_download("network_changed", out);
        self.idle_ref = None;
        self.net = Some(id);
        self.event(wall, "network_changed", json!({}), out);
    }

    /// What the signal is made of for the network just joined (or found later).
    pub fn link(&mut self, wall: f64, detail: Value, out: &mut Vec<Emit>) {
        self.event(wall, "link", detail, out);
    }

    /// `probes::ipv4_path` of the network just joined.
    pub fn ipv4_path(&mut self, wall: f64, detail: Value, out: &mut Vec<Emit>) {
        self.event(wall, "ipv4_path", detail, out);
    }

    /// Reported once per stretch of paused ticks, not on every tick of it.
    pub fn shaping_paused(&mut self, wall: f64, why: &str, out: &mut Vec<Emit>) {
        if !self.paused_reported {
            self.paused_reported = true;
            self.event(wall, "shaping_paused", json!({ "why": why }), out);
        }
    }

    pub fn feed(&mut self, t: &Tick, out: &mut Vec<Emit>) {
        self.paused_reported = false;
        if let Some(prev) = self.last_wall
            && t.wall - prev > GAP_S
        {
            // Sleep or a stalled daemon: neither side of the gap belongs to a stretch of idle or upload.
            self.event(
                t.wall,
                "gap",
                json!({ "seconds": round2(t.wall - prev) }),
                out,
            );
            self.flush_idle(true, out);
            self.close_episode("gap", out);
            self.close_download("gap", out);
        }
        self.last_wall = Some(t.wall);
        for (name, old, new) in [
            ("mode", self.mode.map(Value::from), Value::from(t.mode)),
            (
                "signal",
                self.signal.map(Value::from),
                Value::from(t.signal),
            ),
            ("signal_src", self.src.map(Value::from), Value::from(t.src)),
        ] {
            if old.as_ref().is_some_and(|o| *o != new) {
                self.event(t.wall, name, json!({ "from": old, "to": new }), out);
            }
        }
        self.mode = Some(t.mode);
        self.signal = Some(t.signal);
        self.src = Some(t.src);

        if t.tx_mbps > ACTIVE_MBPS {
            self.last_active = t.wall;
            if self.ep.is_none() {
                self.next_id += 1;
                self.ep = Some(Episode {
                    id: self.next_id,
                    start: t.wall,
                    last_active: t.wall,
                    idle_ref: self.provisional_idle_ref(),
                    ..Default::default()
                });
            }
        }
        if self.ep.is_some() {
            if t.tx_mbps > ACTIVE_MBPS {
                self.ep.as_mut().unwrap().last_active = t.wall;
                for dip in std::mem::take(&mut self.ep.as_mut().unwrap().tail) {
                    self.add_to_episode(&dip, out);
                }
                self.add_to_episode(t, out);
            } else {
                self.ep.as_mut().unwrap().tail.push(t.clone());
            }
            let ep = self.ep.as_ref().unwrap();
            if t.wall - ep.last_active > QUIET_S {
                self.close_episode("quiet", out);
            }
        } else if t.rx_mbps < IDLE_RX_MAX_MBPS && t.wall - self.last_active > IDLE_AFTER_ACTIVE_S {
            self.add_to_idle(t);
            if t.wall - self.idle.as_ref().unwrap().start >= IDLE_WINDOW_S {
                self.flush_idle(false, out);
            }
        }
        self.feed_download(t, out);
    }

    /// Downloads are tracked on their own: a fast download's ACKs alone can open an upload episode
    /// (above ACTIVE_MBPS at ~1 Gbps), so the two may overlap.
    fn feed_download(&mut self, t: &Tick, out: &mut Vec<Emit>) {
        if t.down_busy && self.dl.is_none() {
            self.next_id += 1;
            self.dl = Some(Download {
                id: self.next_id,
                start: t.wall,
                last_active: t.wall,
                idle_ref: self.provisional_idle_ref(),
                ..Default::default()
            });
        }
        let Some(dl) = self.dl.as_mut() else { return };
        if t.down_busy {
            dl.last_active = t.wall;
            for dip in std::mem::take(&mut dl.tail) {
                self.add_to_download(&dip, out);
            }
            self.add_to_download(t, out);
        } else {
            dl.tail.push(t.clone());
        }
        if t.wall - self.dl.as_ref().unwrap().last_active > QUIET_S {
            self.close_download("quiet", out);
        }
    }

    fn add_to_download(&mut self, t: &Tick, out: &mut Vec<Emit>) {
        let confirm = {
            let dl = self.dl.as_mut().unwrap();
            dl.last = t.wall;
            dl.ticks += 1;
            *dl.modes.entry(t.mode).or_default() += 1;
            dl.holdout_ticks += t.holdout_down as u32;
            dl.rx.push(t.rx_mbps);
            dl.tx.push(t.tx_mbps);
            dl.late.push(t.late_ms);
            dl.target_ms = t.down_target_ms;
            if t.down_shaping {
                dl.shaping_ticks += 1;
                if let Some(c) = t.down_cap_mbps {
                    dl.cap.push(c);
                    if t.rx_mbps >= 0.75 * c {
                        dl.binding += 1;
                    }
                }
            }
            if let Some(r) = t.rtt_ms {
                dl.rtt.push(r);
                dl.rise.extend(dl.idle_ref.map(|b| r - b));
            }
            if let (Some(r), Some(b)) = (t.rtt_ms, t.down_base_ms) {
                dl.q.push(r - b);
            }
            dl.base.extend(t.down_base_ms);
            dl.margin.extend(t.down_margin_ms);
            match t.down_action {
                Some(Action::Dec) => dl.dec += 1,
                Some(Action::Inc) => dl.inc += 1,
                Some(Action::Hold) => dl.hold += 1,
                None => {}
            }
            dl.cuts.add(t.down_cut_feedback);
            dl.trials.add(t.down_trial, t.down_trial_end);
            dl.unanswered.add(t);
            dl.signal_lost += !t.signal as u32;
            dl.hop_why = t.hop_why;
            if dl.gw.len() < PING_KEEP {
                dl.gw.extend_from_slice(&t.gw_pings);
                dl.hop.extend_from_slice(&t.hop_pings);
                dl.hop4.extend_from_slice(&t.hop4_pings);
            }
            if dl.ticks.is_multiple_of(5) {
                dl.series.push([
                    Some(t.wall - dl.start),
                    Some(t.rx_mbps),
                    t.down_shaping.then_some(t.down_cap_mbps).flatten(),
                    t.rtt_ms,
                ]);
            }
            !dl.confirmed && t.wall - dl.start >= CONFIRM_S
        };
        if confirm {
            self.dl.as_mut().unwrap().confirmed = true;
            self.flush_idle(true, out);
            out.push(Emit::DownloadStart(self.dl.as_ref().unwrap().id));
        }
    }

    fn close_download(&mut self, why: &str, out: &mut Vec<Emit>) {
        let Some(dl) = self.dl.take() else { return };
        if !dl.confirmed {
            return;
        }
        let frac = |n: usize, d: usize| (d > 0).then(|| round2(n as f64 / d as f64));
        let over = |ms: f64| frac(dl.rise.iter().filter(|&&r| r > ms).count(), dl.rise.len());
        let step = dl.series.len().div_ceil(SERIES_MAX).max(1);
        let series: Vec<Value> = dl
            .series
            .iter()
            .step_by(step)
            .map(|r| json!(r.map(|x| x.map(round2))))
            .collect();
        let body = json!({
            "id": dl.id,
            "end_reason": why,
            "dur_s": round2(dl.last - dl.start),
            "ticks": dl.ticks,
            "mode_ticks": dl.modes,
            "holdout_ticks": dl.holdout_ticks,
            "shaping_ticks": dl.shaping_ticks,
            "target_ms": dl.target_ms,
            "rx_mbps": qs(&dl.rx),
            "tx_mbps": qs(&dl.tx),
            "cap_mbps": qs(&dl.cap),
            "binding_frac": frac(dl.binding as usize, dl.shaping_ticks as usize),
            "rtt_ms": qs(&dl.rtt),
            "idle_ref_ms": dl.idle_ref.map(round2),
            "rise_ms": qs(&dl.rise),
            "rise_over_3ms_frac": over(3.0),
            "rise_over_7ms_frac": over(7.0),
            "rise_over_10ms_frac": over(10.0),
            "base_ms": qs(&dl.base),
            "margin_ms": qs(&dl.margin),
            "q_ms": qs(&dl.q),
            "actions": {"dec": dl.dec, "inc": dl.inc, "hold": dl.hold},
            "cuts": dl.cuts.json(),
            "trials": dl.trials.json(),
            "unanswered_ticks": dl.unanswered.json(),
            "signal_lost_ticks": dl.signal_lost,
            "hop_why": dl.hop_why,
            "gw_ping": ping_summary(&dl.gw),
            "hop_ping": ping_summary(&dl.hop),
            "hop4_ping": ping_summary(&dl.hop4),
            "late_ms": qs(&dl.late),
            "series_t_rx_cap_rtt": series,
        });
        out.push(Emit::DownloadEnd(
            dl.id,
            self.rec("download", dl.start, body),
        ));
    }

    fn provisional_idle_ref(&self) -> Option<f64> {
        match &self.idle {
            Some(i) if i.rtt.len() >= 50 => {
                let mut s = i.rtt.clone();
                s.sort_by(f64::total_cmp);
                Some(quantile(&s, 0.5))
            }
            _ => self.idle_ref,
        }
    }

    fn add_to_idle(&mut self, t: &Tick) {
        let i = self.idle.get_or_insert_with(|| Idle {
            start: t.wall,
            ..Default::default()
        });
        i.last = t.wall;
        i.ticks += 1;
        // While the signal is lost, the window's unanswered pings make its delay 1000 ms.
        if t.signal && t.rtt_complete {
            i.rtt.extend(t.rtt_ms);
        }
        i.late.push(t.late_ms);
        i.gw.extend_from_slice(&t.gw_pings);
        i.hop.extend_from_slice(&t.hop_pings);
        i.hop4.extend_from_slice(&t.hop4_pings);
        i.unanswered.add(t);
        i.signal_lost += !t.signal as u32;
        i.src_hop += (t.src == "hop") as u32;
        i.hop_why = t.hop_why;
        i.tx += t.tx_mbps;
        i.rx += t.rx_mbps;
    }

    fn flush_idle(&mut self, partial: bool, out: &mut Vec<Emit>) {
        let Some(i) = self.idle.take() else { return };
        if partial && i.last - i.start < IDLE_MIN_S {
            return;
        }
        if !i.rtt.is_empty() {
            let mut s = i.rtt.clone();
            s.sort_by(f64::total_cmp);
            self.idle_ref = Some(quantile(&s, 0.5));
        }
        let n = i.ticks.max(1) as f64;
        out.push(Emit::Record(self.rec(
            "idle",
            i.start,
            json!({
                "span_s": round2(i.last - i.start),
                "ticks": i.ticks,
                "signal_lost_ticks": i.signal_lost,
                "hop_signal_ticks": i.src_hop,
                "hop_why": i.hop_why,
                "tx_mbps_mean": round2(i.tx / n),
                "rx_mbps_mean": round2(i.rx / n),
                "rtt_ms": qs(&i.rtt),
                "gw_ping": ping_summary(&i.gw),
                "hop_ping": ping_summary(&i.hop),
                "hop4_ping": ping_summary(&i.hop4),
                "unanswered_ticks": i.unanswered.json(),
                "gw_spikes": spike_gaps(&i.gw),
                "hop_spikes": spike_gaps(&i.hop),
                "late_ms": qs(&i.late),
            }),
        )));
    }

    fn add_to_episode(&mut self, t: &Tick, out: &mut Vec<Emit>) {
        let confirm = {
            let ep = self.ep.as_mut().unwrap();
            ep.last = t.wall;
            ep.ticks += 1;
            *ep.modes.entry(t.mode).or_default() += 1;
            ep.src_hop += (t.src == "hop") as u32;
            ep.hop_why = t.hop_why;
            ep.tx.push(t.tx_mbps);
            ep.late.push(t.late_ms);
            ep.target_ms = t.target_ms;
            ep.holdout_ticks += t.holdout_up as u32;
            if t.shaping {
                ep.cap.push(t.cap_mbps);
                ep.shaping_ticks += 1;
                if t.tx_mbps >= 0.75 * t.cap_mbps {
                    ep.binding += 1;
                }
            }
            if let Some(r) = t.rtt_ms {
                ep.rtt.push(r);
                ep.rise.extend(ep.idle_ref.map(|b| r - b));
            }
            ep.q.extend(t.q_ms);
            ep.margin.extend(t.margin_ms);
            ep.base.extend(t.base_ms);
            match t.action {
                Some(Action::Dec) => ep.dec += 1,
                Some(Action::Inc) => ep.inc += 1,
                Some(Action::Hold) => ep.hold += 1,
                None => {}
            }
            ep.cuts.add(t.cut_feedback);
            ep.trials.add(t.trial, t.trial_end);
            ep.unanswered.add(t);
            ep.signal_lost += !t.signal as u32;
            ep.pauses += t.paused as u32;
            if let Some(p) = t.probe_rtt_ms {
                ep.probes.push(p);
                ep.probes_undrained += (t.probe_drained == Some(false)) as u32;
            }
            if let Some(b) = t.base_src {
                ep.base_src[b as usize] += 1;
            }
            if ep.gw.len() < PING_KEEP {
                ep.gw.extend_from_slice(&t.gw_pings);
                ep.hop.extend_from_slice(&t.hop_pings);
                ep.hop4.extend_from_slice(&t.hop4_pings);
            }
            if ep.ticks % 5 == 0 {
                ep.series.push([
                    Some(t.wall - ep.start),
                    Some(t.tx_mbps),
                    t.shaping.then_some(t.cap_mbps),
                    t.rtt_ms,
                ]);
            }
            !ep.confirmed && t.wall - ep.start >= CONFIRM_S
        };
        if confirm {
            self.ep.as_mut().unwrap().confirmed = true;
            self.flush_idle(true, out);
            out.push(Emit::EpisodeStart(self.ep.as_ref().unwrap().id));
        }
    }

    fn close_episode(&mut self, why: &str, out: &mut Vec<Emit>) {
        let Some(ep) = self.ep.take() else { return };
        if !ep.confirmed {
            return;
        }
        let dur = ep.last - ep.start;
        let frac = |n: usize, d: usize| (d > 0).then(|| round2(n as f64 / d as f64));
        let over = |ms: f64| frac(ep.rise.iter().filter(|&&r| r > ms).count(), ep.rise.len());
        let step = ep.series.len().div_ceil(SERIES_MAX).max(1);
        let series: Vec<Value> = ep
            .series
            .iter()
            .step_by(step)
            .map(|r| json!(r.map(|x| x.map(round2))))
            .collect();
        let body = json!({
            "id": ep.id,
            "end_reason": why,
            "dur_s": round2(dur),
            "ticks": ep.ticks,
            "mode_ticks": ep.modes,
            "holdout_ticks": ep.holdout_ticks,
            "hop_signal_ticks": ep.src_hop,
            "hop_why": ep.hop_why,
            "shaping_ticks": ep.shaping_ticks,
            "target_ms": ep.target_ms,
            "tx_mbps": qs(&ep.tx),
            "cap_mbps": qs(&ep.cap),
            "binding_frac": frac(ep.binding as usize, ep.shaping_ticks as usize),
            "rtt_ms": qs(&ep.rtt),
            "idle_ref_ms": ep.idle_ref.map(round2),
            "rise_ms": qs(&ep.rise),
            "rise_over_3ms_frac": over(3.0),
            "rise_over_10ms_frac": over(10.0),
            "q_ms": qs(&ep.q),
            "margin_ms": qs(&ep.margin),
            "base_ms": qs(&ep.base),
            "base_src_ticks": {"idle": ep.base_src[0], "probe": ep.base_src[1], "min": ep.base_src[2]},
            "actions": {"dec": ep.dec, "inc": ep.inc, "hold": ep.hold},
            "cuts": ep.cuts.json(),
            "trials": ep.trials.json(),
            "unanswered_ticks": ep.unanswered.json(),
            "signal_lost_ticks": ep.signal_lost,
            "pauses": ep.pauses,
            "probes": {"rtt_ms": qs(&ep.probes), "undrained": ep.probes_undrained},
            "gw_ping": ping_summary(&ep.gw),
            "hop_ping": ping_summary(&ep.hop),
            "hop4_ping": ping_summary(&ep.hop4),
            "gw_spikes": spike_gaps(&ep.gw),
            "hop_spikes": spike_gaps(&ep.hop),
            "late_ms": qs(&ep.late),
            "series_t_tx_cap_rtt": series,
        });
        out.push(Emit::EpisodeEnd(ep.id, self.rec("upload", ep.start, body)));
    }
}

enum Job {
    Record(Value),
    Network(Value),
    EpisodeStart(u64),
    EpisodeEnd(u64, Value),
    DownloadStart(u64),
    DownloadEnd(u64, Value),
    Wifi(Value),
    /// The worker holds a sender of its own for the Wi-Fi reader, so the channel never closes by
    /// itself.
    Stop,
}

pub struct Observer {
    agg: Aggregator,
    tx: Option<Sender<Job>>,
    worker: Option<JoinHandle<()>>,
}

impl Observer {
    pub fn start(path: &str, observe_only: bool) -> io::Result<Observer> {
        let log = Log::open(path)?;
        let (tx, rx) = mpsc::channel();
        let mut w = Worker::new(log, tx.clone());
        let handle = thread::Builder::new()
            .name("observe".into())
            .spawn(move || w.run(rx))?;
        let o = Observer {
            agg: Aggregator::new(),
            tx: Some(tx),
            worker: Some(handle),
        };
        o.send(Job::Record(json!({
            "type": "start",
            "wall": crate::wall_now(),
            "version": env!("CARGO_PKG_VERSION"),
            "observe_only": observe_only,
            "host": probes::host_info(),
            "params": Params::default(),
        })));
        Ok(o)
    }

    fn send(&self, j: Job) {
        // The worker is gone only after it reported a failure of its own.
        let _ = self.tx.as_ref().unwrap().send(j);
    }

    fn dispatch(&self, out: Vec<Emit>) {
        for e in out {
            self.send(match e {
                Emit::Record(v) => Job::Record(v),
                Emit::EpisodeStart(id) => Job::EpisodeStart(id),
                Emit::EpisodeEnd(id, v) => Job::EpisodeEnd(id, v),
                Emit::DownloadStart(id) => Job::DownloadStart(id),
                Emit::DownloadEnd(id, v) => Job::DownloadEnd(id, v),
            });
        }
    }

    pub fn network(&mut self, route: &net::Route) {
        let info = probes::network_info(&route.iface, route.gateway, route.tunnel.as_deref());
        let mut out = Vec::new();
        self.agg.network(
            crate::wall_now(),
            info["id"].as_str().unwrap().to_string(),
            &mut out,
        );
        self.dispatch(out);
        self.send(Job::Network(info));
    }

    pub fn link(&mut self, detail: Value) {
        let mut out = Vec::new();
        self.agg.link(crate::wall_now(), detail, &mut out);
        self.dispatch(out);
    }

    pub fn ipv4_path(&mut self, detail: Value) {
        let mut out = Vec::new();
        self.agg.ipv4_path(crate::wall_now(), detail, &mut out);
        self.dispatch(out);
    }

    pub fn shaping_paused(&mut self, why: &str) {
        let mut out = Vec::new();
        self.agg.shaping_paused(crate::wall_now(), why, &mut out);
        self.dispatch(out);
    }

    pub fn feed(&mut self, t: &Tick) {
        let mut t = t.clone();
        if in_scan(t.wall) {
            t.rtt_ms = None;
        }
        t.gw_pings.retain(|&(w, _)| !in_scan(w));
        t.hop_pings.retain(|&(w, _)| !in_scan(w));
        t.hop4_pings.retain(|&(w, _)| !in_scan(w));
        let mut out = Vec::new();
        self.agg.feed(&t, &mut out);
        self.dispatch(out);
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        self.send(Job::Stop);
        drop(self.tx.take());
        if let Some(h) = self.worker.take()
            && h.join().is_err()
        {
            eprintln!("pacerilld: observation worker panicked");
        }
    }
}

struct Log {
    path: String,
    file: File,
    bytes: u64,
}

impl Log {
    fn open(path: &str) -> io::Result<Log> {
        // Process names are recorded; the log is for the admin group only.
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o640)
            .open(path)?;
        let bytes = file.metadata()?.len();
        Ok(Log {
            path: path.into(),
            file,
            bytes,
        })
    }

    fn write(&mut self, v: &Value) -> io::Result<()> {
        let mut line = serde_json::to_vec(v)?;
        line.push(b'\n');
        if self.bytes + line.len() as u64 > LOG_MAX {
            // One older file is kept: a long-running daemon must not fill the disk.
            fs::rename(&self.path, format!("{}.1", self.path))?;
            *self = Log::open(&self.path.clone())?;
        }
        self.file.write_all(&line)?;
        self.bytes += line.len() as u64;
        Ok(())
    }
}

struct Snap {
    nettop: Result<HashMap<String, probes::Proc>, String>,
    ifc: Result<net::CountersExt, String>,
    cpu_s: Result<f64, String>,
    dn: Result<Value, String>,
}

fn snap(iface: &str) -> Snap {
    let s = |e: io::Error| e.to_string();
    Snap {
        nettop: probes::nettop().map_err(s),
        ifc: net::counters_ext(iface).map_err(s),
        cpu_s: probes::own_cpu_s().map_err(s),
        dn: crate::shaper::flows().map_err(s).map(|f| {
            json!({
                "flows": f.len(),
                "drops": f.iter().map(|x| x.drops as u64).sum::<u64>(),
                "max_queue_bytes": f.iter().map(|x| x.len_bytes).max().unwrap_or(0),
            })
        }),
    }
}

fn wrapped(a: u32, b: u32) -> u32 {
    b.wrapping_sub(a)
}

/// Counters accumulated between two snapshots, with what failed to be read named in `errors`.
fn diff(a: &Snap, b: &Snap) -> Value {
    let errors: Vec<&str> = [
        a.nettop.as_ref().err(),
        b.nettop.as_ref().err(),
        a.ifc.as_ref().err(),
        b.ifc.as_ref().err(),
        b.dn.as_ref().err(),
    ]
    .into_iter()
    .flatten()
    .map(String::as_str)
    .collect();
    let procs = match (&a.nettop, &b.nettop) {
        (Ok(x), Ok(y)) => {
            let mut v: Vec<(&String, probes::Proc)> = y
                .iter()
                .map(|(n, p)| {
                    let q = x.get(n).copied().unwrap_or_default();
                    (
                        n,
                        probes::Proc {
                            bytes_in: p.bytes_in.saturating_sub(q.bytes_in),
                            bytes_out: p.bytes_out.saturating_sub(q.bytes_out),
                            rx_dupe: p.rx_dupe.saturating_sub(q.rx_dupe),
                            rx_ooo: p.rx_ooo.saturating_sub(q.rx_ooo),
                            retx: p.retx.saturating_sub(q.retx),
                        },
                    )
                })
                .collect();
            v.sort_by_key(|(_, p)| std::cmp::Reverse(p.bytes_out));
            let tot = v.iter().fold(probes::Proc::default(), |mut t, (_, p)| {
                t.bytes_in += p.bytes_in;
                t.bytes_out += p.bytes_out;
                t.rx_dupe += p.rx_dupe;
                t.rx_ooo += p.rx_ooo;
                t.retx += p.retx;
                t
            });
            let mut by_in = v.clone();
            by_in.sort_by_key(|(_, p)| std::cmp::Reverse(p.bytes_in));
            json!({
                "total": {"bytes_in": tot.bytes_in, "bytes_out": tot.bytes_out, "retx_bytes": tot.retx,
                          "rx_dupe_pkts": tot.rx_dupe, "rx_ooo_pkts": tot.rx_ooo},
                "top_download": by_in.iter().take(5).map(|(n, p)| json!({
                    "name": n, "bytes_in": p.bytes_in})).collect::<Vec<_>>(),
                "top_upload": v.iter().take(5).map(|(n, p)| json!({
                    "name": n, "bytes_out": p.bytes_out, "retx_bytes": p.retx})).collect::<Vec<_>>(),
            })
        }
        _ => Value::Null,
    };
    let ifc = match (&a.ifc, &b.ifc) {
        (Ok(x), Ok(y)) => json!({
            "ierrors": wrapped(x.ierrors, y.ierrors),
            "oerrors": wrapped(x.oerrors, y.oerrors),
            "collisions": wrapped(x.collisions, y.collisions),
            "iqdrops": wrapped(x.iqdrops, y.iqdrops),
            "opackets": wrapped(x.opackets, y.opackets),
            "ipackets": wrapped(x.ipackets, y.ipackets),
        }),
        _ => Value::Null,
    };
    json!({
        "procs": procs,
        "iface": ifc,
        "daemon_cpu_s": match (&a.cpu_s, &b.cpu_s) { (Ok(x), Ok(y)) => Some(round2(y - x)), _ => None },
        "dummynet_at_end": b.dn.as_ref().ok(),
        "errors": errors,
    })
}

struct Running {
    id: u64,
    snap: Snap,
    connects: Vec<Option<f64>>,
    next_connect: Instant,
}

struct Worker {
    log: Option<Log>,
    me: Sender<Job>,
    iface: Option<String>,
    ep: Option<Running>,
    dl: Option<Running>,
    last_wifi: Option<(Instant, Value)>,
    wifi_busy: Arc<AtomicBool>,
    last_ifc: Option<net::CountersExt>,
    no_wifi_reported: bool,
}

impl Worker {
    fn new(log: Log, me: Sender<Job>) -> Worker {
        Worker {
            log: Some(log),
            me,
            iface: None,
            ep: None,
            dl: None,
            last_wifi: None,
            wifi_busy: Arc::new(AtomicBool::new(false)),
            last_ifc: None,
            no_wifi_reported: false,
        }
    }

    /// A log that cannot be written is reported once and given up: it is a side channel and must
    /// not take the shaper down with it.
    fn write(&mut self, v: Value) {
        let Some(log) = self.log.as_mut() else { return };
        if let Err(e) = log.write(&v) {
            eprintln!(
                "pacerilld: observation log {}: {e}; observation stopped",
                log.path
            );
            self.log = None;
        }
    }

    fn run(&mut self, rx: mpsc::Receiver<Job>) {
        let mut next_sample = Instant::now() + SAMPLE_EVERY;
        let mut next_wifi = Instant::now();
        let mut next_scan = Instant::now() + SCAN_FIRST;
        loop {
            let now = Instant::now();
            let busy = self.ep.is_some() || self.dl.is_some();
            let due = [&self.ep, &self.dl]
                .into_iter()
                .flatten()
                .map(|r| r.next_connect)
                .min()
                .unwrap_or(next_sample);
            match rx.recv_timeout(due.saturating_duration_since(now)) {
                Ok(Job::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(job) => self.job(job),
                Err(RecvTimeoutError::Timeout) => {
                    if busy {
                        // One connect serves an upload and a download running at the same time.
                        let ms = probes::connect_ms(CONNECT_TARGET, CONNECT_TIMEOUT);
                        for r in [&mut self.ep, &mut self.dl].into_iter().flatten() {
                            r.connects.push(ms);
                            r.next_connect = Instant::now() + CONNECT_EVERY;
                        }
                    } else {
                        self.sample();
                        next_sample = Instant::now() + SAMPLE_EVERY;
                    }
                }
            }
            if Instant::now() >= next_wifi && self.iface.is_some() {
                self.read_wifi();
                next_wifi = Instant::now() + WIFI_EVERY;
            }
            if Instant::now() >= next_scan
                && self.iface.is_some()
                && self.ep.is_none()
                && self.dl.is_none()
            {
                self.start_scan();
                next_scan = Instant::now() + SCAN_EVERY;
            }
        }
    }

    fn job(&mut self, job: Job) {
        match job {
            Job::Stop => unreachable!("handled by the receive loop"),
            Job::Record(v) => self.write(v),
            Job::Network(v) => {
                self.iface = v["iface"].as_str().map(str::to_string);
                self.last_ifc = None;
                self.last_wifi = None;
                self.write(json!({"type": "network", "wall": crate::wall_now(), "info": v}));
            }
            Job::Wifi(v) => self.write(v),
            Job::EpisodeStart(id) => self.ep = self.begin(id),
            Job::DownloadStart(id) => self.dl = self.begin(id),
            Job::EpisodeEnd(id, rec) => {
                let run = self.ep.take();
                self.end(run, id, rec, "top_download");
            }
            Job::DownloadEnd(id, rec) => {
                let run = self.dl.take();
                self.end(run, id, rec, "top_upload");
            }
        }
    }

    fn begin(&mut self, id: u64) -> Option<Running> {
        let Some(iface) = self.iface.clone() else {
            eprintln!("pacerilld: episode {id} before any network was reported");
            return None;
        };
        self.read_wifi_if_old();
        Some(Running {
            id,
            snap: snap(&iface),
            connects: Vec::new(),
            next_connect: Instant::now() + CONNECT_EVERY,
        })
    }

    /// `other_apps`: the list of programs for the direction the record is not about, left out.
    fn end(&mut self, run: Option<Running>, id: u64, mut rec: Value, other_apps: &str) {
        let (Some(run), Some(iface)) = (run, self.iface.clone()) else {
            eprintln!("pacerilld: episode {id} ended without a start");
            return;
        };
        assert_eq!(run.id, id, "episode ids out of order");
        let end = snap(&iface);
        let connects: Vec<f64> = run.connects.iter().flatten().copied().collect();
        let o = rec.as_object_mut().unwrap();
        let mut counters = diff(&run.snap, &end);
        if let Some(p) = counters["procs"].as_object_mut() {
            p.remove(other_apps);
        }
        o.insert("counters".into(), counters);
        o.insert(
            "connect_ms".into(),
            json!({
                "target": "1.1.1.1:443",
                "attempts": run.connects.len(),
                "failed": run.connects.len() - connects.len(),
                "ms": qs(&connects),
            }),
        );
        o.insert("power".into(), self.power());
        o.insert("load_avg_1m".into(), json!(probes::load_avg().ok()));
        o.insert(
            "wifi_age_s".into(),
            json!(self.last_wifi.as_ref().map(|(t, _)| t.elapsed().as_secs())),
        );
        self.read_wifi_if_old();
        self.write(rec);
    }

    fn power(&self) -> Value {
        probes::power().unwrap_or_else(|e| json!({"error": e.to_string()}))
    }

    /// Slow-moving state while nothing uploads: power, load, link errors, idle connect time, and
    /// which of the machine's other interfaces are up (AWDL competes with Wi-Fi for the radio).
    fn sample(&mut self) {
        let Some(iface) = self.iface.clone() else {
            return;
        };
        let ifc = net::counters_ext(&iface);
        let d = match (&self.last_ifc, &ifc) {
            (Some(a), Ok(b)) => Some(json!({
                "ierrors": wrapped(a.ierrors, b.ierrors),
                "oerrors": wrapped(a.oerrors, b.oerrors),
                "collisions": wrapped(a.collisions, b.collisions),
                "iqdrops": wrapped(a.iqdrops, b.iqdrops),
            })),
            _ => None,
        };
        let ifc_err = ifc.as_ref().err().map(|e| e.to_string());
        self.last_ifc = ifc.ok();
        let running = |n: &str| net::iface_running(n).map_err(|e| e.to_string());
        let rec = json!({
            "type": "sample",
            "wall": crate::wall_now(),
            "power": self.power(),
            "load_avg_1m": probes::load_avg().ok(),
            "awdl0_running": running("awdl0").ok().flatten(),
            "llw0_running": running("llw0").ok().flatten(),
            "iface_errors_since_last": d,
            "iface_error": ifc_err,
            "connect_ms": probes::connect_ms(CONNECT_TARGET, CONNECT_TIMEOUT),
            "daemon_cpu_s": probes::own_cpu_s().ok(),
        });
        self.write(rec);
    }

    fn read_wifi_if_old(&mut self) {
        if self
            .last_wifi
            .as_ref()
            .is_none_or(|(t, _)| t.elapsed() >= WIFI_MIN_AGE)
        {
            self.read_wifi();
        }
    }

    /// The connection's radio state from CoreWLAN: instant and harmless to the link.
    fn read_wifi(&mut self) {
        match probes::wifi_live() {
            Some(mut w) => {
                let o = w.as_object_mut().unwrap();
                o.insert("type".into(), "wifi".into());
                o.insert("wall".into(), round2(crate::wall_now()).into());
                self.last_wifi = Some((Instant::now(), w.clone()));
                self.write(w);
            }
            None if !self.no_wifi_reported => {
                self.no_wifi_reported = true;
                self.write(json!({"type": "wifi", "wall": round2(crate::wall_now()), "source": "corewlan", "interface": false}));
            }
            None => {}
        }
    }

    /// The neighbouring networks and the MCS, from a scan that takes ~9 s and disturbs the link, so
    /// it runs on its own thread and its span is marked (SCANS).
    fn start_scan(&self) {
        if self.wifi_busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let (me, busy) = (self.me.clone(), self.wifi_busy.clone());
        thread::spawn(move || {
            let t0 = crate::wall_now();
            scan_begin();
            let r = probes::wifi_scan();
            scan_end();
            let mut rec = match r {
                Ok(Some(w)) => w,
                Ok(None) => json!({"connected": false}),
                Err(e) => json!({"error": e.to_string()}),
            };
            let o = rec.as_object_mut().unwrap();
            o.insert("type".into(), "wifi".into());
            o.insert("source".into(), "system_profiler".into());
            o.insert("wall".into(), round2(crate::wall_now()).into());
            o.insert("scan_start".into(), round2(t0).into());
            busy.store(false, Ordering::Release);
            // The receiver is gone when the daemon is stopping.
            let _ = me.send(Job::Wifi(rec));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tick(wall: f64, tx: f64, rtt: f64) -> Tick {
        Tick {
            wall,
            mode: "auto",
            shaping: true,
            signal: true,
            src: "hop",
            hop_why: None,
            cap_mbps: 100.0,
            tx_mbps: tx,
            rx_mbps: 1.0,
            rtt_ms: Some(rtt),
            base_ms: Some(5.0),
            q_ms: Some(rtt - 5.0),
            margin_ms: Some(3.0),
            action: Some(Action::Hold),
            cut_feedback: None,
            trial: false,
            trial_end: None,
            base_src: Some(BaseSrc::Idle),
            paused: false,
            probe_rtt_ms: None,
            probe_drained: None,
            late_ms: 0.1,
            target_ms: 3.0,
            gw_pings: vec![(wall, Some(rtt))],
            hop_pings: vec![],
            hop4_pings: Vec::new(),
            rtt_complete: true,
            rtt_lost: false,
            down_busy: false,
            down_shaping: false,
            down_cap_mbps: None,
            down_base_ms: None,
            down_margin_ms: None,
            down_action: None,
            down_cut_feedback: None,
            down_trial: false,
            down_trial_end: None,
            down_target_ms: 7.0,
            holdout_up: false,
            holdout_down: false,
        }
    }

    fn run(a: &mut Aggregator, from: f64, to: f64, tx: f64, rtt: f64) -> Vec<Emit> {
        let mut out = Vec::new();
        let mut w = from;
        while w < to {
            a.feed(&tick(w, tx, rtt), &mut out);
            w += 0.2;
        }
        out
    }

    fn kinds(out: &[Emit]) -> Vec<String> {
        out.iter()
            .map(|e| match e {
                Emit::Record(v) => v["type"].as_str().unwrap().to_string(),
                Emit::EpisodeStart(_) => "start".into(),
                Emit::EpisodeEnd(..) => "end".into(),
                Emit::DownloadStart(_) => "dl_start".into(),
                Emit::DownloadEnd(..) => "dl_end".into(),
            })
            .collect()
    }

    #[test]
    fn upload_episode_reports_delay_rise_over_idle() {
        let mut a = Aggregator::new();
        let mut out = run(&mut a, 0.0, 60.0, 0.0, 5.0);
        out.extend(run(&mut a, 60.0, 80.0, 90.0, 9.0));
        out.extend(run(&mut a, 80.0, 90.0, 0.0, 5.0));
        assert_eq!(kinds(&out), ["idle", "start", "end"]);
        let Emit::EpisodeEnd(_, r) = out.last().unwrap() else {
            panic!()
        };
        assert_eq!(r["type"], "upload");
        assert_eq!(r["mode_ticks"]["auto"], r["ticks"]);
        assert_eq!(r["idle_ref_ms"], 5.0);
        assert_eq!(r["rise_ms"]["p50"], 4.0);
        assert_eq!(r["rise_over_3ms_frac"], 1.0);
        assert_eq!(r["rise_over_10ms_frac"], 0.0);
        assert!((r["dur_s"].as_f64().unwrap() - 20.0).abs() < 0.5);
    }

    #[test]
    fn a_lost_signal_does_not_become_the_idle_delay() {
        let mut a = Aggregator::new();
        let mut out = run(&mut a, 0.0, 30.0, 0.0, 5.0);
        // The gateway stops answering: the window's delay reads 1000 ms for longer than the
        // stretch that answered.
        let mut w = 30.0;
        while w < 90.0 {
            let mut t = tick(w, 0.0, 1000.0);
            t.signal = w > 60.0;
            t.rtt_complete = false;
            a.feed(&t, &mut out);
            w += 0.2;
        }
        out.extend(run(&mut a, 90.0, 110.0, 90.0, 9.0));
        out.extend(run(&mut a, 110.0, 120.0, 0.0, 5.0));
        let Emit::EpisodeEnd(_, r) = out.last().unwrap() else {
            panic!("{:?}", kinds(&out))
        };
        assert_eq!(r["idle_ref_ms"], 5.0);
        let Some(Emit::Record(idle)) = out.iter().find(|e| matches!(e, Emit::Record(v) if v["type"] == "idle")) else {
            panic!()
        };
        assert_eq!(idle["rtt_ms"]["max"], 5.0);
        assert!(idle["signal_lost_ticks"].as_u64().unwrap() > 100);
    }

    #[test]
    fn idle_records_say_why_the_signal_is_not_the_hop() {
        let mut a = Aggregator::new();
        let mut out = Vec::new();
        let mut w = 0.0;
        while w < 90.0 {
            let mut t = tick(w, 0.0, 5.0);
            t.src = "gateway";
            t.hop_why = Some("no_ipv6_route");
            a.feed(&t, &mut out);
            w += 0.2;
        }
        out.extend(run(&mut a, 90.0, 110.0, 90.0, 9.0));
        out.extend(run(&mut a, 110.0, 120.0, 0.0, 5.0));
        let Some(Emit::Record(idle)) = out.iter().find(|e| matches!(e, Emit::Record(v) if v["type"] == "idle")) else {
            panic!("{:?}", kinds(&out))
        };
        assert_eq!(idle["hop_why"], "no_ipv6_route");
    }

    #[test]
    fn a_download_is_recorded_with_its_cap_and_comparison_mark() {
        let mut a = Aggregator::new();
        let mut out = run(&mut a, 0.0, 60.0, 0.0, 5.0);
        let mut w = 60.0;
        while w < 80.0 {
            let mut t = tick(w, 20.0, 12.0);
            t.rx_mbps = 600.0;
            t.down_busy = true;
            t.down_shaping = w >= 61.0;
            t.down_cap_mbps = Some(640.0);
            t.down_action = Some(Action::Dec);
            t.holdout_down = false;
            a.feed(&t, &mut out);
            w += 0.2;
        }
        out.extend(run(&mut a, 80.0, 90.0, 0.0, 5.0));
        let dl = out
            .iter()
            .find_map(|e| match e {
                Emit::DownloadEnd(_, v) => Some(v),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{:?}", kinds(&out)));
        assert!(kinds(&out).contains(&"dl_start".to_string()));
        assert_eq!(dl["type"], "download");
        assert_eq!(dl["idle_ref_ms"], 5.0);
        assert_eq!(dl["rise_ms"]["p50"], 7.0);
        assert_eq!(dl["rx_mbps"]["p50"], 600.0);
        assert_eq!(dl["cap_mbps"]["p50"], 640.0);
        assert_eq!(dl["binding_frac"], 1.0);
        assert_eq!(dl["holdout_ticks"], 0);
        assert_eq!(dl["target_ms"], 7.0);
        assert!(dl["actions"]["dec"].as_u64().unwrap() > 90);
    }

    #[test]
    fn comparison_ticks_are_counted_in_upload_and_download_records() {
        let mut a = Aggregator::new();
        let mut out = run(&mut a, 0.0, 30.0, 0.0, 5.0);
        let mut w = 30.0;
        while w < 45.0 {
            let mut t = tick(w, 90.0, 9.0);
            t.shaping = false;
            t.holdout_up = true;
            a.feed(&t, &mut out);
            w += 0.2;
        }
        while w < 60.0 {
            let mut t = tick(w, 0.5, 9.0);
            t.rx_mbps = 300.0;
            t.down_busy = true;
            t.holdout_down = true;
            a.feed(&t, &mut out);
            w += 0.2;
        }
        out.extend(run(&mut a, 60.0, 70.0, 0.0, 5.0));
        let up = out.iter().find_map(|e| match e {
            Emit::EpisodeEnd(_, v) => Some(v),
            _ => None,
        });
        let dl = out.iter().find_map(|e| match e {
            Emit::DownloadEnd(_, v) => Some(v),
            _ => None,
        });
        let (up, dl) = (up.unwrap(), dl.unwrap());
        assert_eq!(up["holdout_ticks"], up["ticks"]);
        assert_eq!(up["shaping_ticks"], 0);
        assert_eq!(dl["holdout_ticks"], dl["ticks"]);
    }

    #[test]
    fn pings_sent_during_and_just_after_a_scan_are_excluded() {
        let t0 = crate::wall_now();
        scan_begin();
        assert!(
            in_scan(t0 + 3.0),
            "a running scan covers everything after its start"
        );
        scan_end();
        let end = crate::wall_now();
        assert!(in_scan(end + 1.0), "the settling margin after the end");
        assert!(!in_scan(end + SCAN_MARGIN_S + 1.0));
        assert!(!in_scan(t0 - 5.0));
    }

    #[test]
    fn short_burst_is_not_an_episode() {
        let mut a = Aggregator::new();
        let mut out = run(&mut a, 0.0, 20.0, 0.0, 5.0);
        out.extend(run(&mut a, 20.0, 21.0, 90.0, 9.0));
        out.extend(run(&mut a, 21.0, 40.0, 0.0, 5.0));
        assert!(!kinds(&out).iter().any(|k| k == "start" || k == "end"));
    }

    #[test]
    fn sleep_gap_closes_the_episode_and_is_reported() {
        let mut a = Aggregator::new();
        let mut out = run(&mut a, 0.0, 10.0, 90.0, 9.0);
        out.extend(run(&mut a, 100.0, 101.0, 0.0, 5.0));
        let k = kinds(&out);
        assert_eq!(k, ["start", "event", "end"]);
        let Emit::EpisodeEnd(_, r) = &out[2] else {
            panic!()
        };
        assert_eq!(r["end_reason"], "gap");
    }

    #[test]
    fn mode_change_is_an_event() {
        let mut a = Aggregator::new();
        let mut out = run(&mut a, 0.0, 1.0, 0.0, 5.0);
        let mut t = tick(1.0, 0.0, 5.0);
        t.mode = "off";
        a.feed(&t, &mut out);
        let Some(Emit::Record(v)) = out.last() else {
            panic!()
        };
        assert_eq!(
            (v["event"].as_str(), v["to"].as_str()),
            (Some("mode"), Some("off"))
        );
    }

    /// Runs the whole pipeline (worker, real readings, file) on a synthetic 12 s upload:
    /// `cargo test live_log -- --ignored --nocapture`. dummynet needs root, so its reading is
    /// expected to be reported as an error here.
    #[test]
    #[ignore]
    fn live_log() {
        let path = std::env::var("OBS_LOG").unwrap();
        let _ = std::fs::remove_file(&path);
        let mut o = Observer::start(&path, false).unwrap();
        o.network(&crate::net::default_route().unwrap());
        let t0 = crate::wall_now();
        let mut w = t0;
        while w < t0 + 12.0 + 8.0 {
            let busy = w < t0 + 12.0;
            o.feed(&tick(
                w,
                if busy { 90.0 } else { 0.0 },
                if busy { 9.0 } else { 5.0 },
            ));
            std::thread::sleep(Duration::from_millis(20));
            w += 0.2;
        }
        std::thread::sleep(Duration::from_secs(6));
        drop(o);
        println!("{}", std::fs::read_to_string(&path).unwrap());
    }

    #[test]
    fn trials_cut_effects_and_missing_answers_are_counted_per_transfer() {
        let mut a = Aggregator::new();
        let mut out = Vec::new();
        for k in 0..60 {
            let mut t = tick(k as f64 * 0.2, 0.1, 20.0);
            t.down_busy = true;
            t.rx_mbps = 50.0;
            t.down_base_ms = Some(5.0);
            t.down_cut_feedback = match k {
                10..20 => Some(CutFeedback::Waiting),
                20..30 => Some(CutFeedback::DelayPersisted),
                _ => None,
            };
            t.down_trial = (30..45).contains(&k) || (50..55).contains(&k);
            t.down_trial_end = match k {
                45 => Some(TrialEnd::Undone),
                55 => Some(TrialEnd::Kept),
                _ => None,
            };
            t.rtt_complete = k % 10 != 0;
            t.rtt_lost = k == 0;
            t.hop4_pings = vec![(t.wall, Some(9.0))];
            a.feed(&t, &mut out);
        }
        a.close_download("quiet", &mut out);
        let Some(Emit::DownloadEnd(_, v)) = out.pop() else {
            panic!("no download record")
        };
        assert_eq!(v["cuts"], json!({"observed": 1, "delay_persisted": 1}));
        assert_eq!(v["trials"], json!({"started": 2, "kept": 1, "undone": 1}));
        assert_eq!(v["unanswered_ticks"], json!({"some": 6, "most": 1}));
        assert_eq!(v["q_ms"]["p50"], 15.0);
        assert_eq!(v["hop4_ping"]["total"], 60);
    }
}
