use serde::Serialize;
use std::collections::VecDeque;

// The RTT and rate windows still include pre-cut traffic for at least a second.
const CUT_OBSERVATION_S: f64 = 2.4;
const CUT_BACKOFF_S: f64 = 4.0;
const CUT_RATE_RATIO: f64 = 0.90;
const CUT_RTT_IMPROVEMENT_MS: f64 = 2.0;
// A trial's first second still reads the old rate and the old 1 s median.
const TRIAL_S: f64 = 3.0;
const TRIAL_READ_S: f64 = 2.0;
const TRIAL_BEFORE_S: f64 = 6.0;
const TRIAL_RATE_GAIN: f64 = 1.25;
// The RTT window still holds a failed trial's queue; cutting on it would punish the old cap.
const TRIAL_SETTLE_S: f64 = 1.2;

/// Constants follow bench/run.py `adaptgw3`, which converged to the hand-tuned cap at home
/// (target 3 ms, ×0.85 at most once per second, ×1.04 per 0.2 s tick).
#[derive(Clone, Debug, Serialize)]
pub struct Params {
    pub target_ms: f64,
    pub dec: f64,
    pub inc: f64,
    pub dec_interval: f64,
    pub cap_min_bps: f64,
    pub cap_max_bps: f64,
    /// Below this upload rate a delay rise is not ours to fix (Wi-Fi noise, other devices).
    pub active_min_bps: f64,
    /// A download's ACK stream is ~2% of its rate. Requiring upload > this share of download keeps
    /// the controller from blaming (and throttling) ACKs when the delay comes from a big download.
    pub ack_ratio: f64,
    /// Only probe upward when the shaper is the bottleneck; otherwise the cap would drift to the
    /// maximum while idle and the next upload would start unshaped. Below 0.9 because a single TCP
    /// flow through the dummynet pipe settles at ~0.85–0.9 of the cap (cap 60 Mbps → 53.4).
    pub saturated: f64,
    pub base_window: f64,
    /// Idle 1 s medians kept for the baseline (~5 min of idle ticks; kept through long uploads).
    pub idle_keep: usize,
    /// A download raises the gateway RTT by itself, and its ACKs alone stay under
    /// `active_min_bps` (~2.5% of 300 Mbps), so idle samples also require download below this.
    /// Without it a few minutes of download made the baseline ~18 ms and left the next upload
    /// effectively unshaped (pacerilld/src/sim.rs, scenario E).
    pub idle_rx_max_bps: f64,
    /// Idle samples older than this relative to the newest one are dropped, so a stale period
    /// (e.g. a busy Wi-Fi earlier) stops counting once newer idle samples exist. Age is measured
    /// from the newest sample, not from now, so a long upload keeps the last known baseline.
    pub idle_age: f64,
    /// Fewer idle samples than this (e.g. started during an upload): fall back to the recent minimum.
    pub idle_min: usize,
    /// Consecutive ticks above the margin before cutting, so a single Wi-Fi spike does not.
    pub over_ticks: u32,
    /// While uploading, idle samples stop and a baseline learned before can go stale: a lasting
    /// rise ratchets the cap to the floor, a stale high one leaves the upload unshaped
    /// (sim.rs B–E). Uploading at any rate keeps the gateway RTT ~2–3 ms above idle at home, so
    /// the true baseline is only seen while the upload is paused for a moment. The daemon pauses
    /// when `Decision::probe` is set and reports the RTT with `add_probe`. Each pause cost about
    /// 0.2 s of upload at home (bench/probetest.py).
    ///
    /// The pause keeps 30 Mbps (main.rs PROBE_BPS): TCP hands dummynet TSO segments of up to
    /// 64 KB, and at 2 Mbps one of them held the pipe for ~260 ms, stalling game-like UDP for up
    /// to ~0.3 s after 7 of 31 pauses. At 30 Mbps, 11 pauses in 3 min left it below 40 ms
    /// (bench/data/pr_probe30_long3.json).
    pub probe_enabled: bool,
    pub probe_first: f64,
    pub probe_interval: f64,
    pub probe_min_gap: f64,
    /// Ticks above the margin (despite the cuts) that suggest the delay is not ours: probe early.
    /// The normal sawtooth stays above the margin for up to 3–4 s (2–4 cuts) because the RTT is a
    /// 1 s median that lags the cuts: at 10 ticks most early pauses read the unchanged baseline
    /// (bench/data/pr_probe30_long3.json, pr_probe_long5.json), and without pauses a 15 min upload
    /// had 36 such runs but none of 20 ticks (pr_long15.json). Counted afresh after each pause, so
    /// a lasting rise is re-checked every 5 s rather than every `probe_min_gap`.
    pub probe_stuck_ticks: u32,
    /// Ticks this far below the baseline while uploading: the baseline is too high, probe early.
    pub probe_low_ms: f64,
    pub probe_low_ticks: u32,
    /// The router answered only 1–2 pings per 50 ms pause, so a few pauses are pooled.
    pub probe_keep: usize,
    /// Idle samples start only this long after the last active tick: a 1 s rate average that
    /// dips (a pause, a TCP stall) under a capped upload would otherwise pass for idle.
    pub idle_after_active: f64,
    /// For this long after an upload starts the 1 s rate average still includes the slow-start
    /// ramp, so cuts are taken from the cap instead. Cutting from that average once took a
    /// 900 Mbps-capable upload from a 167 Mbps cap to 20 Mbps, and ×1.04 per tick needed ~15 s to
    /// win it back (bench/data/lw_auto.json).
    pub ramp_s: f64,
    /// Delay that is not ours can hold the cap far below what the link carries: every spike cuts
    /// it and each cut freezes increases for `CUT_OBSERVATION_S`, so ×1.04 per tick rarely runs
    /// (19–27 Mbps for a minute on a link doing ~180, bench/data/away/away1/compare1). A trial
    /// raises the cap for `TRIAL_S` and keeps it only if the rate rose and the delay did not.
    pub trial_enabled: bool,
    pub trial_gain: f64,
    /// Seconds of upload before the first trial and between trials; doubled after each failure.
    pub trial_interval: f64,
    pub trial_interval_max: f64,
    /// Only a cap below this share of the highest rate seen counts as stuck. Near the link's rate
    /// a trial would just build a queue.
    pub trial_below_peak: f64,
}

