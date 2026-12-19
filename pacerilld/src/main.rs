mod control;
mod doctor;
mod export;
mod finish;
mod holdout;
mod net;
mod observe;
mod ping;
mod probes;
mod report;
mod session;
mod shaper;
#[cfg(test)]
mod sim;
mod update;
mod watchdog;

use control::{Action, BaseSrc, Controller, CutFeedback, Input, Params};
use net::Route;
use observe::{Observer, Tick};
use ping::Pinger;
use report::Reporter;
use serde::Serialize;
use serde_json::json;
use session::{Session, SessionClock};
use shaper::Shaper;
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv6Addr};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use watchdog::{Heartbeat, Phase};

const TICK: Duration = Duration::from_millis(200);
const DEFAULT_CTL: &str = "/tmp/pacerill.sock";
/// Where the LaunchDaemon (launchd/install.sh) puts its socket; /tmp is writable by anyone, so a
/// resident root daemon must not listen there.
const DAEMON_CTL: &str = "/var/run/pacerill.sock";
const ROUTE_CHECK_TICKS: u32 = 25;

const USAGE: &str = "usage:
  sudo pacerilld run [--ctl PATH] [--ctl-group GROUP] [--trace PATH] [--observe PATH] [--mode auto|off]
  sudo pacerilld run --observe-only --observe PATH [--ctl PATH] [--session PATH]
  sudo pacerilld cleanup
  sudo pacerilld doctor [--upload-url URL]
  sudo pacerilld finish --session PATH [--discard]
  pacerilld export --log PATH --out FILE --id ID --salt SALT
  sudo pacerilld init-session --path PATH --id ID --token TOKEN --url URL
  pacerilld ctl [--ctl PATH] status | dn | mode auto | mode off | mode fixed <Mbps> | hop auto|off|<IPv6> | queue <KB> | target <ms> | noerror on|off | raw | probe <ms> [Mbps] | lastprobe | autoprobe on|off | trial on|off | down auto|off|fixed <Mbps> | down target <ms> | report on|off";

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "mode", content = "mbps")]
enum Mode {
    Auto,
    Off,
    Fixed(f64),
}

/// What the download direction does while `Mode` is not `Off` (`Off` leaves both directions alone).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "mode", content = "mbps")]
enum DownMode {
    Auto,
    Off,
    Fixed(f64),
}

/// The download pipe in `ctl status`. `cap_mbps` is null when the download is not controlled;
/// `shaping` says whether arriving packets go through the pipe now (only while downloading).
#[derive(Clone, Serialize)]
struct DownStatus {
    #[serde(flatten)]
    mode: DownMode,
    cap_mbps: Option<f64>,
    shaping: bool,
    target_ms: f64,
    base_ms: Option<f64>,
    margin_ms: Option<f64>,
    action: Option<Action>,
    cut_feedback: Option<CutFeedback>,
    trial: bool,
}

/// An upload's ACKs arrive through the download pipe too: about 2% of its rate in bytes. A
/// download cap learned on a slow link must not starve a later fast upload, so the pipe always
/// passes at least this share of the current upload rate.
const DOWN_ACK_FLOOR: f64 = 0.1;
/// Arriving packets go through the download pipe only while a download runs (received above this
/// and above an upload's ACKs, `Params::ack_ratio`, and for DOWN_HOLD_S after) and no upload of
/// ours does. Passing through it while the upload pipe was busy, with the download cap far above
/// the rate and its queues empty, slowed an upload to speed.cloudflare.com from 157 to 104 Mbps
/// and raised game-like UDP p99 from 19 to 186 ms (jitter 1.6 → 13 ms): the upload's ACKs and the
/// game's replies were held up in dummynet (bench/data/up_down_1128_1.jsonl). Gating on the
/// download alone still let a background download of 20–40 Mbps during an upload put game p99 at
/// 61–156 ms against 20 without the pipe (up_down2_1128_1.jsonl). When both directions are busy
/// only the upload is shaped.
const DOWN_ON_BPS: f64 = 20e6;
const DOWN_HOLD_S: f64 = 3.0;
/// The Wi-Fi at home fills gradually as a download nears its ~1 Gbps: each step up in rate costs a
/// little delay, with no knee. Against no control (game-like UDP median +16–20 ms), auto held
/// 68 / 75 / 84 / 87% of the download at targets 3 / 5 / 7 / 10 ms with +0.6 / +1.9 / +3.6 / +2 ms
/// (bench/data/dl_target*_1128.jsonl). 7 ms is the smallest that keeps the 80% the user asked for.
const DOWN_TARGET_MS: f64 = 7.0;

/// What an unanswered ping counts as in a signal window: an answer this late is a deep queue.
const LOST_MS: f64 = 1000.0;

#[derive(Clone, Serialize)]
struct Status {
    t: f64,
    wall: f64,
    #[serde(flatten)]
    mode: Mode,
    shaping: bool,
    /// false when the signal's pings stopped being answered; auto mode then lifts the cap instead
    /// of guessing, because a missing signal would otherwise read as a deep queue.
    signal: bool,
    /// Whose RTT auto mode follows (`rtt_ms`).
    signal_src: SignalSrc,
    /// Why the gateway is the signal although the first ISP hop was wanted.
    signal_note: Option<String>,
    gateway: String,
    hop: Option<String>,
    gw_rtt_ms: Option<f64>,
    hop_rtt_ms: Option<f64>,
    iface: String,
    cap_mbps: f64,
    queue_kb: u32,
    target_ms: f64,
    noerror: bool,
    tx_mbps: f64,
    rx_mbps: f64,
    rtt_ms: Option<f64>,
    base_ms: Option<f64>,
    q_ms: Option<f64>,
    margin_ms: Option<f64>,
    action: Option<Action>,
    cut_feedback: Option<CutFeedback>,
    base_src: Option<BaseSrc>,
    /// The upload cap is raised to see whether the delay is ours (`Params::trial_enabled`).
    trial: bool,
    /// The upload was paused on this tick (auto or `ctl probe`).
    paused: bool,
    /// Median signal RTT of a pause that finished on this tick.
    probe_rtt_ms: Option<f64>,
    /// Whether that pause's pings had stopped falling (see `drained`).
    probe_drained: Option<bool>,
    down: DownStatus,
    version: &'static str,
    /// The current upload or download is left uncontrolled to compare against (`holdout.rs`).
    holdout: bool,
    /// None where usage data does not exist (observation-only runs, runs without `--observe`).
    report: Option<report::Summary>,
    /// Why control is off: the watchdog saw the loop stall too often (`watchdog.rs`).
    safety_off: Option<String>,
}

impl Status {
    fn clear_measurements(&mut self) {
        self.shaping = false;
        self.signal = false;
        self.gw_rtt_ms = None;
        self.hop_rtt_ms = None;
        self.cap_mbps = 0.0;
        self.tx_mbps = 0.0;
        self.rx_mbps = 0.0;
        self.rtt_ms = None;
        self.base_ms = None;
        self.q_ms = None;
        self.margin_ms = None;
        self.action = None;
        self.cut_feedback = None;
        self.base_src = None;
        self.trial = false;
        self.paused = false;
        self.probe_rtt_ms = None;
        self.probe_drained = None;
        self.down.shaping = false;
        self.down.cap_mbps = None;
        self.down.base_ms = None;
        self.down.margin_ms = None;
        self.down.action = None;
        self.down.cut_feedback = None;
        self.down.trial = false;
        self.holdout = false;
    }
}

/// The first ISP hop is the default signal: its RTT also covers the queue between the home router
/// and the line, which the gateway's RTT misses. Uploading to speed.cloudflare.com at ~175 Mbps
/// put +38–58 ms on the first ISP hop but only +24–31 ms on the gateway, and under auto control
/// with a 1 MB queue that hidden part kept new TCP connections at 27–53 ms
/// (bench/data/hop_hop2.jsonl, cf_auto_q1024.json). The hop's path includes the Wi-Fi and the
/// router, so it also sees what the gateway sees (+19 vs +15 ms at 800 Mbps, hop_lw0.jsonl).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum SignalSrc {
    Hop,
    Gateway,
}

/// The ISP hop answers some echo requests late (its control plane): idle at home, over 10% of the
/// replies came 20–180 ms late while the floor stayed at 6.0–6.6 ms, and at times enough to lift
/// the 1.2 s median to 11–12 ms and widen the margin to 7.6 ms. The lower quartile of a window
/// ignores late replies up to 75% (idle spread 0.7–1.0 vs 1.2–2.1 ms for the median) and still
/// shows 75–100% of a queue built by an upload (bench/data/hopidle_20.json, hop_hop2.jsonl).
const HOP_QUANTILE: f64 = 0.25;

