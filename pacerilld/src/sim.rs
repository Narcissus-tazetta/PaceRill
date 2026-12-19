//! Offline scenarios for the auto controller against a toy link, run with
//! `cargo test sim -- --ignored --nocapture`.
//!
//! The link model is a guess shaped after home measurements (ch44, 2026-11-20), not a fit:
//! the bottleneck carries ~180 Mbps, gateway RTT rises gently while TCP is paced below it and
//! jumps past ~170 Mbps, a TCP flow through dummynet fills ~90% of the cap, and the daemon sees
//! 1 s averages of both rate and RTT. A pause asked for by the controller reads the true base
//! +0.4 ms with noise (50 ms pauses at home: median 3.6 ms vs 3.2 idle) and costs 0.2 s of upload.

use crate::control::{Controller, Input, Params};

const DT: f64 = 0.2;
const LINK_MBPS: f64 = 180.0;

/// Queueing delay at the bottleneck for a given upload rate (Mbps → ms).
fn queue_ms(tx: f64) -> f64 {
    const PTS: [(f64, f64); 7] = [
        (0.0, 0.0),
        (10.0, 2.2),
        (120.0, 2.8),
        (150.0, 4.0),
        (165.0, 6.0),
        (175.0, 15.0),
        (180.0, 27.0),
    ];
    let tx = tx.min(LINK_MBPS);
    for w in PTS.windows(2) {
        let ((x0, y0), (x1, y1)) = (w[0], w[1]);
        if tx <= x1 {
            return y0 + (y1 - y0) * (tx - x0) / (x1 - x0);
        }
    }
    unreachable!()
}

struct Rng(u64);
impl Rng {
    /// Roughly normal (sum of uniforms), deterministic so runs compare across code changes.
    fn gauss(&mut self) -> f64 {
        let mut s = 0.0;
        for _ in 0..4 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            s += (self.0 >> 11) as f64 / (1u64 << 53) as f64;
        }
        (s - 2.0) * 1.73
    }
}

/// What the world does at time t: true base RTT (ms), the bottleneck's rate (Mbps), whether a
/// bulk upload wants to send, download rate (Mbps) and the extra delay that download or anyone
/// else puts on the path (ms).
struct World {
    base: f64,
    link: f64,
    upload: bool,
    down: f64,
    down_delay: f64,
}

struct Row {
    t: f64,
    cap: f64,
    tx: f64,
    excess: f64,
    /// The part of `excess` our upload causes.
    own: f64,
    base_est: f64,
    margin: f64,
    probe: bool,
    trial: bool,
}

fn simulate(dur: f64, world: impl Fn(f64) -> World) -> Vec<Row> {
    simulate_with(Params::default(), dur, world)
}

fn simulate_with(params: Params, dur: f64, world: impl Fn(f64) -> World) -> Vec<Row> {
    simulate_seeded(params, 1, dur, world)
}

fn simulate_seeded(params: Params, seed: u64, dur: f64, world: impl Fn(f64) -> World) -> Vec<Row> {
    simulate_gated(params, seed, dur, false, world)
}