impl Params {
    /// The same controller run on the download: fed the received rate as `tx_bps` and the sent
    /// rate as `rx_bps`, so `ack_ratio` now keeps an upload's ACKs from being blamed. No pauses:
    /// holding a 1 Gbps download at 30 Mbps for 50 ms queues ~6 MB in dummynet, beyond one flow's
    /// 1 MB queue, and the drops would cost more than the baseline is worth. Without pauses, trials
    /// are the only way out of a cap cut by a delay that is not ours: a user's download sat at the
    /// 10 Mbps floor for 7 min on a link that does 300, with the delay the same at any cap.
    /// Only a cap that low is tried: on a 2.4 GHz Wi-Fi doing 50–70 Mbps, trials from 28–49% of the
    /// peak mostly failed, and doubled the delay of game-like UDP while they ran.
    pub fn download() -> Params {
        Params {
            probe_enabled: false,
            trial_below_peak: 0.2,
            ..Params::default()
        }
    }
}

impl Default for Params {
    fn default() -> Self {
        Params {
            target_ms: 3.0,
            dec: 0.85,
            inc: 1.04,
            dec_interval: 1.0,
            cap_min_bps: 10e6,
            cap_max_bps: 2e9,
            active_min_bps: 10e6,
            ack_ratio: 0.08,
            saturated: 0.75,
            base_window: 60.0,
            idle_keep: 1500,
            idle_rx_max_bps: 20e6,
            idle_age: 300.0,
            idle_min: 25,
            over_ticks: 2,
            probe_enabled: true,
            probe_first: 5.0,
            probe_interval: 30.0,
            probe_min_gap: 5.0,
            probe_stuck_ticks: 25,
            probe_low_ms: 1.0,
            probe_low_ticks: 10,
            probe_keep: 5,
            idle_after_active: 2.0,
            ramp_s: 2.0,
            trial_enabled: true,
            trial_gain: 2.0,
            trial_interval: 10.0,
            trial_interval_max: 60.0,
            trial_below_peak: 0.5,
        }
    }
}