/// The gateway is the signal only when no ISP hop answers. With the median, Wi-Fi hiccups
/// (AWDL, retries) widened the learned margin to 27–45 ms and auto control held uploads at
/// 38–73 Mbps where a fixed 170 Mbps cap gave 116 at the same new-TCP delay (session of
/// 2026-11-21). The hop already uses the lower quartile for this reason; a queue still shows in
/// all of a window's packets.
const GW_SIGNAL_QUANTILE: f64 = 0.25;
/// First wait before looking for an ISP hop again after losing it; doubled while it keeps
/// failing so a flapping hop does not reset the controller every minute.
const HOP_RETRY: Duration = Duration::from_secs(60);
const HOP_RETRY_MAX: Duration = Duration::from_secs(1800);
/// A hop that stayed up this long counts as recovered: the next loss retries after HOP_RETRY.
const HOP_STABLE: Duration = Duration::from_secs(600);

/// Which hop to ping: found by hop limit, none (gateway only), or a given one (for tests).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HopSel {
    Auto,
    Off,
    Addr(Ipv6Addr),
}

struct Shared {
    /// Nothing may change the daemon's behaviour: it only watches.
    observe_only: bool,
    mode: Mode,
    down_mode: DownMode,
    /// The download controller's delay target (`target_ms` is the upload's).
    down_target_ms: f64,
    hop_sel: HopSel,
    /// Per-flow queue size, switchable at run time for benchmarking.
    queue_kb: u32,
    /// Auto mode's delay target, switchable at run time for benchmarking.
    target_ms: f64,
    noerror: bool,
    pipe_only: bool,
    /// Every ping's RTT once settled, until `ctl raw` takes them (benchmarking the delay tail).
    raw: VecDeque<RawPing>,
    status: Option<Status>,
    /// Requested `probe`: pause length (ms) and the rate the pipe keeps during it.
    probe_ms: Option<(u64, f64)>,
    /// Auto mode pauses by itself (Params::probe_enabled), switchable for benchmarking.
    autoprobe: bool,
    /// Auto mode tries a higher upload cap when stuck low, switchable for benchmarking.
    trial: bool,
    last_probe: Option<Probe>,
    safety_off: Option<String>,
    reporter: Option<Arc<Reporter>>,
    /// `ctl stall <s>` (debug builds): the loop sleeps this long once, to try the watchdog.
    #[cfg(debug_assertions)]
    stall_s: Option<f64>,
    /// `ctl holdout next` (debug builds): the next stretches that start are comparisons.
    #[cfg(debug_assertions)]
    force_holdout: bool,
}

/// One pause of the upload (asked for by auto mode, or by `ctl probe` for benchmarks).
#[derive(Clone, Serialize)]
struct Probe {
    t: f64,
    pause_ms: u64,
    rate_mbps: f64,
    cap_mbps: f64,
    /// Pings sent in the 1 s before the pause.
    before_ms: Vec<f64>,
    /// Pings sent during the pause, after the first PROBE_DRAIN.
    during_ms: Vec<f64>,
    during_lost: usize,
    /// Pings sent in the 0.5 s after the pause.
    after_ms: Vec<f64>,
    base_ms: Option<f64>,
}

/// During a pause the pipe still passes this much. dummynet schedules the next send from the
/// credit deficit at the bandwidth in force (ip_dummynet.c ready_event_wfq), and config_pipe does
/// not reschedule it, so one packet started at the pause rate holds the pipe for its size at that
/// rate even after the cap is restored. Packets here are TSO segments (3–5 KB on average, up to
/// 64 KB), so at 2 Mbit/s one can hold every flow for ~260 ms. At home (pr_proberate_*.json, 6
/// pauses each): 2 Mbps read 3.1 ms (idle 3.2) but delayed game-like UDP to 21–67 ms; 30 Mbps
/// read 3.6 ms with game-like UDP at 17–24 ms (its usual p99); 50 Mbps no longer read idle (4.7).
const PROBE_BPS: f64 = 30e6;
/// Time for the Wi-Fi and router queues to empty once our sending stops, before pings count.
const PROBE_DRAIN: Duration = Duration::from_millis(15);
const PROBE_GAP: Duration = Duration::from_millis(15);
/// Auto mode's pause: at home 50 ms already read the idle RTT (median 3.6 vs 3.2 ms) and cost
/// about 0.2 s of upload each.
const PROBE_AUTO_MS: u64 = 50;
/// Replies to the pause pings, and the after-pause window kept for `lastprobe`.
const PROBE_COLLECT: Duration = Duration::from_millis(600);

/// A pause whose ping replies are collected on a later tick, so the control loop never waits.
struct Pending {
    t: f64,
    start: Instant,
    from: Instant,
    to: Instant,
    restored: Instant,
    cap_mbps: f64,
    rate_mbps: f64,
    base_ms: Option<f64>,
    manual: bool,
}

/// Seconds since the Unix epoch, the time base of every log record.
pub fn wall_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Auto => "auto",
        Mode::Off => "off",
        Mode::Fixed(_) => "fixed",
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("run") => run(&args[1..]),
        Some("cleanup") => require_root().map(|_| shaper::cleanup()),
        Some("ctl") => ctl_client(&args[1..]),
        Some("doctor") => doctor_cmd(&args[1..]),
        Some("export") => export_cmd(&args[1..]),
        Some("finish") => finish_cmd(&args[1..]),
        Some("init-session") => init_session_cmd(&args[1..]),
        _ => Err(io::Error::other(USAGE)),
    };
    if let Err(e) = r {
        eprintln!("pacerilld: {e}");
        std::process::exit(1);
    }
}

fn require_root() -> io::Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        return Err(io::Error::other("pf and dummynet need root; run with sudo"));
    }
    Ok(())
}

fn take_opt(args: &mut Vec<String>, name: &str) -> io::Result<Option<String>> {
    match args.iter().position(|a| a == name) {
        None => Ok(None),
        Some(i) if i + 1 < args.len() => {
            let v = args.remove(i + 1);
            args.remove(i);
            Ok(Some(v))
        }
        Some(_) => Err(io::Error::other(format!("{name} needs a value\n{USAGE}"))),
    }
}

fn take_flag(args: &mut Vec<String>, name: &str) -> bool {
    match args.iter().position(|a| a == name) {
        Some(i) => {
            args.remove(i);
            true
        }
        None => false,
    }
}

fn no_extra(args: &[String]) -> io::Result<()> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(format!("unexpected {args:?}\n{USAGE}")))
    }
}

fn doctor_cmd(args: &[String]) -> io::Result<()> {
    let mut args = args.to_vec();
    let url = take_opt(&mut args, "--upload-url")?;
    no_extra(&args)?;
    std::process::exit(doctor::run(url.as_deref()));
}

fn export_cmd(args: &[String]) -> io::Result<()> {
    let mut args = args.to_vec();
    let need = |a: &mut Vec<String>, n: &str| {
        take_opt(a, n)?.ok_or_else(|| io::Error::other(format!("{n} is required\n{USAGE}")))
    };
    let log = need(&mut args, "--log")?;
    let out = need(&mut args, "--out")?;
    let id = need(&mut args, "--id")?;
    let salt = need(&mut args, "--salt")?;
    no_extra(&args)?;
    let old = format!("{log}.1");
    let meta = export::Meta {
        friend_id: &id,
        salt: &salt,
        installed_at: 0.0,
        awake_s: 0.0,
        reason: "manual",
    };
    let st = export::export(&[&old, &log], std::path::Path::new(&out), &meta)?;
    println!(
        "{} records written to {out} ({} cut off)",
        st.lines, st.skipped
    );
    Ok(())
}