/// `gate`: the transfer is a download, held to the cap only while the 1 s rate is above 20 Mbps
/// and for 3 s after (main.rs DOWN_ON_BPS, DOWN_HOLD_S).
fn simulate_gated(
    params: Params,
    seed: u64,
    dur: f64,
    gate: bool,
    world: impl Fn(f64) -> World,
) -> Vec<Row> {
    let mut busy_at = f64::NEG_INFINITY;
    let mut c = Controller::new(params);
    let mut rng = Rng(seed);
    let (mut txs, mut rtts) = (Vec::new(), Vec::new());
    let mut rows = Vec::new();
    let mut t = 0.0;
    let mut pending: Option<f64> = None;
    // The decision's cap, which a trial raises above the learned `Controller::cap`.
    let mut applied = c.cap();
    while t < dur {
        let w = world(t);
        if let Some(pt) = pending.take() {
            c.add_probe(pt, w.base + 0.4 + 0.4 * rng.gauss(), true);
        }
        let cap = applied / 1e6;
        let paused = rows.last().is_some_and(|r: &Row| r.probe);
        let tx_now = if !w.upload {
            0.3
        } else if paused {
            0.0
        } else if gate && t - busy_at >= 3.0 {
            w.link
        } else {
            (0.9 * cap).min(w.link)
        };
        // The curve is stretched to the link's rate: a slow link queues at a lower rate.
        let own = if w.upload {
            queue_ms(tx_now * LINK_MBPS / w.link)
        } else {
            0.0
        };
        let rtt_now = w.base + own + w.down_delay + 0.3 * rng.gauss();
        txs.push(tx_now);
        rtts.push(rtt_now);
        let n = txs.len().min(5);
        let tx = txs[txs.len() - n..].iter().sum::<f64>() / n as f64;
        if tx > 20.0 {
            busy_at = t;
        }
        let mut last: Vec<f64> = rtts[rtts.len() - n..].to_vec();
        last.sort_by(|a, b| a.total_cmp(b));
        let rtt = last[n / 2];
        let d = c.step(&Input {
            t,
            rtt_ms: rtt,
            rtt_lost: false,
            // ACKs of the download count as upload bytes on the interface (~2.5%)
            tx_bps: (tx + 0.025 * w.down) * 1e6,
            rx_bps: (w.down + 0.03 * tx) * 1e6,
        });
        applied = d.cap_bps;
        rows.push(Row {
            t,
            cap: d.cap_bps / 1e6,
            tx: tx_now,
            excess: rtt_now - w.base,
            own,
            base_est: d.base_ms,
            margin: d.margin_ms,
            probe: d.probe,
            trial: d.trial,
        });
        if d.probe {
            pending = Some(t);
        }
        t += DT;
    }
    rows
}

fn print(name: &str, rows: &[Row], every: f64) {
    println!("\n== {name}");
    println!("    t    cap     tx  excess  base_est  margin  probes");
    let k = (every / DT).round() as usize;
    for chunk in rows.chunks(k) {
        let m = |f: fn(&Row) -> f64| chunk.iter().map(f).sum::<f64>() / chunk.len() as f64;
        println!(
            "{:5.0} {:6.1} {:6.1} {:7.1} {:9.2} {:7.2} {:7}",
            chunk[0].t,
            m(|r| r.cap),
            m(|r| r.tx),
            m(|r| r.excess),
            m(|r| r.base_est),
            m(|r| r.margin),
            chunk.iter().filter(|r| r.probe).count()
        );
    }
}

const IDLE: f64 = 3.3;

fn plain(t: f64, up_from: f64) -> World {
    World {
        base: IDLE,
        link: LINK_MBPS,
        upload: t >= up_from,
        down: 0.0,
        down_delay: 0.0,
    }
}

#[test]
#[ignore]
fn sim() {
    print(
        "A: steady link, 5 min idle then 10 min upload",
        &simulate(900.0, |t| plain(t, 300.0)),
        30.0,
    );

    print(
        "B: base +5 ms from 8 min (3 min into the upload), lasting",
        &simulate(1200.0, |t| World {
            base: if t >= 480.0 { IDLE + 5.0 } else { IDLE },
            ..plain(t, 300.0)
        }),
        30.0,
    );

    print(
        "C: base +5 ms for 60 s during the upload",
        &simulate(900.0, |t| World {
            base: if (480.0..540.0).contains(&t) {
                IDLE + 5.0
            } else {
                IDLE
            },
            ..plain(t, 300.0)
        }),
        30.0,
    );

    print(
        "D: base 8.3 ms while idle (busy Wi-Fi), back to 3.3 when the upload starts",
        &simulate(900.0, |t| World {
            base: if t < 300.0 { IDLE + 5.0 } else { IDLE },
            ..plain(t, 300.0)
        }),
        30.0,
    );

    print(
        "E: 5 min of a 300 Mbps download (+15 ms) before the upload",
        &simulate(900.0, |t| World {
            down: if t < 300.0 { 300.0 } else { 0.0 },
            down_delay: if t < 300.0 { 15.0 } else { 0.0 },
            ..plain(t, 300.0)
        }),
        30.0,
    );

    print(
        "F: 1 min idle, then 25 min of the same 300 Mbps download, then upload",
        &simulate(2100.0, |t| World {
            down: if (60.0..1560.0).contains(&t) {
                300.0
            } else {
                0.0
            },
            down_delay: if (60.0..1560.0).contains(&t) {
                15.0
            } else {
                0.0
            },
            ..plain(t, 1560.0)
        }),
        60.0,
    );
}

