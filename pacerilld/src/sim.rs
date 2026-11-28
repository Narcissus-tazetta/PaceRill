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

/// What the world does at time t: true base RTT (ms), whether a bulk upload wants to send,
/// download rate (Mbps) and the extra delay that download puts on the path (ms).
struct World {
    base: f64,
    upload: bool,
    down: f64,
    down_delay: f64,
}

struct Row {
    t: f64,
    cap: f64,
    tx: f64,
    excess: f64,
    base_est: f64,
    margin: f64,
    probe: bool,
}

fn simulate(dur: f64, world: impl Fn(f64) -> World) -> Vec<Row> {
    simulate_with(Params::default(), dur, world)
}

fn simulate_with(params: Params, dur: f64, world: impl Fn(f64) -> World) -> Vec<Row> {
    let mut c = Controller::new(params);
    let mut rng = Rng(1);
    let (mut txs, mut rtts) = (Vec::new(), Vec::new());
    let mut rows = Vec::new();
    let mut t = 0.0;
    let mut pending: Option<f64> = None;
    while t < dur {
        let w = world(t);
        if let Some(pt) = pending.take() {
            c.add_probe(pt, w.base + 0.4 + 0.4 * rng.gauss(), true);
        }
        let cap = c.cap() / 1e6;
        let paused = rows.last().is_some_and(|r: &Row| r.probe);
        let tx_now = if !w.upload {
            0.3
        } else if paused {
            0.0
        } else {
            (0.9 * cap).min(LINK_MBPS)
        };
        let rtt_now = w.base
            + queue_ms(tx_now) * if w.upload { 1.0 } else { 0.0 }
            + w.down_delay
            + 0.3 * rng.gauss();
        txs.push(tx_now);
        rtts.push(rtt_now);
        let n = txs.len().min(5);
        let tx = txs[txs.len() - n..].iter().sum::<f64>() / n as f64;
        let mut last: Vec<f64> = rtts[rtts.len() - n..].to_vec();
        last.sort_by(|a, b| a.total_cmp(b));
        let rtt = last[n / 2];
        let d = c.step(&Input {
            t,
            rtt_ms: rtt,
            // ACKs of the download count as upload bytes on the interface (~2.5%)
            tx_bps: (tx + 0.025 * w.down) * 1e6,
            rx_bps: (w.down + 0.03 * tx) * 1e6,
        });
        rows.push(Row {
            t,
            cap: d.cap_bps / 1e6,
            tx: tx_now,
            excess: rtt_now - w.base,
            base_est: d.base_ms,
            margin: d.margin_ms,
            probe: d.probe,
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