/// Writes the session file of an installation: a fresh salt, the clock starting now. The timing
/// options exist so that a whole run can be tried in minutes.
fn init_session_cmd(args: &[String]) -> io::Result<()> {
    require_root()?;
    let mut args = args.to_vec();
    let need = |a: &mut Vec<String>, n: &str| {
        take_opt(a, n)?.ok_or_else(|| io::Error::other(format!("{n} is required\n{USAGE}")))
    };
    let path = need(&mut args, "--path")?;
    let id = need(&mut args, "--id")?;
    let token = need(&mut args, "--token")?;
    let url = need(&mut args, "--url")?;
    let mut t = session::Timing::default();
    for (name, field) in [
        ("--min-wall-s", &mut t.min_wall_s),
        ("--min-awake-s", &mut t.min_awake_s),
        ("--max-wall-s", &mut t.max_wall_s),
        ("--retry-s", &mut t.retry_for_s),
    ] {
        if let Some(v) = take_opt(&mut args, name)? {
            *field = v
                .parse()
                .map_err(|_| io::Error::other(format!("{name}: not a number: {v}")))?;
        }
    }
    no_extra(&args)?;
    // The id and token end up in a URL and a header: only plain characters are accepted.
    let plain = |s: &str, max: usize| {
        !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if !plain(&id, 32) || !plain(&token, 128) {
        return Err(io::Error::other(
            "--id and --token take letters, digits and '-' only (id up to 32, token up to 128)",
        ));
    }
    let mut salt = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut salt)?;
    let salt: String = salt.iter().map(|b| format!("{b:02x}")).collect();
    let s = Session::new_install(&id, &token, &url, salt, wall_now(), t);
    s.save(&path)
}

fn finish_cmd(args: &[String]) -> io::Result<()> {
    require_root()?;
    let mut args = args.to_vec();
    let discard = take_flag(&mut args, "--discard");
    let path = take_opt(&mut args, "--session")?
        .ok_or_else(|| io::Error::other(format!("--session is required\n{USAGE}")))?;
    no_extra(&args)?;
    let term = Arc::new(AtomicBool::new(false));
    for sig in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(sig, term.clone())?;
    }
    finish::run(&path, !discard, "manual", &term).map(|_| ())
}

fn parse_mode(words: &[&str]) -> io::Result<Mode> {
    match words {
        ["auto"] => Ok(Mode::Auto),
        ["off"] => Ok(Mode::Off),
        ["fixed", v] => {
            let mbps: f64 = v
                .parse()
                .map_err(|_| io::Error::other(format!("not a number: {v}")))?;
            if !(1.0..=10_000.0).contains(&mbps) {
                return Err(io::Error::other("fixed cap must be 1–10000 Mbps"));
            }
            Ok(Mode::Fixed(mbps))
        }
        _ => Err(io::Error::other(format!("unknown mode {words:?}"))),
    }
}

fn run(args: &[String]) -> io::Result<()> {
    let mut args = args.to_vec();
    let ctl_path = take_opt(&mut args, "--ctl")?.unwrap_or_else(|| DEFAULT_CTL.into());
    let ctl_group = take_opt(&mut args, "--ctl-group")?;
    let trace_path = take_opt(&mut args, "--trace")?;
    let observe_path = take_opt(&mut args, "--observe")?;
    let session_path = take_opt(&mut args, "--session")?;
    let observe_only = take_flag(&mut args, "--observe-only");
    let mode = match take_opt(&mut args, "--mode")? {
        Some(m) => parse_mode(&[m.as_str()])?,
        None => Mode::Auto,
    };
    no_extra(&args)?;
    if observe_only && (observe_path.is_none() || mode != Mode::Auto && mode != Mode::Off) {
        return Err(io::Error::other(format!(
            "--observe-only needs --observe and takes no other mode\n{USAGE}"
        )));
    }
    let mode = if observe_only { Mode::Off } else { mode };
    // Watching needs no privilege except for the readings of other processes' traffic, which then
    // come back as errors in the log; only changing the firewall does.
    if !observe_only {
        require_root()?;
    }

    let term = Arc::new(AtomicBool::new(false));
    for sig in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(sig, term.clone())?;
    }
    let mut clock = match &session_path {
        Some(p) => Some(SessionClock::new(p, Session::load(p)?)),
        None => None,
    };
    // A run that was already over when the daemon (re)started goes straight to sending.
    if let (Some(c), Some(p)) = (&clock, &session_path)
        && (c.session.finish_started_at.is_some() || c.session.collection_done(wall_now()))
    {
        return finish::run(p, true, "scheduled", &term).map(|_| ());
    }
    // Comparisons, reports and updates belong to installs that shape; a friend's observation run
    // has its own sending (finish.rs).
    let reporter = match (&observe_path, observe_only) {
        (Some(log), false) => {
            let r = Reporter::open(Path::new(report::DIR), report::URL, log)?;
            r.spawn(term.clone())?;
            Some(r)
        }
        _ => None,
    };
    let trips_file = Path::new(watchdog::TRIPS_FILE);
    let safety_off = if observe_only {
        None
    } else {
        watchdog::safety_reason(&watchdog::read_trips(trips_file)?, wall_now())
    };
    if let Some(why) = &safety_off {
        eprintln!("pacerilld: starting with control off: {why}");
    }
    let mode = if safety_off.is_some() { Mode::Off } else { mode };
    let busy = Arc::new(AtomicBool::new(false));
    if !observe_only && let Some(w) = update::Watcher::new(busy.clone(), term.clone()) {
        w.spawn()?;
    }
    let shared = Arc::new(Mutex::new(Shared {
        observe_only,
        mode,
        down_mode: DownMode::Auto,
        down_target_ms: DOWN_TARGET_MS,
        hop_sel: HopSel::Auto,
        queue_kb: shaper::FLOW_QUEUE_KB,
        target_ms: Params::default().target_ms,
        noerror: true,
        pipe_only: false,
        raw: VecDeque::new(),
        status: None,
        probe_ms: None,
        autoprobe: Params::default().probe_enabled,
        trial: Params::default().trial_enabled,
        last_probe: None,
        safety_off,
        reporter,
        #[cfg(debug_assertions)]
        stall_s: None,
        #[cfg(debug_assertions)]
        force_holdout: false,
    }));
    serve_ctl(&ctl_path, ctl_group.as_deref(), shared.clone())?;
    let mut trace = match &trace_path {
        Some(p) => Some(OpenOptions::new().create(true).append(true).open(p)?),
        None => None,
    };

    let mut observer = observe_path
        .as_deref()
        .map(|p| Observer::start(p, observe_only))
        .transpose()?;
    let mut shaper = if observe_only {
        Shaper::inert()
    } else {
        Shaper::new()?
    };
    let hb = Heartbeat::new();
    if !observe_only {
        watchdog::spawn(hb.clone(), trips_file.into())?;
    }
    let r = main_loop(
        &mut shaper,
        &shared,
        &term,
        trace.as_mut(),
        observer.as_mut(),
        observe_only,
        clock.as_mut(),
        &hb,
        &busy,
    );
    drop(shaper);
    drop(observer);
    if let Err(e) = fs::remove_file(&ctl_path) {
        eprintln!("pacerilld: removing {ctl_path}: {e}");
    }
    if let Some(c) = clock.as_mut() {
        c.save()?;
    }
    eprintln!(
        "pacerilld: stopped{}",
        if observe_only {
            ""
        } else {
            ", shaping removed"
        }
    );
    match (r?, &session_path) {
        (true, Some(p)) => finish::run(p, true, "scheduled", &term).map(|_| ()),
        _ => Ok(()),
    }
}

#[derive(Serialize)]
struct RawPing {
    wall: f64,
    src: &'static str,
    ms: Option<f64>,
}

/// Unread raw pings kept at most (~100 s of both pingers): nobody may be reading them.
const RAW_KEEP: usize = 2000;
/// A ping is reported once this old, so a late reply is not first reported as lost.
const RAW_SETTLE: Duration = Duration::from_secs(2);

struct Link {
    route: Route,
    pinger: Pinger,
    hop: Option<(Ipv6Addr, Pinger)>,
    hop_sel: HopSel,
    src: SignalSrc,
    note: Option<String>,
    /// Why the signal is the gateway although the hop is wanted (`ping::NoHop::as_str` or
    /// "hop_stopped_answering"); goes into the usage report, unlike the free text `note`.
    hop_why: Option<&'static str>,
    ctrl: Controller,
    down: Controller,
    /// Which network this is (`net::network_key`), to remember its caps for when it comes back.
    key: String,
    samples: VecDeque<(Instant, net::Counters)>,
    /// Newest ping already copied to `Shared::raw`, per pinger.
    raw_gw: Instant,
    raw_hop: Instant,
    raw_hop4: Instant,
    /// While the gateway is the signal under `HopSel::Auto`, the hop is searched for again.
    retry_at: Instant,
    retry_wait: Duration,
    hop_since: Option<Instant>,
    /// The search runs off the control loop: it can block for seconds.
    search: Option<Receiver<io::Result<Result<Ipv6Addr, ping::NoHop>>>>,
}