pub struct Input {
    pub t: f64,
    /// Signal RTT of pings sent 0.2–1.2 s ago: the lower quartile for the first ISP hop and for
    /// the gateway when it is the signal, the median when it only reports (lost pings counted as
    /// very slow).
    pub rtt_ms: f64,
    /// `rtt_ms` is the stand-in for unanswered pings, not a measured delay. Under load it reads as
    /// the deep queue it usually is, but it is no idle delay: a tenth of such samples put the idle
    /// p90 at 1000 ms, and the margin of ~970 ms then kept every cut off for up to `idle_age`.
    pub rtt_lost: bool,
    pub tx_bps: f64,
    pub rx_bps: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Hold,
    Dec,
    Inc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CutFeedback {
    Waiting,
    DelayPersisted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrialEnd {
    /// The raised cap stays.
    Kept,
    /// The cap from before the trial is back.
    Undone,
}

struct CutObservation {
    until: f64,
    tx_bps: f64,
    rtt_ms: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseSrc {
    Idle,
    Probe,
    /// Not enough idle samples yet: the recent minimum.
    Min,
}

struct Trial {
    started: f64,
    cap_before: f64,
    tx_before: f64,
    rtt_before: f64,
    rtts: Vec<f64>,
}

pub struct Controller {
    p: Params,
    cap: f64,
    last_dec: f64,
    cut_observation: Option<CutObservation>,
    cut_backoff_until: f64,
    hist: VecDeque<(f64, f64)>,
    idle: VecDeque<(f64, f64)>,
    over: u32,
    stuck: u32,
    low: u32,
    active_since: Option<f64>,
    last_active: f64,
    last_probe: f64,
    probes: VecDeque<(f64, f64)>,
    /// The last pause disagreed with the pooled ones: pause again soon to confirm.
    confirm: bool,
    /// A pause well above the pool, waiting for the next one to agree.
    candidate: Option<(f64, f64)>,
    last_base: Option<f64>,
    peak_tx: f64,
    trial: Option<Trial>,
    trial_wait: f64,
    /// Start of the upload as trials count it. Unlike `active_since` it survives the dips of a
    /// pause or a TCP stall, which at a low cap read as inactive every few seconds.
    uploading_since: Option<f64>,
    trial_ended: f64,
    settle_until: f64,
}

pub struct Decision {
    pub cap_bps: f64,
    pub base_ms: f64,
    pub q_ms: f64,
    /// q above this counts as our queue: the target, or the link's own idle jitter if larger.
    pub margin_ms: f64,
    pub action: Action,
    pub cut_feedback: Option<CutFeedback>,
    pub base_src: BaseSrc,
    /// Pause the upload now and report the signal RTT with `add_probe`.
    pub probe: bool,
    /// The cap is raised for a trial.
    pub trial: bool,
    /// A trial ended on this step.
    pub trial_end: Option<TrialEnd>,
}

impl Controller {
    pub fn new(p: Params) -> Controller {
        Controller {
            cap: p.cap_max_bps,
            peak_tx: 0.0,
            trial: None,
            trial_wait: p.trial_interval,
            uploading_since: None,
            trial_ended: f64::NEG_INFINITY,
            settle_until: f64::NEG_INFINITY,
            p,
            last_dec: f64::NEG_INFINITY,
            cut_observation: None,
            cut_backoff_until: f64::NEG_INFINITY,
            hist: VecDeque::new(),
            idle: VecDeque::new(),
            over: 0,
            stuck: 0,
            low: 0,
            active_since: None,
            last_active: f64::NEG_INFINITY,
            last_probe: f64::NEG_INFINITY,
            probes: VecDeque::new(),
            confirm: false,
            candidate: None,
            last_base: None,
        }
    }

    /// Signal RTT measured while the upload was paused at time `t` (the tick that asked for it).
    /// A pause that had not `drained` only bounds the baseline from above: it may lower it, never
    /// raise it (a higher reading is ignored).
    pub fn add_probe(&mut self, t: f64, rtt_ms: f64, drained: bool) {
        if !drained && self.last_base.is_some_and(|b| rtt_ms > b) {
            return;
        }
        // Pooling keeps one noisy pause from moving the baseline, but it also made a real change
        // wait for three pauses (~90 s of a loose cap, sim.rs C). A pause further than the target
        // below the pool starts a new pool at once. One further above only counts once the next
        // pause agrees with it: a single high pause judged drained (12.4 ms against 6.4) loosened
        // the cap for 30 s while the queue at the line built up (bench/data/cf_auto_hop3_long5.json).
        let reference = if self.probes.is_empty() {
            self.last_base
        } else {
            let mut v: Vec<f64> = self.probes.iter().map(|&(_, r)| r).collect();
            v.sort_by(|a, b| a.total_cmp(b));
            Some(v[v.len() / 2])
        };
        let target = self.p.target_ms;
        match reference {
            Some(r) if rtt_ms > r + target => match self.candidate.take() {
                Some((ct, c)) if (rtt_ms - c).abs() <= target => {
                    self.probes.clear();
                    self.probes.push_back((ct, c));
                }
                _ => {
                    self.candidate = Some((t, rtt_ms));
                    self.confirm = true;
                    return;
                }
            },
            Some(r) if rtt_ms < r - target => {
                self.probes.clear();
                self.candidate = None;
                self.confirm = true;
            }
            _ => self.candidate = None,
        }
        self.probes.push_back((t, rtt_ms));
        while self.probes.len() > self.p.probe_keep {
            self.probes.pop_front();
        }
    }

    /// Starts from a cap learned before (the same network earlier, or another signal on this one)
    /// instead of the maximum. From the maximum, the first seconds of an upload went unshaped:
    /// for 2 s cuts come from the cap (`ramp_s`), and on the away Wi-Fi the delay stayed within its
    /// wide margin until 6 s (bench/data/away/away1/compare1, block 0). The signal's baseline and
    /// margin are not carried: a different signal has a different RTT.
    pub fn with_cap(p: Params, cap_bps: f64) -> Controller {
        let mut c = Controller::new(p);
        c.cap = cap_bps.clamp(c.p.cap_min_bps, c.p.cap_max_bps);
        c
    }

    /// The cap the link was last held to; a trial's raised cap is not yet learned.
    pub fn cap(&self) -> f64 {
        self.trial.as_ref().map_or(self.cap, |t| t.cap_before)
    }

    pub fn peak_tx(&self) -> f64 {
        self.peak_tx
    }

    /// A restart on the same link keeps the highest rate seen: under a low carried cap it could
    /// not be observed again, and no trial would ever start.
    pub fn set_peak_tx(&mut self, bps: f64) {
        self.peak_tx = bps;
    }

    pub fn set_trial_enabled(&mut self, on: bool) {
        self.p.trial_enabled = on;
        if !on {
            self.abort_trial();
        }
    }

    fn abort_trial(&mut self) {
        if let Some(trial) = self.trial.take() {
            self.cap = trial.cap_before;
        }
    }

    pub fn set_target_ms(&mut self, ms: f64) {
        self.p.target_ms = ms;
    }

    pub fn set_probe_enabled(&mut self, on: bool) {
        self.p.probe_enabled = on;
    }

    pub fn reset_cut_feedback(&mut self) {
        self.abort_trial();
        self.cut_observation = None;
        self.cut_backoff_until = f64::NEG_INFINITY;
    }

    pub fn note_pause(&mut self, restored_at: f64) {
        if let Some(observation) = &mut self.cut_observation {
            observation.until = observation.until.max(restored_at + CUT_OBSERVATION_S);
        }
    }

    pub fn step(&mut self, i: &Input) -> Decision {
        let p = &self.p;
        if !i.rtt_lost {
            self.hist.push_back((i.t, i.rtt_ms));
        }
        while self
            .hist
            .front()
            .is_some_and(|&(t, _)| i.t - t > p.base_window)
        {
            self.hist.pop_front();
        }
        // A capped upload that is waiting is not idle: while the cap sat at the floor because of
        // someone else's delay, those samples widened the margin and left it loose afterwards
        // (sim.rs C).
        let binding = i.tx_bps >= p.saturated * self.cap;
        let ours = i.tx_bps > p.active_min_bps && i.tx_bps > p.ack_ratio * i.rx_bps;
        // At the floor a trial's first ticks still read under `active_min_bps` and under the raised
        // cap, though the upload goes on.
        let in_trial = self
            .trial
            .as_ref()
            .is_some_and(|t| i.tx_bps >= p.saturated * t.cap_before);
        let active = ours || binding || in_trial;
        if active {
            self.last_active = i.t;
        }
        if !i.rtt_lost
            && i.tx_bps < p.active_min_bps
            && i.rx_bps < p.idle_rx_max_bps
            && i.t - self.last_active > p.idle_after_active
        {
            self.idle.push_back((i.t, i.rtt_ms));
            while self.idle.len() > p.idle_keep
                || self
                    .idle
                    .front()
                    .is_some_and(|&(t, _)| i.t - t > p.idle_age)
            {
                self.idle.pop_front();
            }
        }
        // Baseline and margin come from RTTs measured while we were not uploading. The recent
        // minimum alone was too strict on a jittery Wi-Fi: away from home the idle 1 s medians
        // spread 3.0 / 5.5 / 8.1 ms (min / p50 / p90), so "min + 3 ms" was crossed without any
        // load and the cap was ratcheted down to ~30 of ~180 Mbps.
        let (idle_base, margin) = if self.idle.len() >= p.idle_min {
            let mut v: Vec<f64> = self.idle.iter().map(|&(_, r)| r).collect();
            v.sort_by(|a, b| a.total_cmp(b));
            let p50 = v[v.len() / 2];
            let p90 = v[v.len() * 9 / 10];
            (Some(p50), p.target_ms.max(p90 - p50))
        } else {
            (None, p.target_ms)
        };
        // Pauses newer than the last idle sample describe the link now; once the upload ends,
        // fresh idle samples take over again.
        let newest_idle = self.idle.back().map_or(f64::NEG_INFINITY, |&(t, _)| t);
        let mut fresh: Vec<f64> = self
            .probes
            .iter()
            .filter(|&&(t, _)| t > newest_idle)
            .map(|&(_, r)| r)
            .collect();
        let (base, base_src) = if !fresh.is_empty() {
            fresh.sort_by(|a, b| a.total_cmp(b));
            // A pause reads the baseline plus whatever had not drained yet, never much less: at
            // home most 50 ms pauses read 2.8–3.8 ms (idle 3.2) but some 5–6 ms, and the median
            // of the pool rose to 5.1 ms for 30 s (bench/data/pr_probe_long5.json). The lower
            // quartile (2nd lowest of 5) ignores those and one unusually low reading.
            (fresh[(fresh.len() - 1) / 4], BaseSrc::Probe)
        } else if let Some(b) = idle_base {
            (b, BaseSrc::Idle)
        } else {
            let min = self.hist.iter().map(|&(_, v)| v).fold(i.rtt_ms, f64::min);
            (min, BaseSrc::Min)
        };
        self.last_base = Some(base);
        let q = i.rtt_ms - base;
        if !active && i.t - self.last_active > p.idle_after_active {
            self.cut_observation = None;
            self.cut_backoff_until = f64::NEG_INFINITY;
        }
        if let Some(observation) = self.cut_observation.take_if(|cut| i.t >= cut.until)
            && q > margin
            && i.tx_bps <= CUT_RATE_RATIO * observation.tx_bps
            && i.rtt_ms > observation.rtt_ms - CUT_RTT_IMPROVEMENT_MS
        {
            self.cut_backoff_until = i.t + CUT_BACKOFF_S;
        }
        self.active_since = if active {
            Some(self.active_since.unwrap_or(i.t))
        } else {
            None
        };
        self.over = if q > margin && ours { self.over + 1 } else { 0 };
        self.stuck = if self.over > 0 { self.stuck + 1 } else { 0 };
        self.low = if active && q < -p.probe_low_ms {
            self.low + 1
        } else {
            0
        };
        if ours {
            self.peak_tx = self.peak_tx.max(i.tx_bps);
        }
        let mut trial_end = None;
        if !active {
            if let Some(trial) = self.trial.take() {
                self.cap = trial.cap_before;
                self.trial_ended = i.t;
                trial_end = Some(TrialEnd::Undone);
            }
            if i.t - self.last_active > p.idle_after_active {
                self.trial_wait = p.trial_interval;
                self.uploading_since = None;
            }
        } else if self.uploading_since.is_none() {
            self.uploading_since = Some(i.t);
        }
        if let Some(trial) = &mut self.trial {
            let elapsed = i.t - trial.started;
            if elapsed > TRIAL_S - TRIAL_READ_S {
                trial.rtts.push(i.rtt_ms);
            }
        }
        if let Some(mut trial) = self.trial.take_if(|trial| i.t - trial.started >= TRIAL_S) {
            let passed = i.tx_bps >= TRIAL_RATE_GAIN * trial.tx_before
                && median(&mut trial.rtts) <= trial.rtt_before + p.target_ms;
            trial_end = Some(if passed {
                TrialEnd::Kept
            } else {
                TrialEnd::Undone
            });
            if passed {
                self.trial_wait = p.trial_interval;
            } else {
                self.cap = trial.cap_before;
                self.trial_wait = (2.0 * self.trial_wait).min(p.trial_interval_max);
                self.settle_until = i.t + TRIAL_SETTLE_S;
            }
            self.trial_ended = i.t;
            self.over = 0;
            self.stuck = 0;
        }
        // Delay during a trial is what it measures, and just after a failed one it is left over.
        let holding = self.trial.is_some() || i.t < self.settle_until;
        let action = if holding {
            Action::Hold
        } else if q > margin && ours {
            if self.over >= p.over_ticks
                && i.t - self.last_dec >= p.dec_interval
                && self.cut_observation.is_none()
                && i.t >= self.cut_backoff_until
            {
                // Right after start the cap is far above what the link carries, and shrinking it
                // step by step would take many seconds, so cut from the measured rate. Once the
                // cap binds, TCP through dummynet only fills ~90% of it; cutting from that rate
                // would compound the two reductions (measured: ~76 instead of ~100 Mbps at home).
                let ramping = self.active_since.is_none_or(|s| i.t - s < p.ramp_s);
                let from = if !ramping && i.tx_bps < p.saturated * self.cap {
                    i.tx_bps
                } else {
                    self.cap
                };
                let cap = (from * p.dec).max(p.cap_min_bps);
                // A cut from a very high startup cap cannot change the observed upload yet.
                if cap < self.cap && cap * p.saturated <= i.tx_bps {
                    self.cut_observation = Some(CutObservation {
                        until: i.t + CUT_OBSERVATION_S,
                        tx_bps: i.tx_bps,
                        rtt_ms: i.rtt_ms,
                    });
                }
                self.cap = cap;
                self.last_dec = i.t;
                Action::Dec
            } else {
                Action::Hold
            }
        } else if q <= margin
            && i.tx_bps >= p.saturated * self.cap
            && self.cut_observation.is_none()
        {
            self.cap = (self.cap * p.inc).min(p.cap_max_bps);
            Action::Inc
        } else {
            Action::Hold
        };
        // Against a delay from before that was no measurement, any delay of the trial would pass.
        if p.trial_enabled
            && !i.rtt_lost
            && !holding
            && binding
            && i.tx_bps > p.ack_ratio * i.rx_bps
            && self.cap < p.trial_below_peak * self.peak_tx
            // At the floor the rate is below `active_min_bps`, where nothing cuts any more.
            && (i.t - self.last_dec < p.trial_interval
                || self.cap * p.saturated < p.active_min_bps)
            && self
                .uploading_since
                .is_some_and(|s| i.t - s.max(self.trial_ended) >= self.trial_wait)
        {
            let mut before: Vec<f64> = self
                .hist
                .iter()
                .filter(|&&(t, _)| i.t - t <= TRIAL_BEFORE_S)
                .map(|&(_, r)| r)
                .collect();
            self.trial = Some(Trial {
                started: i.t,
                cap_before: self.cap,
                tx_before: i.tx_bps,
                rtt_before: median(&mut before),
                rtts: Vec::new(),
            });
            // The raise would read as the cut having made things worse.
            self.cut_observation = None;
            self.cap = (self.cap * p.trial_gain).min(p.cap_max_bps);
        }
        let probe = match self.active_since {
            Some(since)
                if p.probe_enabled
                    && self.trial.is_none()
                    && i.t - self.last_probe >= p.probe_min_gap =>
            {
                let due = if self.last_probe < since {
                    i.t - since >= p.probe_first
                } else {
                    i.t - self.last_probe >= p.probe_interval
                };
                due || self.confirm
                    || self.stuck >= p.probe_stuck_ticks
                    || self.low >= p.probe_low_ticks
            }
            _ => false,
        };
        if probe {
            self.last_probe = i.t;
            self.stuck = 0;
            self.low = 0;
            self.confirm = false;
        }
        Decision {
            cap_bps: self.cap,
            base_ms: base,
            q_ms: q,
            margin_ms: margin,
            action,
            cut_feedback: if self.cut_observation.is_some() {
                Some(CutFeedback::Waiting)
            } else if i.t < self.cut_backoff_until {
                Some(CutFeedback::DelayPersisted)
            } else {
                None
            },
            base_src,
            probe,
            trial: self.trial.is_some(),
            trial_end,
        }
    }
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(t: f64, rtt_ms: f64, tx_mbps: f64, rx_mbps: f64) -> Input {
        Input {
            t,
            rtt_ms,
            rtt_lost: false,
            tx_bps: tx_mbps * 1e6,
            rx_bps: rx_mbps * 1e6,
        }
    }

    /// 10 s idle at a steady 3 ms, like the home Wi-Fi; returns the next t.
    fn quiet_idle(c: &mut Controller) -> f64 {
        for k in 0..50 {
            c.step(&input(k as f64 * 0.2, 3.0, 0.0, 0.0));
        }
        10.0
    }

    #[test]
    fn upload_with_queue_cuts_from_measured_rate() {
        let mut c = Controller::new(Params::default());
        let mut t = quiet_idle(&mut c);
        for _ in 0..12 {
            c.step(&input(t, 3.0, 160.0, 4.0));
            t += 0.2;
        }
        assert_eq!(c.step(&input(t, 30.0, 160.0, 4.0)).action, Action::Hold);
        let d = c.step(&input(t + 0.2, 30.0, 160.0, 4.0));
        assert_eq!(d.action, Action::Dec);
        assert!((d.cap_bps - 136e6).abs() < 1.0);
    }

    #[test]
    fn cut_while_ramping_up_is_taken_from_the_cap() {
        let mut c = Controller::new(Params::default());
        let t = quiet_idle(&mut c);
        c.step(&input(t, 30.0, 20.0, 1.0));
        let d = c.step(&input(t + 0.2, 30.0, 20.0, 1.0));
        assert_eq!(d.action, Action::Dec);
        assert!((d.cap_bps - 0.85 * 2e9).abs() < 1.0);
    }

    #[test]
    fn carried_cap_is_cut_from_at_once() {
        let mut c = Controller::with_cap(Params::default(), 160e6);
        let t = quiet_idle(&mut c);
        c.step(&input(t, 30.0, 150.0, 4.0));
        let d = c.step(&input(t + 0.2, 30.0, 150.0, 4.0));
        assert_eq!(d.action, Action::Dec);
        assert!((d.cap_bps - 136e6).abs() < 1.0);
        assert!((d.base_ms - 3.0).abs() < 1e-9);
    }

    /// The download controller is fed (received, sent) in place of (sent, received).
    #[test]
    fn download_controller_ignores_an_uploads_acks() {
        let mut c = Controller::new(Params::download());
        let t = quiet_idle(&mut c);
        for k in 0..10 {
            let d = c.step(&input(t + k as f64 * 0.2, 40.0, 3.5, 160.0));
            assert_eq!(d.action, Action::Hold);
        }
        c.step(&input(t + 2.0, 40.0, 900.0, 6.0));
        let d = c.step(&input(t + 2.2, 40.0, 900.0, 6.0));
        assert_eq!(d.action, Action::Dec);
        assert!(!d.probe);
    }

    #[test]
    fn single_spike_does_not_cut() {
        let mut c = Controller::new(Params::default());
        let t = quiet_idle(&mut c);
        c.step(&input(t, 30.0, 160.0, 4.0));
        let d = c.step(&input(t + 0.2, 3.5, 160.0, 4.0));
        assert_ne!(d.action, Action::Dec);
        assert_eq!(c.cap(), 2e9);
    }

    #[test]
    fn unanswered_idle_pings_do_not_switch_control_off() {
        let mut c = Controller::new(Params::default());
        let mut t = 0.0;
        for k in 0..100 {
            let lost = k % 8 == 0;
            c.step(&Input {
                rtt_lost: lost,
                ..input(t, if lost { 1000.0 } else { 4.0 }, 0.1, 0.1)
            });
            t += 0.2;
        }
        for _ in 0..50 {
            c.step(&input(t, 120.0, 80.0, 1.0));
            t += 0.2;
        }
        assert!(c.cap() < 80e6, "cap {}", c.cap());
    }

    #[test]
    fn a_trial_is_not_judged_against_unanswered_pings() {
        let mut c = Controller::with_cap(Params::default(), 20e6);
        c.set_peak_tx(180e6);
        let mut t = quiet_idle(&mut c);
        let mut tried = false;
        for k in 0..600 {
            // Until a trial starts most answers are missing; then the line has a real queue.
            let lost = !tried && k % 10 < 7;
            let d = c.step(&Input {
                rtt_lost: lost,
                ..input(
                    t,
                    if lost {
                        1000.0
                    } else if tried {
                        60.0
                    } else {
                        8.0
                    },
                    if tried { 36.0 } else { 18.0 },
                    1.0,
                )
            });
            if tried && d.trial_end.is_some() {
                assert_eq!(d.trial_end, Some(TrialEnd::Undone));
                return;
            }
            tried |= d.trial;
            t += 0.2;
        }
        panic!("no trial ran");
    }

    #[test]
    fn unanswered_pings_under_load_still_cut() {
        let mut c = Controller::new(Params::default());
        let t = quiet_idle(&mut c);
        for k in 0..20 {
            c.step(&Input {
                rtt_lost: true,
                ..input(t + k as f64 * 0.2, 1000.0, 80.0, 1.0)
            });
        }
        assert!(c.cap() < 80e6, "cap {}", c.cap());
    }

    #[test]
    fn download_held_down_by_a_delay_that_is_not_its_own_recovers() {
        let mut c = Controller::with_cap(
            Params {
                target_ms: 7.0,
                ..Params::download()
            },
            10e6,
        );
        c.set_peak_tx(300e6);
        let mut t = quiet_idle(&mut c);
        let mut cap = c.cap();
        for _ in 0..1500 {
            // 14 ms above idle whatever the cap.
            let mbps = (cap / 1e6 * 0.9).min(300.0);
            cap = c.step(&input(t, 17.0, mbps, 0.5)).cap_bps;
            t += 0.2;
        }
        assert!(c.cap() > 60e6, "cap {}", c.cap());
    }

    #[test]
    fn jittery_idle_widens_margin() {
        let mut c = Controller::new(Params::default());
        // idle 1 s medians cycling 3–9 ms, like the away-from-home Wi-Fi
        let pattern = [3.0, 4.0, 5.0, 5.5, 6.0, 7.0, 8.0, 9.0];
        for k in 0..80 {
            c.step(&input(k as f64 * 0.2, pattern[k % pattern.len()], 0.0, 0.0));
        }
        // 8 ms under load is within the link's own jitter: no cut
        for k in 0..20 {
            let d = c.step(&input(16.0 + k as f64 * 0.2, 8.0, 150.0, 4.0));
            assert_ne!(d.action, Action::Dec);
        }
        // a clear rise above the jitter still cuts
        c.step(&input(20.0, 25.0, 150.0, 4.0));
        assert_eq!(c.step(&input(20.2, 25.0, 150.0, 4.0)).action, Action::Dec);
    }

    #[test]
    fn started_during_upload_falls_back_to_recent_minimum() {
        let mut c = Controller::new(Params::default());
        c.step(&input(0.0, 3.0, 160.0, 4.0));
        c.step(&input(0.2, 30.0, 160.0, 4.0));
        assert_eq!(c.step(&input(0.4, 30.0, 160.0, 4.0)).action, Action::Dec);
    }

    #[test]
    fn delay_during_big_download_does_not_throttle_acks() {
        let mut c = Controller::new(Params::default());
        let t = quiet_idle(&mut c);
        for k in 0..5 {
            let d = c.step(&input(t + k as f64 * 0.2, 30.0, 20.0, 900.0));
            assert_eq!(d.action, Action::Hold);
        }
        assert_eq!(c.cap(), 2e9);
    }

    #[test]
    fn upload_during_download_is_still_controlled() {
        let mut c = Controller::new(Params::default());
        let t = quiet_idle(&mut c);
        c.step(&input(t, 30.0, 160.0, 700.0));
        assert_eq!(
            c.step(&input(t + 0.2, 30.0, 160.0, 700.0)).action,
            Action::Dec
        );
    }

    #[test]
    fn download_delay_does_not_become_baseline() {
        let mut c = Controller::new(Params::default());
        let t = quiet_idle(&mut c);
        // 5 min of a big download: RTT +15 ms, its ACKs stay under the active threshold
        for k in 0..1500 {
            c.step(&input(t + k as f64 * 0.2, 18.0, 7.5, 300.0));
        }
        let t = t + 300.0;
        c.step(&input(t, 9.0, 160.0, 4.0));
        let d = c.step(&input(t + 0.2, 9.0, 160.0, 4.0));
        assert!((d.base_ms - 3.0).abs() < 1e-9);
        assert_eq!(d.action, Action::Dec);
    }

    #[test]
    fn old_idle_period_expires_once_newer_samples_exist() {
        let mut c = Controller::new(Params::default());
        // 1 min of busy Wi-Fi at 8 ms, a 10 min upload, then 2 min of a quiet 3 ms: few enough
        // idle samples that the count limit alone would keep the busy minute in the margin
        let mut t = 0.0;
        for _ in 0..300 {
            c.step(&input(t, 8.0, 0.0, 0.0));
            t += 0.2;
        }
        for _ in 0..3000 {
            c.step(&input(t, 6.0, 160.0, 4.0));
            t += 0.2;
        }
        for _ in 0..600 {
            c.step(&input(t, 3.0, 0.0, 0.0));
            t += 0.2;
        }
        let d = c.step(&input(t, 3.0, 0.0, 0.0));
        assert!((d.margin_ms - 3.0).abs() < 1e-9);
    }

    #[test]
    fn idle_keeps_learned_cap() {
        let mut c = Controller::new(Params::default());
        let t = quiet_idle(&mut c);
        c.step(&input(t, 30.0, 160.0, 4.0));
        c.step(&input(t + 0.2, 30.0, 160.0, 4.0));
        let learned = c.cap();
        for k in 0..50 {
            c.step(&input(t + 0.4 + k as f64 * 0.2, 3.0, 0.5, 0.5));
        }
        assert_eq!(c.cap(), learned);
    }

    #[test]
    fn binding_cap_is_cut_from_cap_not_from_rate() {
        let mut c = Controller::new(Params::default());
        let t = quiet_idle(&mut c);
        c.step(&input(t, 30.0, 160.0, 4.0));
        c.step(&input(t + 0.2, 30.0, 160.0, 4.0));
        let cap = c.cap();
        let d = c.step(&input(t + 1.4, 30.0, 0.88 * cap / 1e6, 4.0));
        assert_eq!(d.action, Action::Dec);
        assert!((d.cap_bps - cap * 0.85).abs() < 1.0);
    }

    #[test]
    fn cuts_at_most_once_per_interval() {
        let mut c = Controller::new(Params::default());
        let t = quiet_idle(&mut c);
        c.step(&input(t, 30.0, 160.0, 4.0));
        assert_eq!(
            c.step(&input(t + 0.2, 30.0, 160.0, 4.0)).action,
            Action::Dec
        );
        assert_eq!(
            c.step(&input(t + 0.4, 30.0, 130.0, 4.0)).action,
            Action::Hold
        );
        assert_eq!(
            c.step(&input(t + 1.2, 30.0, 130.0, 4.0)).action,
            Action::Dec
        );
    }

    fn first_cut_during_sustained_upload() -> (Controller, f64) {
        let mut c = Controller::new(Params::default());
        let t = quiet_idle(&mut c);
        c.step(&input(t, 3.0, 160.0, 4.0));
        c.step(&input(t + 2.2, 30.0, 160.0, 4.0));
        let cut_at = t + 2.4;
        let d = c.step(&input(cut_at, 30.0, 160.0, 4.0));
        assert_eq!(d.action, Action::Dec);
        assert_eq!(d.cut_feedback, Some(CutFeedback::Waiting));
        (c, cut_at)
    }

    #[test]
    fn slows_further_cuts_when_rate_falls_but_delay_persists() {
        let (mut c, cut_at) = first_cut_during_sustained_upload();
        let cap = c.cap();
        let waiting = c.step(&input(cut_at + 1.2, 30.0, 120.0, 4.0));
        assert_eq!(waiting.action, Action::Hold);
        assert_eq!(waiting.cut_feedback, Some(CutFeedback::Waiting));

        let backoff = c.step(&input(cut_at + 2.6, 29.0, 120.0, 4.0));
        assert_eq!(backoff.action, Action::Hold);
        assert_eq!(backoff.cut_feedback, Some(CutFeedback::DelayPersisted));
        assert_eq!(backoff.cap_bps, cap);
        assert_eq!(c.step(&input(cut_at + 6.4, 29.0, 120.0, 4.0)).cap_bps, cap);
        assert_eq!(
            c.step(&input(cut_at + 6.8, 29.0, 120.0, 4.0)).action,
            Action::Dec
        );
    }

    #[test]
    fn can_cut_again_after_delay_improves_or_rate_does_not_fall() {
        for (rtt, rate) in [(26.0, 120.0), (30.0, 150.0)] {
            let (mut c, cut_at) = first_cut_during_sustained_upload();
            c.step(&input(cut_at + 1.2, rtt, rate, 4.0));
            assert_eq!(
                c.step(&input(cut_at + 2.6, rtt, rate, 4.0)).action,
                Action::Dec
            );
        }
    }

    #[test]
    fn a_baseline_pause_does_not_supply_cut_feedback() {
        let (mut c, cut_at) = first_cut_during_sustained_upload();
        c.note_pause(cut_at + 2.0);
        let d = c.step(&input(cut_at + 2.6, 30.0, 120.0, 4.0));
        assert_eq!(d.cut_feedback, Some(CutFeedback::Waiting));
        assert_eq!(d.action, Action::Hold);
    }

    #[test]
    fn pauses_shortly_after_an_upload_starts() {
        let mut c = Controller::new(Params {
            probe_enabled: true,
            ..Params::default()
        });
        let t = quiet_idle(&mut c);
        let mut asked = None;
        for k in 0..40 {
            let tk = t + k as f64 * 0.2;
            if c.step(&input(tk, 5.0, 140.0, 4.0)).probe {
                asked.get_or_insert(tk - t);
            }
        }
        assert!((asked.unwrap() - 5.0).abs() < 0.3);
    }

    #[test]
    fn lasting_rise_during_upload_is_learned_from_a_pause() {
        let mut c = Controller::new(Params {
            probe_enabled: true,
            ..Params::default()
        });
        let mut t = quiet_idle(&mut c);
        // the link's own delay rises 5 ms mid-upload: cuts do not help, so a pause is asked for
        let mut asked = None;
        for _ in 0..40 {
            let d = c.step(&input(t, 11.0, 0.88 * c.cap() / 1e6, 4.0));
            if d.probe {
                asked = Some(t);
                break;
            }
            t += 0.2;
        }
        let at = asked.expect("no pause asked for");
        c.add_probe(at, 8.0, true);
        // one high pause is not enough; the next one, asked for soon, confirms it
        let mut again = None;
        for _ in 0..40 {
            t += 0.2;
            let d = c.step(&input(t, 11.0, 0.88 * c.cap() / 1e6, 4.0));
            assert!(d.base_ms < 4.0);
            if d.probe {
                again = Some(t);
                break;
            }
        }
        c.add_probe(again.expect("no confirming pause asked for"), 8.2, true);
        let d = c.step(&input(t + 0.2, 11.0, 0.88 * c.cap() / 1e6, 4.0));
        assert_eq!(d.base_src, BaseSrc::Probe);
        assert!((d.base_ms - 8.0).abs() < 1e-9);
        assert_ne!(d.action, Action::Dec);
    }

    #[test]
    fn pause_that_had_not_drained_cannot_raise_the_baseline() {
        let mut c = Controller::new(Params::default());
        let mut t = quiet_idle(&mut c);
        // uploading with a queue past the router: the signal stays 20 ms above idle
        for _ in 0..10 {
            c.step(&input(t, 23.0, 0.88 * c.cap() / 1e6, 4.0));
            t += 0.2;
        }
        c.add_probe(t, 40.0, false);
        let d = c.step(&input(t + 0.2, 23.0, 0.88 * c.cap() / 1e6, 4.0));
        assert!((d.base_ms - 3.0).abs() < 1e-9);
        c.add_probe(t + 0.4, 2.8, false);
        let d = c.step(&input(t + 0.6, 23.0, 0.88 * c.cap() / 1e6, 4.0));
        assert!((d.base_ms - 2.8).abs() < 1e-9);
    }

    #[test]
    fn single_high_pause_waits_for_the_next_to_agree() {
        let mut c = Controller::new(Params {
            probe_enabled: true,
            ..Params::default()
        });
        let mut t = quiet_idle(&mut c);
        for k in 0..3 {
            c.add_probe(t + k as f64, 3.4, true);
        }
        c.add_probe(t + 3.0, 12.0, true);
        // upload in progress, last pause just now: the next one comes after the minimum gap
        let mut next = None;
        for _ in 0..60 {
            let d = c.step(&input(t, 13.0, 0.88 * c.cap() / 1e6, 4.0));
            assert!((d.base_ms - 3.4).abs() < 1e-9);
            if d.probe && next.is_none() {
                next = Some(t);
            }
            t += 0.2;
        }
        assert!(next.is_some());
        c.add_probe(next.unwrap(), 3.5, true);
        let d = c.step(&input(t, 6.0, 0.88 * c.cap() / 1e6, 4.0));
        assert!((d.base_ms - 3.4).abs() < 1e-9);
    }

    /// An upload under a carried cap of 60 Mbps on a link seen at 1000, with 0.4 s of someone
    /// else's delay every 2 s, until a trial starts. Returns the time and the cap before it.
    fn stuck_until_trial(c: &mut Controller, from: f64) -> (f64, f64) {
        for k in 0..400 {
            let t = from + k as f64 * 0.2;
            let tx = 0.9 * c.cap() / 1e6;
            let rtt = if k % 10 < 2 { 30.0 } else { 3.0 };
            let d = c.step(&input(t, rtt, tx, 1.0));
            if d.trial {
                return (t, d.cap_bps / 2.0);
            }
        }
        panic!("no trial");
    }

    fn stuck_controller(p: Params) -> (Controller, f64) {
        let mut c = Controller::with_cap(p, 60e6);
        c.set_peak_tx(1000e6);
        let t = quiet_idle(&mut c);
        (c, t)
    }

    /// 3 s of a trial at a steady `rtt_ms` with the upload at `tx_mbps`; the last decision.
    fn run_trial(c: &mut Controller, start: f64, rtt_ms: f64, tx_mbps: f64) -> Decision {
        for k in 1..15 {
            let d = c.step(&input(start + k as f64 * 0.2, rtt_ms, tx_mbps, 1.0));
            assert_eq!(d.action, Action::Hold);
            assert!(d.trial && !d.probe);
        }
        c.step(&input(start + 3.01, rtt_ms, tx_mbps, 1.0))
    }

    #[test]
    fn trial_keeps_a_higher_cap_that_adds_no_delay() {
        let (mut c, t) = stuck_controller(Params::default());
        let (start, before) = stuck_until_trial(&mut c, t);
        assert_eq!(c.cap(), before, "a trial's cap is not learned yet");
        let d = run_trial(&mut c, start, 3.0, 1.8 * before / 1e6);
        assert!(!d.trial);
        assert!(d.cap_bps >= 2.0 * before);
    }

    #[test]
    fn trial_that_adds_delay_is_undone_and_the_next_waits_longer() {
        let (mut c, t) = stuck_controller(Params::default());
        let (start, before) = stuck_until_trial(&mut c, t);
        let d = run_trial(&mut c, start, 30.0, 1.8 * before / 1e6);
        assert!(!d.trial);
        assert_eq!(d.cap_bps, before);
        let (next, _) = stuck_until_trial(&mut c, start + 3.2);
        assert!(next - start >= 23.0, "next trial after {}", next - start);
    }

    #[test]
    fn trial_without_more_throughput_is_undone() {
        let (mut c, t) = stuck_controller(Params::default());
        let (start, before) = stuck_until_trial(&mut c, t);
        let d = run_trial(&mut c, start, 3.0, 0.9 * before / 1e6);
        assert_eq!(d.cap_bps, before);
    }

    /// At the floor the upload stays under `active_min_bps`, so nothing cuts it any more; a
    /// trial must still start and run.
    #[test]
    fn trial_starts_and_runs_at_the_floor() {
        let mut c = Controller::with_cap(Params::default(), 10e6);
        c.set_peak_tx(180e6);
        let t = quiet_idle(&mut c);
        let start = (0..100)
            .map(|k| t + k as f64 * 0.2)
            .find(|&tk| c.step(&input(tk, 30.0, 9.0, 1.0)).trial)
            .expect("no trial");
        let d = c.step(&input(start + 0.2, 3.0, 9.0, 1.0));
        assert!(d.trial);
        assert!((d.cap_bps - 20e6).abs() < 1.0);
    }

    /// Pauses and TCP stalls dip the 1 s rate for a tick; trials must not start counting again.
    #[test]
    fn short_dips_do_not_postpone_a_trial() {
        let (mut c, t) = stuck_controller(Params::default());
        let started = (0..100).any(|k| {
            let tx = if k % 25 == 24 {
                0.5
            } else {
                0.9 * c.cap() / 1e6
            };
            let rtt = if k % 10 < 2 { 30.0 } else { 3.0 };
            c.step(&input(t + k as f64 * 0.2, rtt, tx, 1.0)).trial
        });
        assert!(started);
    }

    #[test]
    fn trial_ends_when_the_upload_stops() {
        let (mut c, t) = stuck_controller(Params::default());
        let (start, before) = stuck_until_trial(&mut c, t);
        let d = c.step(&input(start + 0.2, 3.0, 0.5, 0.5));
        assert!(!d.trial);
        assert_eq!(d.cap_bps, before);
    }

    #[test]
    fn no_trial_near_the_highest_rate_seen() {
        for (p, cap) in [(Params::default(), 60e6), (Params::download(), 35e6)] {
            let mut c = Controller::with_cap(p, cap);
            c.set_peak_tx(100e6);
            let t = quiet_idle(&mut c);
            for k in 0..400 {
                let rtt = if k % 10 < 2 { 30.0 } else { 3.0 };
                let tx = 0.9 * c.cap() / 1e6;
                let d = c.step(&input(t + k as f64 * 0.2, rtt, tx, 1.0));
                assert!(!d.trial);
            }
        }
    }
}