/// Pauses cost upload and each one risks the game-like stream, so compare how many each
/// `probe_stuck_ticks` asks for against how long a real rise of the link's delay goes uncorrected.
#[test]
#[ignore]
fn sim_stuck() {
    type Scenario = (&'static str, f64, f64, fn(f64) -> World);
    let scenarios: [Scenario; 4] = [
        ("A steady", 900.0, 300.0, |t| plain(t, 300.0)),
        ("B +5 lasting", 1200.0, 300.0, |t| World {
            base: if t >= 480.0 { IDLE + 5.0 } else { IDLE },
            ..plain(t, 300.0)
        }),
        ("C +5 for 60 s", 900.0, 300.0, |t| World {
            base: if (480.0..540.0).contains(&t) {
                IDLE + 5.0
            } else {
                IDLE
            },
            ..plain(t, 300.0)
        }),
        ("B2 +2 lasting", 1200.0, 300.0, |t| World {
            base: if t >= 480.0 { IDLE + 2.0 } else { IDLE },
            ..plain(t, 300.0)
        }),
    ];
    println!("scenario        stuck  pauses  tx_mbps  excess  excess_after_change(60s)");
    for (name, dur, up, world) in scenarios {
        for stuck in [10, 15, 25, 50, u32::MAX] {
            let rows = simulate_with(
                Params {
                    probe_stuck_ticks: stuck,
                    ..Params::default()
                },
                dur,
                world,
            );
            let up_rows: Vec<&Row> = rows.iter().filter(|r| r.t >= up).collect();
            let n = up_rows.len() as f64;
            let after: Vec<&Row> = rows
                .iter()
                .filter(|r| (480.0..540.0).contains(&r.t))
                .collect();
            println!(
                "{:15} {:>5} {:7} {:8.1} {:7.2} {:7.2}",
                name,
                if stuck == u32::MAX {
                    "off".to_string()
                } else {
                    stuck.to_string()
                },
                up_rows.iter().filter(|r| r.probe).count(),
                up_rows.iter().map(|r| r.tx).sum::<f64>() / n,
                up_rows.iter().map(|r| r.excess).sum::<f64>() / n,
                after.iter().map(|r| r.excess).sum::<f64>() / after.len() as f64,
            );
        }
    }
}

/// Someone else's delay: from `from` on, a burst of `ms` for `len` seconds once per `every`
/// seconds, at a place in the slot that moves from slot to slot.
fn bursts(t: f64, from: f64, every: f64, len: f64, ms: f64) -> f64 {
    if t < from {
        return 0.0;
    }
    let slot = (t / every).floor();
    let place = (slot * 0.618_034).fract() * (every - len);
    if (place..place + len).contains(&(t - slot * every)) {
        ms
    } else {
        0.0
    }
}

/// Trials of a higher cap, on and off: links where delay that is not ours pins the cap, and links
/// where the low cap is right (a trial only adds delay there). 60 s idle, 60 s of calm upload, then
/// 10 min of the condition; medians over 5 noise seeds.
#[test]
#[ignore]
fn sim_trial() {
    type Scenario = (&'static str, fn(f64) -> World);
    const AT: f64 = 120.0;
    let scenarios: [Scenario; 11] = [
        ("A steady", |t| plain(t, 60.0)),
        ("G rough 60 s, then mild bursts", |t| World {
            down_delay: if t < AT + 60.0 {
                bursts(t, AT, 2.0, 1.0, 30.0)
            } else {
                bursts(t, AT, 4.0, 0.8, 9.0)
            },
            ..plain(t, 60.0)
        }),
        ("H bursts 1 s / 3 s, 10 ms", |t| World {
            down_delay: bursts(t, AT, 3.0, 1.0, 10.0),
            ..plain(t, 60.0)
        }),
        ("H2 bursts 1 s / 5 s, 20 ms", |t| World {
            down_delay: bursts(t, AT, 5.0, 1.0, 20.0),
            ..plain(t, 60.0)
        }),
        // The next four pin the cap far below the link, as seen away from home.
        ("P1 bursts 1.4 s / 2 s, 12 ms", |t| World {
            down_delay: bursts(t, AT, 2.0, 1.4, 12.0),
            ..plain(t, 60.0)
        }),
        ("P2 bursts 1.12 s / 1.6 s, 12 ms", |t| World {
            down_delay: bursts(t, AT, 1.6, 1.12, 12.0),
            ..plain(t, 60.0)
        }),
        ("P3 bursts 0.84 s / 1.2 s, 12 ms", |t| World {
            down_delay: bursts(t, AT, 1.2, 0.84, 12.0),
            ..plain(t, 60.0)
        }),
        ("P4 2 min of P1, then calm", |t| World {
            down_delay: if t < AT + 120.0 {
                bursts(t, AT, 2.0, 1.4, 12.0)
            } else {
                bursts(t, AT, 4.0, 0.8, 9.0)
            },
            ..plain(t, 60.0)
        }),
        ("I link drops to 25 Mbps", |t| World {
            link: if t >= AT { 25.0 } else { LINK_MBPS },
            ..plain(t, 60.0)
        }),
        ("I2 25 Mbps for 2 min", |t| World {
            link: if (AT..AT + 120.0).contains(&t) {
                25.0
            } else {
                LINK_MBPS
            },
            ..plain(t, 60.0)
        }),
        ("I3 60 Mbps", |t| World {
            link: if t >= AT { 60.0 } else { LINK_MBPS },
            ..plain(t, 60.0)
        }),
    ];
    println!(
        "{:32} {:>5} {:>8} {:>9} {:>9} {:>9} {:>9} {:>7} {:>8}",
        "scenario",
        "trial",
        "tx_mbps",
        "excess_md",
        "own_mean",
        "own_p95",
        "own_p99",
        "trials",
        "in_trial%"
    );
    for (name, world) in scenarios {
        for on in [false, true] {
            let mut cols: Vec<[f64; 7]> = (1..=5)
                .map(|seed| {
                    let params = Params {
                        trial_enabled: on,
                        ..Params::default()
                    };
                    let rows = simulate_seeded(params, seed, 720.0, world);
                    let w: Vec<&Row> = rows.iter().filter(|r| r.t >= AT).collect();
                    let n = w.len() as f64;
                    let q = |f: fn(&Row) -> f64, at: f64| {
                        let mut v: Vec<f64> = w.iter().map(|r| f(r)).collect();
                        v.sort_by(|a, b| a.total_cmp(b));
                        v[((v.len() - 1) as f64 * at) as usize]
                    };
                    [
                        w.iter().map(|r| r.tx).sum::<f64>() / n,
                        q(|r| r.excess, 0.5),
                        w.iter().map(|r| r.own).sum::<f64>() / n,
                        q(|r| r.own, 0.95),
                        q(|r| r.own, 0.99),
                        w.windows(2).filter(|p| !p[0].trial && p[1].trial).count() as f64,
                        100.0 * w.iter().filter(|r| r.trial).count() as f64 / n,
                    ]
                })
                .collect();
            let med: Vec<f64> = (0..7)
                .map(|k| {
                    cols.sort_by(|a, b| a[k].total_cmp(&b[k]));
                    cols[2][k]
                })
                .collect();
            println!(
                "{:32} {:>5} {:8.1} {:9.2} {:9.2} {:9.2} {:9.2} {:7.0} {:8.1}",
                name,
                if on { "on" } else { "off" },
                med[0],
                med[1],
                med[2],
                med[3],
                med[4],
                med[5],
                med[6]
            );
        }
    }
}

/// Trials on downloads, on and off: a delay that stays whatever the cap (a user's download sat at
/// the floor for 7 min while the gateway RTT switched between ~2 and ~16 ms), and slow links, where
/// the low cap is right. The upload's queue curve stands in for the download's.
#[test]
#[ignore]
fn sim_down_trial() {
    type Scenario = (&'static str, fn(f64) -> World);
    const AT: f64 = 120.0;
    fn far(t: f64, on: f64, off: f64) -> f64 {
        if t >= AT && (t - AT) % (on + off) < on {
            14.0
        } else {
            0.0
        }
    }
    fn slow(t: f64, mbps: f64) -> f64 {
        if t >= AT { mbps } else { LINK_MBPS }
    }
    let scenarios: [Scenario; 7] = [
        ("steady", |t| plain(t, 60.0)),
        ("+14 ms lasting", |t| World {
            down_delay: far(t, 1e9, 0.0),
            ..plain(t, 60.0)
        }),
        ("+14 ms 100 s, calm 15 s", |t| World {
            down_delay: far(t, 100.0, 15.0),
            ..plain(t, 60.0)
        }),
        ("bursts 1.4 s / 2 s, 12 ms", |t| World {
            down_delay: bursts(t, AT, 2.0, 1.4, 12.0),
            ..plain(t, 60.0)
        }),
        ("link 25 Mbps", |t| World {
            link: slow(t, 25.0),
            ..plain(t, 60.0)
        }),
        ("link 60 Mbps", |t| World {
            link: slow(t, 60.0),
            ..plain(t, 60.0)
        }),
        ("link 25 Mbps and +14 ms", |t| World {
            link: slow(t, 25.0),
            down_delay: far(t, 1e9, 0.0),
            ..plain(t, 60.0)
        }),
    ];
    println!(
        "{:26} {:>5} {:>7} {:>9} {:>9} {:>8} {:>8} {:>9}",
        "scenario", "trial", "mbps", "excess_md", "own_mean", "own_p95", "own_p99", "in_trial%"
    );
    for (name, world) in scenarios {
        for on in [false, true] {
            let mut cols: Vec<[f64; 6]> = (1..=5)
                .map(|seed| {
                    let params = Params {
                        trial_enabled: on,
                        target_ms: 7.0,
                        ..Params::download()
                    };
                    let rows = simulate_gated(params, seed, 720.0, true, world);
                    let w: Vec<&Row> = rows.iter().filter(|r| r.t >= AT).collect();
                    let n = w.len() as f64;
                    let q = |f: fn(&Row) -> f64, at: f64| {
                        let mut v: Vec<f64> = w.iter().map(|r| f(r)).collect();
                        v.sort_by(|a, b| a.total_cmp(b));
                        v[((v.len() - 1) as f64 * at) as usize]
                    };
                    [
                        w.iter().map(|r| r.tx).sum::<f64>() / n,
                        q(|r| r.excess, 0.5),
                        w.iter().map(|r| r.own).sum::<f64>() / n,
                        q(|r| r.own, 0.95),
                        q(|r| r.own, 0.99),
                        100.0 * w.iter().filter(|r| r.trial).count() as f64 / n,
                    ]
                })
                .collect();
            let med: Vec<f64> = (0..6)
                .map(|k| {
                    cols.sort_by(|a, b| a[k].total_cmp(&b[k]));
                    cols[2][k]
                })
                .collect();
            println!(
                "{:26} {:>5} {:7.1} {:9.2} {:9.2} {:8.2} {:8.2} {:9.1}",
                name,
                if on { "on" } else { "off" },
                med[0],
                med[1],
                med[2],
                med[3],
                med[4],
                med[5]
            );
        }
    }
}