/// Per network, kept while the daemon runs.
type Learned = HashMap<String, Caps>;

#[derive(Clone, Copy)]
struct Caps {
    up: f64,
    down: f64,
    /// Highest rates seen, by which a trial knows that a cap is stuck low.
    up_peak: f64,
    down_peak: f64,
}

impl Link {
    fn new(route: Route, hop_sel: HopSel, learned: &Learned) -> io::Result<Link> {
        eprintln!("pacerilld: gateway {} on {}", route.gateway, route.iface);
        let mut link = Link {
            pinger: Pinger::start(IpAddr::V4(route.gateway), 0.5)?,
            hop: None,
            hop_sel,
            src: SignalSrc::Gateway,
            note: None,
            hop_why: None,
            ctrl: Controller::new(Params::default()),
            down: Controller::new(Params::download()),
            key: String::new(),
            samples: VecDeque::new(),
            raw_gw: Instant::now(),
            raw_hop: Instant::now(),
            raw_hop4: Instant::now(),
            retry_at: Instant::now() + HOP_RETRY,
            retry_wait: HOP_RETRY,
            hop_since: None,
            search: None,
            route,
        };
        link.set_hop(hop_sel)?;
        // After the hop search the gateway has been pinged, so its ARP entry exists.
        link.key = net::network_key(&link.route);
        if let Some(&caps) = learned.get(&link.key) {
            eprintln!(
                "pacerilld: known network, starting from caps {:.0} / {:.0} Mbps",
                caps.up / 1e6,
                caps.down / 1e6
            );
            link.start_from(caps);
        }
        Ok(link)
    }

    fn learned(&self) -> Caps {
        Caps {
            up: self.ctrl.cap(),
            down: self.down.cap(),
            up_peak: self.ctrl.peak_tx(),
            down_peak: self.down.peak_tx(),
        }
    }

    fn start_from(&mut self, caps: Caps) {
        self.ctrl = Controller::with_cap(Params::default(), caps.up);
        self.ctrl.set_peak_tx(caps.up_peak);
        self.down = Controller::with_cap(Params::download(), caps.down);
        self.down.set_peak_tx(caps.down_peak);
    }

    /// A new signal has its own baseline, so the controllers start over, but the caps describe the
    /// link and are kept: the ISP hop stopping to answer for a moment used to throw away the cap
    /// (twice, gateway and back) about 7 times a day at home.
    fn restart_controllers(&mut self) {
        self.start_from(self.learned());
    }

    fn set_hop(&mut self, sel: HopSel) -> io::Result<()> {
        self.hop_sel = sel;
        self.restart_controllers();
        self.search = None;
        self.retry_wait = HOP_RETRY;
        self.retry_at = Instant::now() + HOP_RETRY;
        let mut search_error = None;
        let mut why = None;
        let addr = match sel {
            HopSel::Off => None,
            HopSel::Addr(a) => Some(a),
            // The search can fail where IPv6 is broken in some odd way; that is a network without
            // a findable hop, not a reason to stop.
            HopSel::Auto => match ping::first_isp_hop() {
                Ok(Ok(a)) => Some(a),
                Ok(Err(w)) => {
                    why = Some(w.as_str());
                    None
                }
                Err(e) => {
                    search_error = Some(format!("ISP hop search failed: {e}"));
                    why = Some("search_error");
                    None
                }
            },
        };
        match addr {
            Some(a) => self.use_hop(a)?,
            None => {
                self.hop_why = why;
                self.hop = None;
                self.hop_since = None;
                self.src = SignalSrc::Gateway;
                self.sync_gateway_quantile();
                self.note = match sel {
                    HopSel::Off => None,
                    _ => Some(search_error.unwrap_or_else(|| "no ISP hop answers ICMPv6".into())),
                };
                eprintln!(
                    "pacerilld: signal is the gateway{}",
                    self.note
                        .as_deref()
                        .map_or(String::new(), |n| format!(" ({n})"))
                );
            }
        }
        Ok(())
    }

    /// The signal changes its baseline, so the controller starts over.
    fn use_hop(&mut self, a: Ipv6Addr) -> io::Result<()> {
        eprintln!("pacerilld: signal is the first ISP hop {a}");
        self.restart_controllers();
        self.hop = Some((a, Pinger::start(IpAddr::V6(a), HOP_QUANTILE)?));
        self.hop_since = Some(Instant::now());
        self.src = SignalSrc::Hop;
        self.note = None;
        self.hop_why = None;
        self.sync_gateway_quantile();
        Ok(())
    }

    /// The gateway's median is what status and the benches report while the hop is the signal.
    fn sync_gateway_quantile(&mut self) {
        let q = if self.src == SignalSrc::Gateway {
            GW_SIGNAL_QUANTILE
        } else {
            0.5
        };
        self.pinger.set_quantile(q);
    }

    fn fall_back_to_gateway(&mut self, why: &str) {
        eprintln!("pacerilld: signal is the gateway ({why}); the ISP hop is searched for again");
        self.retry_wait = if self.hop_since.is_some_and(|t| t.elapsed() >= HOP_STABLE) {
            HOP_RETRY
        } else {
            (self.retry_wait * 2).min(HOP_RETRY_MAX)
        };
        self.retry_at = Instant::now() + self.retry_wait;
        self.hop = None;
        self.hop_since = None;
        self.src = SignalSrc::Gateway;
        self.note = Some(why.into());
        self.hop_why = Some("hop_stopped_answering");
        self.restart_controllers();
        self.sync_gateway_quantile();
    }

    /// Returns true when the signal changed back to the hop.
    fn retry_hop(&mut self) -> io::Result<bool> {
        if self.hop_sel != HopSel::Auto || self.src != SignalSrc::Gateway {
            self.search = None;
            return Ok(false);
        }
        let Some(rx) = &self.search else {
            if Instant::now() >= self.retry_at {
                let (tx, rx) = mpsc::channel();
                thread::spawn(move || {
                    // The receiver is gone when the signal changed meanwhile.
                    let _ = tx.send(ping::first_isp_hop());
                });
                self.search = Some(rx);
            }
            return Ok(false);
        };
        let got = rx.try_recv();
        let found = match got {
            Ok(Ok(Ok(a))) => Some(a),
            Ok(Ok(Err(w))) => {
                self.hop_why = Some(w.as_str());
                None
            }
            Ok(Err(e)) => {
                self.note = Some(format!("ISP hop search failed: {e}"));
                self.hop_why = Some("search_error");
                None
            }
            Err(TryRecvError::Empty) => return Ok(false),
            Err(TryRecvError::Disconnected) => panic!("ISP hop search thread panicked"),
        };
        self.search = None;
        match found {
            Some(a) => {
                self.use_hop(a)?;
                Ok(true)
            }
            None => {
                self.retry_wait = (self.retry_wait * 2).min(HOP_RETRY_MAX);
                self.retry_at = Instant::now() + self.retry_wait;
                Ok(false)
            }
        }
    }

    /// The signal shown in status and used by manual probes: the hop when there is one.
    fn signal_pinger(&self) -> &Pinger {
        match (&self.hop, self.src) {
            (Some((_, p)), SignalSrc::Hop) => p,
            _ => &self.pinger,
        }
    }

    /// Average rates over the last second; one 0.2 s tick is too noisy to compare with the cap.
    fn rates(&mut self) -> io::Result<(f64, f64)> {
        let now = Instant::now();
        self.samples
            .push_back((now, net::counters(&self.route.iface)?));
        while self.samples.len() > 2 && now - self.samples[1].0 >= Duration::from_secs(1) {
            self.samples.pop_front();
        }
        let (t0, a) = self.samples[0];
        let dt = (now - t0).as_secs_f64();
        if dt < 0.1 {
            return Ok((0.0, 0.0));
        }
        let (_, b) = self.samples[self.samples.len() - 1];
        Ok((
            b.tx.wrapping_sub(a.tx) as f64 * 8.0 / dt,
            b.rx.wrapping_sub(a.rx) as f64 * 8.0 / dt,
        ))
    }
}

/// What the signal is made of on the network just joined, for the log.
fn link_detail(link: &Link) -> serde_json::Value {
    json!({
        "signal_src": match link.src { SignalSrc::Hop => "hop", SignalSrc::Gateway => "gateway" },
        "note": link.note,
        "hop_why": link.hop_why,
        "hop_prefix32": link.hop.as_ref().map(|(a, _)| probes::v6_prefix32(*a)),
        "default_via_tunnel": link.route.tunnel,
    })
}

