//! Watchdog: a control loop that stops ticking would leave the last cap in force with nobody
//! watching the delay. After STALL without a tick, the pf rules and dummynet pipes of both
//! directions are removed and the daemon exits for launchd to start it again. A loop that keeps
//! stalling (TRIPS_TO_STOP within TRIP_WINDOW_S) starts with control off and says why
//! (`safety_off`), until a mode is chosen again or the Mac restarts.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub const STALL: Duration = Duration::from_secs(5);
/// macOS empties /var/run at startup, so a restart forgets old stalls.
pub const TRIPS_FILE: &str = "/var/run/pacerill-watchdog.json";
const TRIP_WINDOW_S: f64 = 3600.0;
const TRIPS_TO_STOP: usize = 3;
/// Exit even if removing the rules hangs too (the stall may be a hanging pfctl).
const CLEANUP_WAIT: Duration = Duration::from_secs(3);
/// launchd restarts the daemon whatever the exit code; this one says it was the watchdog.
const EXIT_CODE: i32 = 70;

/// Where the loop was when it last reported, named in the log and in `safety_off`.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u8)]
pub enum Phase {
    Tick,
    Route,
    Signal,
    Shaper,
    Probe,
    Observe,
}

const PHASES: [&str; 6] = ["tick", "route", "signal", "shaper", "probe", "observe"];

pub struct Heartbeat {
    base: Instant,
    /// Milliseconds since `base` of the last beat; 0 until the loop's first tick.
    last_ms: AtomicU64,
    phase: AtomicU8,
}

impl Heartbeat {
    pub fn new() -> Arc<Heartbeat> {
        Arc::new(Heartbeat {
            base: Instant::now(),
            last_ms: AtomicU64::new(0),
            phase: AtomicU8::new(Phase::Tick as u8),
        })
    }

    /// The loop is alive and about to do `phase`.
    pub fn beat(&self, phase: Phase) {
        // Instant is CLOCK_UPTIME_RAW on macOS: it stands still while the Mac sleeps, so waking up
        // does not read as a stall.
        let ms = self.base.elapsed().as_millis() as u64;
        self.last_ms.store(ms.max(1), Ordering::Relaxed);
        self.phase.store(phase as u8, Ordering::Relaxed);
    }

    /// How long since the last beat, and in which phase; None before the first.
    fn stalled(&self) -> Option<(Duration, &'static str)> {
        let last = self.last_ms.load(Ordering::Relaxed);
        if last == 0 {
            return None;
        }
        let age = self
            .base
            .elapsed()
            .saturating_sub(Duration::from_millis(last));
        Some((age, PHASES[self.phase.load(Ordering::Relaxed) as usize]))
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Trip {
    pub wall: f64,
    pub phase: String,
}

pub fn read_trips(path: &Path) -> io::Result<Vec<Trip>> {
    match fs::read(path) {
        Ok(b) => serde_json::from_slice(&b)
            .map_err(|e| io::Error::other(format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn record_trip(path: &Path, trip: Trip) -> io::Result<()> {
    let mut trips = read_trips(path)?;
    trips.retain(|t| trip.wall - t.wall < TRIP_WINDOW_S);
    trips.push(trip);
    fs::write(path, serde_json::to_vec(&trips)?)
}

pub fn clear_trips(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Why control starts off, when the loop stalled too often lately.
pub fn safety_reason(trips: &[Trip], now: f64) -> Option<String> {
    let recent: Vec<&Trip> = trips
        .iter()
        .filter(|t| now - t.wall < TRIP_WINDOW_S)
        .collect();
    (recent.len() >= TRIPS_TO_STOP).then(|| {
        format!(
            "The control loop stopped responding {} times within an hour (last time in \"{}\"). Choose a mode to turn control on again.",
            recent.len(),
            recent.last().unwrap().phase
        )
    })
}

pub fn spawn(hb: Arc<Heartbeat>, trips: PathBuf) -> io::Result<()> {
    thread::Builder::new()
        .name("watchdog".into())
        .spawn(move || {
            loop {
                thread::sleep(Duration::from_millis(500));
                if let Some((age, phase)) = hb.stalled()
                    && age > STALL
                {
                    trip(&trips, age, phase);
                }
            }
        })?;
    Ok(())
}

fn trip(trips: &Path, age: Duration, phase: &str) -> ! {
    eprintln!(
        "pacerilld: watchdog: the control loop has not ticked for {:.1} s (in \"{phase}\"); removing pf rules and dummynet pipes and exiting",
        age.as_secs_f64()
    );
    let t = Trip {
        wall: crate::wall_now(),
        phase: phase.into(),
    };
    if let Err(e) = record_trip(trips, t) {
        eprintln!(
            "pacerilld: watchdog: recording the stall in {}: {e}",
            trips.display()
        );
    }
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        crate::shaper::emergency_off();
        let _ = tx.send(());
    });
    if rx.recv_timeout(CLEANUP_WAIT).is_err() {
        eprintln!("pacerilld: watchdog: removing the rules did not finish within {CLEANUP_WAIT:?}");
    }
    std::process::exit(EXIT_CODE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_stalls_within_an_hour_stop_control_older_ones_do_not() {
        let d = std::env::temp_dir().join(format!("pacerill-wd-{}", std::process::id()));
        let _ = fs::remove_file(&d);
        for (w, p) in [(0.0, "tick"), (1000.0, "shaper"), (3000.0, "route")] {
            record_trip(
                &d,
                Trip {
                    wall: w,
                    phase: p.into(),
                },
            )
            .unwrap();
        }
        let trips = read_trips(&d).unwrap();
        assert!(safety_reason(&trips, 3001.0).unwrap().contains("3 times"));
        assert!(safety_reason(&trips, 3001.0).unwrap().contains("\"route\""));
        assert_eq!(
            safety_reason(&trips, 3700.0),
            None,
            "the first one is over an hour old"
        );
        // Recording prunes what is over an hour older than the new stall.
        record_trip(
            &d,
            Trip {
                wall: 4500.0,
                phase: "tick".into(),
            },
        )
        .unwrap();
        assert_eq!(read_trips(&d).unwrap().len(), 3, "only the one at 0 s is pruned");
        clear_trips(&d).unwrap();
        clear_trips(&d).unwrap();
        assert!(read_trips(&d).unwrap().is_empty());
    }

    #[test]
    fn heartbeat_reads_stalled_only_after_the_first_beat() {
        let hb = Heartbeat::new();
        assert_eq!(hb.stalled(), None);
        hb.beat(Phase::Shaper);
        let (age, phase) = hb.stalled().unwrap();
        assert!(age < Duration::from_millis(100));
        assert_eq!(phase, "shaper");
    }
}