/// Runs `probes::ipv4_path` once per network and run, off the control loop, then has the hop it
/// found pinged beside the gateway. That hop is only recorded: whether it shows a queue the gateway
/// misses, as the IPv6 hop does, is what the records are to tell.
#[derive(Default)]
struct PathProbe {
    /// None until the probe of that network is back, or when it found no usable hop.
    done: HashMap<String, Option<probes::V4Hop>>,
    running: Option<(String, Receiver<probes::Ipv4Path>)>,
}

impl PathProbe {
    /// `busy`: a transfer was running when the probe started, so its RTTs may include a queue.
    /// `shared`: the records leave this Mac. The hop's pings serve nothing else, so someone else's
    /// router is not pinged all day without it.
    fn step(&mut self, link: &Link, busy: bool, shared: bool, obs: &mut Observer) {
        let no_hop = link.hop_sel == HopSel::Auto
            && link.hop_why.is_some_and(|w| w != "hop_stopped_answering");
        // Under a VPN the pings would leave through the tunnel, not on the path that was probed.
        let side = self
            .done
            .get(&link.key)
            .copied()
            .flatten()
            .filter(|_| shared && no_hop && link.route.tunnel.is_none());
        link.pinger.set_side(side.map(|h| h.addr));
        if let Some((key, rx)) = &self.running {
            match rx.try_recv() {
                Ok(p) if *key == link.key => {
                    self.done.insert(key.clone(), p.hop);
                    obs.ipv4_path(p.record);
                }
                // The network changed under the probe: try again when it comes back.
                Ok(_) => {
                    self.done.remove(key);
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => panic!("IPv4 path probe thread panicked"),
            }
            self.running = None;
            return;
        }
        if no_hop && !self.done.contains_key(&link.key) {
            self.done.insert(link.key.clone(), None);
            let (tx, rx) = mpsc::channel();
            let (iface, gateway) = (link.route.iface.clone(), link.route.gateway);
            thread::spawn(move || {
                // The receiver is gone when the daemon is stopping.
                let mut p = probes::ipv4_path(&iface, gateway);
                p.record["busy"] = json!(busy);
                let _ = tx.send(p);
            });
            self.running = Some((link.key.clone(), rx));
        }
    }
}

enum Wait {
    Link(Box<Link>),
    Stop,
    Over,
}

/// Observation-only runs start wherever the Mac happens to be, possibly with no network yet (boot,
/// a hotel portal, Wi-Fi off). Waiting keeps the run's clock going and the log saying why nothing
/// is measured, instead of exiting for launchd to restart every ten seconds.
fn wait_for_link(
    shared: &Mutex<Shared>,
    term: &AtomicBool,
    obs: &mut Option<&mut Observer>,
    clock: &mut Option<&mut SessionClock>,
) -> io::Result<Wait> {
    let mut last_err = String::new();
    while !term.load(Ordering::Relaxed) {
        if let Some(c) = clock.as_deref_mut()
            && c.tick(wall_now())?
        {
            return Ok(Wait::Over);
        }
        let hop_sel = shared.lock().unwrap().hop_sel;
        match net::observe_route().and_then(|r| Link::new(r, hop_sel, &Learned::new())) {
            Ok(l) => return Ok(Wait::Link(Box::new(l))),
            Err(e) => {
                let msg = e.to_string();
                if msg != last_err {
                    eprintln!("pacerilld: waiting for a usable network: {msg}");
                    last_err = msg.clone();
                }
                if let Some(o) = obs.as_deref_mut() {
                    o.shaping_paused(&format!("no usable network: {msg}"));
                }
            }
        }
        // Slices of a second so that stopping, and the session clock, stay prompt.
        for _ in 0..5 {
            thread::sleep(Duration::from_secs(1));
            if term.load(Ordering::Relaxed) {
                break;
            }
        }
    }
    Ok(Wait::Stop)
}

/// Returns true when the session's collection time is over.
fn main_loop(
    shaper: &mut Shaper,
    shared: &Mutex<Shared>,
    term: &AtomicBool,
    mut trace: Option<&mut File>,
    mut obs: Option<&mut Observer>,
    observe_only: bool,
    mut clock: Option<&mut SessionClock>,
    hb: &Heartbeat,
    busy: &AtomicBool,
) -> io::Result<bool> {
    let start = Instant::now();
    let route_now = || {
        if observe_only {
            net::observe_route()
        } else {
            net::default_route()
        }
    };
    let mut link = if observe_only {
        match wait_for_link(shared, term, &mut obs, &mut clock)? {
            Wait::Link(l) => *l,
            Wait::Stop => return Ok(false),
            Wait::Over => return Ok(true),
        }
    } else {
        Link::new(
            route_now()?,
            shared.lock().unwrap().hop_sel,
            &Learned::new(),
        )?
    };
    let mut learned = Learned::new();
    if let Some(o) = obs.as_deref_mut() {
        o.network(&link.route);
        o.link(link_detail(&link));
    }
    let mut pending: Option<Pending> = None;
    let mut down_busy_at = f64::NEG_INFINITY;
    let mut up_stretch = holdout::Stretch::default();
    let mut down_stretch = holdout::Stretch::default();
    let mut tick: u32 = 0;
    let mut route_available = true;
    let mut path_probe = PathProbe::default();
    let mut last_signal = true;
    let mut next = Instant::now();
    while !term.load(Ordering::Relaxed) {
        next += TICK;
        thread::sleep(next.saturating_duration_since(Instant::now()));
        let late_ms = Instant::now().saturating_duration_since(next).as_secs_f64() * 1e3;
        hb.beat(Phase::Tick);
        #[cfg(debug_assertions)]
        if let Some(s) = shared.lock().unwrap().stall_s.take() {
            eprintln!("pacerilld: stalling the control loop for {s} s (ctl stall)");
            thread::sleep(Duration::from_secs_f64(s));
        }
        tick += 1;
        if let Some(c) = clock.as_deref_mut()
            && c.tick(wall_now())?
        {
            return Ok(true);
        }
        let mut obs_gw: Vec<(f64, Option<f64>)> = Vec::new();
        let mut obs_hop: Vec<(f64, Option<f64>)> = Vec::new();
        let mut obs_hop4: Vec<(f64, Option<f64>)> = Vec::new();

        {
            let now = Instant::now();
            let wall = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs_f64();
            let mut new = Vec::new();
            let gw = link.pinger.settled(link.raw_gw, RAW_SETTLE);
            if let Some(&(t, _)) = gw.last() {
                link.raw_gw = t;
            }
            new.extend(gw.into_iter().map(|(t, ms)| ("gw", t, ms)));
            if let Some((_, p)) = &link.hop {
                let hop = p.settled(link.raw_hop, RAW_SETTLE);
                if let Some(&(t, _)) = hop.last() {
                    link.raw_hop = t;
                }
                new.extend(hop.into_iter().map(|(t, ms)| ("hop", t, ms)));
            }
            let hop4 = link.pinger.side_settled(link.raw_hop4, RAW_SETTLE);
            if let Some(&(t, _)) = hop4.last() {
                link.raw_hop4 = t;
            }
            obs_hop4.extend(
                hop4.into_iter()
                    .map(|(t, ms)| (wall - (now - t).as_secs_f64(), ms)),
            );
            let mut s = shared.lock().unwrap();
            for (src, t, ms) in new {
                let sent = wall - (now - t).as_secs_f64();
                match src {
                    "gw" => obs_gw.push((sent, ms)),
                    _ => obs_hop.push((sent, ms)),
                }
                s.raw.push_back(RawPing {
                    wall: sent,
                    src,
                    ms,
                });
            }
            while s.raw.len() > RAW_KEEP {
                s.raw.pop_front();
            }
        }

        if tick.is_multiple_of(ROUTE_CHECK_TICKS) {
            hb.beat(Phase::Route);
            let route = route_now();
            let route_was_available = route_available;
            route_available = route.is_ok();
            match route {
                Ok(r) if r != link.route => {
                    // A different network has a different bottleneck: relearn from scratch.
                    shaper.disable()?;
                    learned.insert(link.key.clone(), link.learned());
                    link = Link::new(r, link.hop_sel, &learned)?;
                    pending = None;
                    up_stretch.end();
                    down_stretch.end();
                    if let Some(o) = obs.as_deref_mut() {
                        o.network(&link.route);
                        o.link(link_detail(&link));
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    // No default route (Wi-Fi off or reassociating): nothing to shape.
                    if route_was_available {
                        eprintln!("pacerilld: {e}; shaping paused");
                    }
                    if let Some(o) = obs.as_deref_mut() {
                        o.shaping_paused(&format!("no default route: {e}"));
                    }
                }
            }
        }
        // Interface counters can remain readable after the default route disappears.
        let rates = route_available.then(|| link.rates());
        let (tx, rx) = match rates {
            Some(Ok(v)) => v,
            failure => {
                shaper.disable()?;
                link.ctrl.reset_cut_feedback();
                link.down.reset_cut_feedback();
                link.samples.clear();
                pending = None;
                down_busy_at = f64::NEG_INFINITY;
                up_stretch.end();
                down_stretch.end();
                busy.store(false, Ordering::Relaxed);
                let mut s = shared.lock().unwrap();
                let mode = s.mode;
                let down_mode = s.down_mode;
                let report = s.reporter.as_ref().map(|r| r.summary());
                let safety_off = s.safety_off.clone();
                if let Some(st) = s.status.as_mut() {
                    st.clear_measurements();
                    st.t = start.elapsed().as_secs_f64();
                    st.wall = wall_now();
                    st.mode = mode;
                    st.down.mode = down_mode;
                    st.report = report;
                    st.safety_off = safety_off;
                }
                drop(s);
                if let Some(Err(e)) = failure {
                    eprintln!("pacerilld: {e}; shaping paused");
                    if let Some(o) = obs.as_deref_mut() {
                        o.shaping_paused("interface counters unreadable");
                    }
                }
                continue;
            }
        };
        hb.beat(Phase::Signal);
        if let Some(o) = obs.as_deref_mut() {
            let sharing = observe_only
                || shared
                    .lock()
                    .unwrap()
                    .reporter
                    .as_ref()
                    .is_some_and(|r| r.summary().enabled);
            path_probe.step(&link, busy.load(Ordering::Relaxed), sharing, o);
        }
        let hop_sel = shared.lock().unwrap().hop_sel;
        if hop_sel != link.hop_sel {
            link.set_hop(hop_sel)?;
            pending = None;
        }
        let answered = |p: &Pinger| {
            p.window(
                Duration::from_millis(3200),
                Duration::from_millis(200),
                LOST_MS,
            )
            .is_none_or(|w| w.answered > 0)
        };
        // An ISP router may stop answering (rate limits, maintenance) while the link works; the
        // gateway is then a weaker but live signal, unlike lifting the cap.
        if link.src == SignalSrc::Hop && !answered(link.signal_pinger()) && answered(&link.pinger) {
            link.fall_back_to_gateway("the ISP hop stopped answering");
            pending = None;
        }
        if link.retry_hop()? {
            pending = None;
            if let Some(o) = obs.as_deref_mut() {
                o.link(link_detail(&link));
            }
        }
        let rtt_of = |p: &Pinger| {
            p.window(
                Duration::from_millis(1200),
                Duration::from_millis(200),
                LOST_MS,
            )
        };
        let win = rtt_of(link.signal_pinger());
        let rtt_lost = win.as_ref().is_some_and(|w| w.ms >= LOST_MS);
        let signal = answered(link.signal_pinger());
        if signal != last_signal {
            eprintln!(
                "pacerilld: {:?} {}",
                link.src,
                if signal {
                    "answers pings again; auto control resumed"
                } else {
                    "stopped answering pings; cap lifted until it answers"
                }
            );
            last_signal = signal;
        }

        let (
            mode,
            down_mode,
            down_target_ms,
            queue_kb,
            target_ms,
            noerror,
            pipe_only,
            autoprobe,
            trial,
        ) = {
            let s = shared.lock().unwrap();
            (
                s.mode,
                s.down_mode,
                s.down_target_ms,
                s.queue_kb,
                s.target_ms,
                s.noerror,
                s.pipe_only,
                s.autoprobe,
                s.trial,
            )
        };
        let (safety_off, report) = {
            let s = shared.lock().unwrap();
            (s.safety_off.clone(), s.reporter.as_ref().map(|r| r.summary()))
        };
        let wall = wall_now();
        let p_up = Params::default();
        let up_busy = tx > p_up.active_min_bps && tx > p_up.ack_ratio * rx;
        let down_busy = rx > DOWN_ON_BPS && rx > Params::download().ack_ratio * tx;
        // Only auto control is compared, and only while the data that the comparison is for is
        // being shared; turning either off ends a comparison under way.
        let sharing = report.as_ref().is_some_and(|r| r.enabled);
        let up_auto = sharing && mode == Mode::Auto;
        let down_auto = up_auto && down_mode == DownMode::Auto;
        #[cfg(debug_assertions)]
        let draw = || shared.lock().unwrap().force_holdout || holdout::draw();
        #[cfg(not(debug_assertions))]
        let draw = holdout::draw;
        let holdout_up = up_stretch.feed(wall, up_busy, || up_auto && draw()) && up_auto;
        let holdout_down = down_stretch.feed(wall, down_busy, || down_auto && draw()) && down_auto;
        busy.store(up_stretch.is_open() || down_stretch.is_open(), Ordering::Relaxed);
        // What the shaper does on this tick; `mode` stays what was asked for, in status too.
        let eff = if holdout_up { Mode::Off } else { mode };
        link.ctrl.set_probe_enabled(autoprobe);
        link.ctrl.set_trial_enabled(trial);
        link.down.set_trial_enabled(trial);
        shaper.set_queue_kb(queue_kb);
        shaper.set_pipe_only(pipe_only);
        shaper.set_noerror(noerror);
        link.ctrl.set_target_ms(target_ms);
        link.down.set_target_ms(down_target_ms);
        if eff != Mode::Auto || !signal {
            link.ctrl.reset_cut_feedback();
        }
        if eff == Mode::Off || down_mode != DownMode::Auto || holdout_down || !signal {
            link.down.reset_cut_feedback();
        }
        let mut st = Status {
            t: (Instant::now() - start).as_secs_f64(),
            wall,
            mode,
            shaping: false,
            signal,
            signal_src: link.src,
            signal_note: link.note.clone(),
            gateway: link.route.gateway.to_string(),
            hop: link.hop.as_ref().map(|(a, _)| a.to_string()),
            gw_rtt_ms: rtt_of(&link.pinger).map(|w| w.ms),
            hop_rtt_ms: link.hop.as_ref().and_then(|(_, p)| rtt_of(p)).map(|w| w.ms),
            iface: link.route.iface.clone(),
            cap_mbps: 0.0,
            queue_kb,
            target_ms,
            noerror,
            tx_mbps: tx / 1e6,
            rx_mbps: rx / 1e6,
            rtt_ms: win.as_ref().map(|w| w.ms),
            base_ms: None,
            q_ms: None,
            margin_ms: None,
            action: None,
            cut_feedback: None,
            base_src: None,
            trial: false,
            paused: false,
            probe_rtt_ms: None,
            probe_drained: None,
            down: DownStatus {
                mode: down_mode,
                cap_mbps: None,
                shaping: false,
                target_ms: down_target_ms,
                base_ms: None,
                margin_ms: None,
                action: None,
                cut_feedback: None,
                trial: false,
            },
            version: env!("CARGO_PKG_VERSION"),
            holdout: holdout_up || holdout_down,
            report,
            safety_off,
        };
        if let Some(pd) = pending.take_if(|pd| Instant::now() >= pd.restored + PROBE_COLLECT) {
            let (mut during, lost) = link.signal_pinger().sent_between(pd.from, pd.to);
            if !during.is_empty() {
                let drained = drained(&during);
                let m = ping::median(&mut during);
                st.probe_rtt_ms = Some(m);
                st.probe_drained = Some(drained);
                if eff == Mode::Auto {
                    link.ctrl.add_probe(pd.t, m, drained);
                }
            }
            if pd.manual {
                let (before_ms, _) = link
                    .signal_pinger()
                    .sent_between(pd.start - Duration::from_secs(1), pd.start);
                let (after_ms, _) = link
                    .signal_pinger()
                    .sent_between(pd.restored, pd.restored + Duration::from_millis(500));
                shared.lock().unwrap().last_probe = Some(Probe {
                    t: pd.t,
                    pause_ms: (pd.restored - pd.start).as_millis() as u64,
                    rate_mbps: pd.rate_mbps,
                    cap_mbps: pd.cap_mbps,
                    before_ms,
                    during_ms: during,
                    during_lost: lost,
                    after_ms,
                    base_ms: pd.base_ms,
                });
            }
        }
        let mut auto_probe = false;
        let mut up_trial_end = None;
        let mut down_trial_end = None;
        let down_cap = match (eff, down_mode) {
            (Mode::Off, _) | (_, DownMode::Off) => None,
            _ if holdout_down => None,
            (_, DownMode::Fixed(mbps)) => Some(mbps * 1e6),
            (_, DownMode::Auto) => Some(match (&win, signal) {
                (Some(w), true) => {
                    let d = link.down.step(&Input {
                        t: st.t,
                        rtt_ms: w.ms,
                        rtt_lost,
                        tx_bps: rx,
                        rx_bps: tx,
                    });
                    st.down.base_ms = Some(d.base_ms);
                    st.down.margin_ms = Some(d.margin_ms);
                    st.down.action = Some(d.action);
                    st.down.cut_feedback = d.cut_feedback;
                    st.down.trial = d.trial;
                    down_trial_end = d.trial_end;
                    d.cap_bps
                }
                (None, _) => link.down.cap(),
                (Some(_), false) => Params::download().cap_max_bps,
            }),
        }
        .map(|c| c.max(DOWN_ACK_FLOOR * tx));
        st.down.cap_mbps = down_cap.map(|c| c / 1e6);
        if down_busy {
            down_busy_at = st.t;
        }
        let down_pipe = down_cap.filter(|_| st.t - down_busy_at < DOWN_HOLD_S && !up_busy);
        st.down.shaping = down_pipe.is_some() && eff != Mode::Off;
        hb.beat(Phase::Shaper);
        if eff != Mode::Off {
            shaper.set_down_cap(down_pipe)?;
        }
        match eff {
            Mode::Off => shaper.disable()?,
            Mode::Fixed(mbps) => {
                shaper.set_cap(mbps * 1e6)?;
                shaper.enable(&link.route.iface)?;
                st.cap_mbps = mbps;
            }
            Mode::Auto => {
                let cap = match (&win, signal) {
                    (Some(w), true) => {
                        let d = link.ctrl.step(&Input {
                            t: st.t,
                            rtt_ms: w.ms,
                            rtt_lost,
                            tx_bps: tx,
                            rx_bps: rx,
                        });
                        st.base_ms = Some(d.base_ms);
                        st.q_ms = Some(d.q_ms);
                        st.margin_ms = Some(d.margin_ms);
                        st.action = Some(d.action);
                        st.cut_feedback = d.cut_feedback;
                        st.base_src = Some(d.base_src);
                        auto_probe = d.probe;
                        st.trial = d.trial;
                        up_trial_end = d.trial_end;
                        d.cap_bps
                    }
                    (None, _) => link.ctrl.cap(),
                    (Some(_), false) => Params::default().cap_max_bps,
                };
                shaper.set_cap(cap)?;
                shaper.enable(&link.route.iface)?;
                st.cap_mbps = cap / 1e6;
            }
        }
        st.shaping = shaper.enabled();
        hb.beat(Phase::Probe);
        let manual_ms = shared.lock().unwrap().probe_ms.take();
        let want = manual_ms.or(auto_probe.then_some((PROBE_AUTO_MS, PROBE_BPS)));
        if let Some((ms, rate_bps)) = want {
            if st.shaping && pending.is_none() {
                let pd = pause(
                    shaper,
                    link.signal_pinger(),
                    st.cap_mbps * 1e6,
                    rate_bps,
                    ms,
                    st.t,
                    st.base_ms,
                    manual_ms.is_some(),
                )?;
                link.ctrl.note_pause((pd.restored - start).as_secs_f64());
                pending = Some(pd);
                st.paused = true;
            } else if manual_ms.is_some() {
                eprintln!("pacerilld: probe skipped: not shaping or a pause is pending");
            }
        }
        if let Some(f) = trace.as_deref_mut() {
            serde_json::to_writer(&mut *f, &st)?;
            f.write_all(b"\n")?;
        }
        hb.beat(Phase::Observe);
        if let Some(o) = obs.as_deref_mut() {
            o.feed(&Tick {
                wall: st.wall,
                mode: mode_name(st.mode),
                shaping: st.shaping,
                signal: st.signal,
                src: match st.signal_src {
                    SignalSrc::Hop => "hop",
                    SignalSrc::Gateway => "gateway",
                },
                hop_why: link.hop_why,
                cap_mbps: st.cap_mbps,
                tx_mbps: st.tx_mbps,
                rx_mbps: st.rx_mbps,
                rtt_ms: st.rtt_ms,
                rtt_complete: win.as_ref().is_some_and(|w| w.lost == 0),
                rtt_lost,
                base_ms: st.base_ms,
                q_ms: st.q_ms,
                margin_ms: st.margin_ms,
                action: st.action,
                cut_feedback: st.cut_feedback,
                trial: st.trial,
                trial_end: up_trial_end,
                base_src: st.base_src,
                paused: st.paused,
                probe_rtt_ms: st.probe_rtt_ms,
                probe_drained: st.probe_drained,
                late_ms,
                target_ms: st.target_ms,
                gw_pings: obs_gw,
                hop_pings: obs_hop,
                hop4_pings: obs_hop4,
                down_busy,
                down_shaping: st.down.shaping,
                down_cap_mbps: st.down.cap_mbps,
                down_base_ms: st.down.base_ms,
                down_margin_ms: st.down.margin_ms,
                down_action: st.down.action,
                down_cut_feedback: st.down.cut_feedback,
                down_trial: st.down.trial,
                down_trial_end,
                down_target_ms,
                holdout_up,
                holdout_down,
            });
        }
        shared.lock().unwrap().status = Some(st);
    }
    Ok(false)
}

/// Pings of a pause (in send order) that no longer fall: the queues ahead had emptied, so the RTT
/// is the baseline. A queue at the line can outlast the pause: uploading to speed.cloudflare.com
/// (~175 Mbps through a queue past the router), 50 ms pauses read the first ISP hop at 11–93 ms
/// against 8 ms idle (bench/data/cf_auto_hop_2.json). One reply says nothing about the trend.
fn drained(pings: &[f64]) -> bool {
    const FALL_MS: f64 = 1.0;
    pings.len() >= 2 && pings[pings.len() - 1] >= pings[0] - FALL_MS
}

/// Holds the upload at PROBE_BPS for `ms` while pinging the signal every PROBE_GAP; blocks only
/// for the pause itself.
fn pause(
    shaper: &mut Shaper,
    pinger: &Pinger,
    cap_bps: f64,
    rate_bps: f64,
    ms: u64,
    t: f64,
    base_ms: Option<f64>,
    manual: bool,
) -> io::Result<Pending> {
    let start = Instant::now();
    shaper.set_cap(rate_bps)?;
    let end = start + Duration::from_millis(ms);
    thread::sleep(PROBE_DRAIN);
    let from = Instant::now();
    while Instant::now() + PROBE_GAP / 2 < end {
        pinger.ping_now();
        thread::sleep(PROBE_GAP.min(end.saturating_duration_since(Instant::now())));
    }
    let to = Instant::now();
    shaper.set_cap(cap_bps)?;
    Ok(Pending {
        t,
        start,
        from,
        to,
        restored: Instant::now(),
        cap_mbps: cap_bps / 1e6,
        rate_mbps: rate_bps / 1e6,
        base_ms,
        manual,
    })
}

fn serve_ctl(path: &str, group: Option<&str>, shared: Arc<Mutex<Shared>>) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(path)?;
    // The bench runs as the invoking user, not root.
    if let (Ok(uid), Ok(gid)) = (std::env::var("SUDO_UID"), std::env::var("SUDO_GID")) {
        let (uid, gid) = (uid.parse().ok(), gid.parse().ok());
        std::os::unix::fs::chown(path, uid, gid)?;
    }
    let mut mode = 0o600;
    if let Some(name) = group {
        let c = std::ffi::CString::new(name).map_err(io::Error::other)?;
        // getgrnam's result is static storage, read at once before any other call.
        let gr = unsafe { libc::getgrnam(c.as_ptr()) };
        if gr.is_null() {
            return Err(io::Error::other(format!("--ctl-group: no group {name}")));
        }
        std::os::unix::fs::chown(path, None, Some(unsafe { (*gr).gr_gid }))?;
        mode = 0o660;
    }
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    thread::spawn(move || {
        for conn in listener.incoming() {
            let conn = match conn {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("pacerilld: ctl accept: {e}");
                    continue;
                }
            };
            if let Err(e) = handle_ctl(conn, &shared) {
                eprintln!("pacerilld: ctl: {e}");
            }
        }
    });
    Ok(())
}

fn handle_ctl(conn: UnixStream, shared: &Mutex<Shared>) -> io::Result<()> {
    conn.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut line = String::new();
    BufReader::new(&conn).read_line(&mut line)?;
    let words: Vec<&str> = line.split_whitespace().collect();
    let observe_only = shared.lock().unwrap().observe_only;
    let reply = match words.as_slice() {
        [cmd, ..] if observe_only && !matches!(*cmd, "status" | "raw" | "dn" | "lastprobe") => {
            serde_json::json!({ "error": "observation-only: nothing can be changed" }).to_string()
        }
        ["status"] => serde_json::to_string(&shared.lock().unwrap().status)?,
        ["raw"] => {
            let raw: Vec<RawPing> = shared.lock().unwrap().raw.drain(..).collect();
            serde_json::to_string(&raw)?
        }
        ["dn"] => match shaper::flows() {
            Ok(f) => serde_json::json!({ "flows": f }).to_string(),
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        },
        ["mode", rest @ ..] => match parse_mode(rest) {
            Ok(m) => {
                let mut s = shared.lock().unwrap();
                s.mode = m;
                // Choosing a mode is the way back from a safety stop.
                if s.safety_off.take().is_some() {
                    eprintln!("pacerilld: safety stop cleared");
                }
                drop(s);
                watchdog::clear_trips(Path::new(watchdog::TRIPS_FILE))?;
                eprintln!("pacerilld: mode {m:?}");
                r#"{"ok":true}"#.to_string()
            }
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        },
        // dnctl rejects queues above 1 MB ("queue size must be < 1MB", exit 65), and a rejected
        // config stops the daemon with shaping removed, so refuse it here instead.
        ["queue", v] => match v.parse::<u32>() {
            Ok(kb) if (16..=1024).contains(&kb) => {
                shared.lock().unwrap().queue_kb = kb;
                eprintln!("pacerilld: queue {kb} KB");
                r#"{"ok":true}"#.to_string()
            }
            _ => serde_json::json!({ "error": "queue must be 16–1024 KB" }).to_string(),
        },
        ["hop", v] => {
            let sel = match *v {
                "auto" => Some(HopSel::Auto),
                "off" => Some(HopSel::Off),
                a => a.parse().ok().map(HopSel::Addr),
            };
            match sel {
                Some(sel) => {
                    shared.lock().unwrap().hop_sel = sel;
                    eprintln!("pacerilld: hop {v}");
                    r#"{"ok":true}"#.to_string()
                }
                None => {
                    serde_json::json!({ "error": "hop auto | off | <IPv6 address>" }).to_string()
                }
            }
        }
        ["noerror", v @ ("on" | "off")] => {
            shared.lock().unwrap().noerror = *v == "on";
            eprintln!("pacerilld: noerror {v}");
            r#"{"ok":true}"#.to_string()
        }
        ["sched", v @ ("pipe" | "wfq")] => {
            shared.lock().unwrap().pipe_only = *v == "pipe";
            eprintln!("pacerilld: sched {v}");
            r#"{"ok":true}"#.to_string()
        }
        ["probe", v, rest @ ..] if rest.len() <= 1 => {
            let rate = rest
                .first()
                .map_or(Ok(PROBE_BPS / 1e6), |r| r.parse::<f64>());
            match (v.parse::<u64>(), rate) {
                (Ok(ms), Ok(mbps))
                    if (30..=1000).contains(&ms) && (1.0..=500.0).contains(&mbps) =>
                {
                    shared.lock().unwrap().probe_ms = Some((ms, mbps * 1e6));
                    r#"{"ok":true}"#.to_string()
                }
                _ => serde_json::json!({ "error": "probe <30–1000 ms> [1–500 Mbps]" }).to_string(),
            }
        }
        ["down", "target", v] => match v.parse::<f64>() {
            Ok(ms) if (0.5..=100.0).contains(&ms) => {
                shared.lock().unwrap().down_target_ms = ms;
                eprintln!("pacerilld: down target {ms} ms");
                r#"{"ok":true}"#.to_string()
            }
            _ => serde_json::json!({ "error": "down target must be 0.5–100 ms" }).to_string(),
        },
        ["down", rest @ ..] => {
            let m = match rest {
                ["auto"] => Ok(DownMode::Auto),
                ["off"] => Ok(DownMode::Off),
                ["fixed", v] => match v.parse::<f64>() {
                    Ok(mbps) if (1.0..=4000.0).contains(&mbps) => Ok(DownMode::Fixed(mbps)),
                    _ => Err("fixed download cap must be 1–4000 Mbps"),
                },
                _ => Err("down auto | off | fixed <Mbps>"),
            };
            match m {
                Ok(m) => {
                    shared.lock().unwrap().down_mode = m;
                    eprintln!("pacerilld: down {m:?}");
                    r#"{"ok":true}"#.to_string()
                }
                Err(e) => serde_json::json!({ "error": e }).to_string(),
            }
        }
        ["autoprobe", v @ ("on" | "off")] => {
            shared.lock().unwrap().autoprobe = *v == "on";
            eprintln!("pacerilld: autoprobe {v}");
            r#"{"ok":true}"#.to_string()
        }
        ["trial", v @ ("on" | "off")] => {
            shared.lock().unwrap().trial = *v == "on";
            eprintln!("pacerilld: trial {v}");
            r#"{"ok":true}"#.to_string()
        }
        ["lastprobe"] => serde_json::to_string(&shared.lock().unwrap().last_probe)?,
        ["report", v @ ("on" | "off")] | ["report", v @ "on", "download-apps"] => {
            let r = shared.lock().unwrap().reporter.clone();
            match r {
                Some(r) => match r.set(*v == "on", words.len() == 3, wall_now()) {
                    Ok(()) => {
                        eprintln!("pacerilld: usage data {v}");
                        r#"{"ok":true}"#.to_string()
                    }
                    Err(e) => serde_json::json!({ "error": format!("report {v}: {e}") }).to_string(),
                },
                None => serde_json::json!({ "error": "usage data needs a daemon that shapes and logs observations (--observe)" }).to_string(),
            }
        }
        #[cfg(debug_assertions)]
        ["stall", v] => match v.parse::<f64>() {
            Ok(sec) if (0.0..=60.0).contains(&sec) => {
                shared.lock().unwrap().stall_s = Some(sec);
                r#"{"ok":true}"#.to_string()
            }
            _ => serde_json::json!({ "error": "stall <0–60 s>" }).to_string(),
        },
        #[cfg(debug_assertions)]
        ["holdout", v @ ("next" | "random")] => {
            shared.lock().unwrap().force_holdout = *v == "next";
            r#"{"ok":true}"#.to_string()
        },
        ["target", v] => match v.parse::<f64>() {
            Ok(ms) if (0.5..=100.0).contains(&ms) => {
                shared.lock().unwrap().target_ms = ms;
                eprintln!("pacerilld: target {ms} ms");
                r#"{"ok":true}"#.to_string()
            }
            _ => serde_json::json!({ "error": "target must be 0.5–100 ms" }).to_string(),
        },
        _ => serde_json::json!({ "error": format!("unknown command {line:?}") }).to_string(),
    };
    (&conn).write_all(reply.as_bytes())?;
    (&conn).write_all(b"\n")
}

fn ctl_client(args: &[String]) -> io::Result<()> {
    let mut args = args.to_vec();
    let default = if std::path::Path::new(DAEMON_CTL).exists() {
        DAEMON_CTL
    } else {
        DEFAULT_CTL
    };
    let path = take_opt(&mut args, "--ctl")?.unwrap_or_else(|| default.into());
    if args.is_empty() {
        return Err(io::Error::other(USAGE));
    }
    let mut s = UnixStream::connect(&path)
        .map_err(|e| io::Error::other(format!("{path}: {e} (is pacerilld running?)")))?;
    s.write_all(format!("{}\n", args.join(" ")).as_bytes())?;
    let mut out = String::new();
    s.read_to_string(&mut out)?;
    print!("{out}");
    Ok(())
}
