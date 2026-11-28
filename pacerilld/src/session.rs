//! A time-boxed observation run on someone else's machine: how long it lasts, where its files are,
//! and where the result goes. The installer writes the file (root only, 0600); the daemon reads it
//! on every start, so a reboot or a crash neither extends nor loses the run.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;

use std::time::{Duration, Instant};

/// A pause between two ticks longer than this is sleep, not observation time.
const GAP_S: f64 = 2.0;
const SAVE_EVERY: Duration = Duration::from_secs(300);

/// Where an observation run lives on the machine. dist/com.pacerill.observe.plist and
/// dist/uninstall.sh name the same places; a test keeps them in step.
pub const LABEL: &str = "com.pacerill.observe";
pub const PLIST: &str = "/Library/LaunchDaemons/com.pacerill.observe.plist";
pub const INSTALL_DIR: &str = "/usr/local/libexec/pacerill-observe";
pub const LOG_DIR: &str = "/var/log/pacerill-observe";
pub const SOCK: &str = "/var/run/pacerill-observe.sock";
pub const STDERR_LOG: &str = "/var/log/pacerill-observe.log";

pub struct Timing {
    pub min_wall_s: f64,
    pub min_awake_s: f64,
    pub max_wall_s: f64,
    pub retry_for_s: f64,
}

impl Default for Timing {
    /// Three days, of which at least 24 hours awake (at most a week), then three more days of
    /// trying to send.
    fn default() -> Timing {
        Timing {
            min_wall_s: 72.0 * 3600.0,
            min_awake_s: 24.0 * 3600.0,
            max_wall_s: 7.0 * 86400.0,
            retry_for_s: 3.0 * 86400.0,
        }
    }
}

impl Session {
    pub fn new_install(
        friend_id: &str,
        token: &str,
        upload_url: &str,
        salt: String,
        now: f64,
        t: Timing,
    ) -> Session {
        Session {
            friend_id: friend_id.into(),
            token: token.into(),
            upload_url: upload_url.trim_end_matches('/').into(),
            salt,
            installed_at: now,
            min_wall_s: t.min_wall_s,
            min_awake_s: t.min_awake_s,
            max_wall_s: t.max_wall_s,
            awake_s: 0.0,
            finish_started_at: None,
            retry_for_s: t.retry_for_s,
            label: LABEL.into(),
            plist: PLIST.into(),
            install_dir: INSTALL_DIR.into(),
            log_dir: LOG_DIR.into(),
            log: format!("{LOG_DIR}/observations.jsonl"),
            sock: SOCK.into(),
            stderr_log: STDERR_LOG.into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    /// Chosen by whoever hands out the installer; names the result, says nothing about the person.
    pub friend_id: String,
    /// Per-friend credential for the upload endpoint.
    pub token: String,
    pub upload_url: String,
    /// Mixed into every hash written to the result. Never leaves the machine and is deleted with it,
    /// so the hashes cannot be traced back to a router or an application.
    pub salt: String,
    pub installed_at: f64,
    /// Collection ends once this much time has passed and the daemon has also been awake for
    /// `min_awake_s`, or at `max_wall_s` regardless: a laptop that sleeps most of the day would
    /// otherwise deliver a few hours of data.
    pub min_wall_s: f64,
    pub min_awake_s: f64,
    pub max_wall_s: f64,
    pub awake_s: f64,
    /// Set when collection ended; sending is retried for `retry_for_s` from here.
    pub finish_started_at: Option<f64>,
    pub retry_for_s: f64,
    pub label: String,
    pub plist: String,
    pub install_dir: String,
    pub log_dir: String,
    pub log: String,
    pub sock: String,
    pub stderr_log: String,
}

impl Session {
    pub fn load(path: &str) -> io::Result<Session> {
        let text = fs::read_to_string(path)
            .map_err(|e| io::Error::other(format!("session file {path}: {e}")))?;
        serde_json::from_str(&text)
            .map_err(|e| io::Error::other(format!("session file {path}: {e}")))
    }

    /// Written through a temporary file so that a crash cannot leave half a session behind.
    pub fn save(&self, path: &str) -> io::Result<()> {
        let tmp = format!("{path}.tmp");
        let mut f = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(self)?)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    }

    pub fn collection_done(&self, wall: f64) -> bool {
        let age = wall - self.installed_at;
        age >= self.max_wall_s || (age >= self.min_wall_s && self.awake_s >= self.min_awake_s)
    }

    /// Whether sending has gone on for as long as it may.
    pub fn retry_exhausted(&self, wall: f64) -> bool {
        self.finish_started_at
            .is_some_and(|t| wall - t >= self.retry_for_s)
    }
}

/// Counts the time the daemon actually watched and says when collection is over.
pub struct SessionClock {
    pub session: Session,
    path: String,
    last_wall: Option<f64>,
    last_save: Instant,
}

impl SessionClock {
    pub fn new(path: &str, session: Session) -> SessionClock {
        SessionClock {
            session,
            path: path.into(),
            last_wall: None,
            last_save: Instant::now(),
        }
    }

    /// True once collection is over.
    pub fn tick(&mut self, wall: f64) -> io::Result<bool> {
        if let Some(prev) = self.last_wall
            && wall - prev <= GAP_S
            && wall > prev
        {
            self.session.awake_s += wall - prev;
        }
        self.last_wall = Some(wall);
        if self.last_save.elapsed() >= SAVE_EVERY {
            self.save()?;
        }
        Ok(self.session.collection_done(wall))
    }

    pub fn save(&mut self) -> io::Result<()> {
        self.last_save = Instant::now();
        self.session.save(&self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sess() -> Session {
        Session {
            friend_id: "a".into(),
            token: "t".into(),
            upload_url: "https://x".into(),
            salt: "s".into(),
            installed_at: 1000.0,
            min_wall_s: 100.0,
            min_awake_s: 40.0,
            max_wall_s: 300.0,
            awake_s: 0.0,
            finish_started_at: None,
            retry_for_s: 50.0,
            label: "l".into(),
            plist: "p".into(),
            install_dir: "i".into(),
            log_dir: "d".into(),
            log: "o".into(),
            sock: "s".into(),
            stderr_log: "e".into(),
        }
    }

    /// The plist and the shell uninstaller are written by hand; they must name what the daemon
    /// removes and runs.
    #[test]
    fn dist_files_name_the_same_places_as_the_session() {
        let plist = include_str!("../../dist/com.pacerill.observe.plist");
        let uninstall = include_str!("../../dist/uninstall.sh");
        let s = Session::new_install("a", "t", "https://x", "s".into(), 0.0, Timing::default());
        for want in [&s.label, &s.install_dir, &s.log, &s.sock, &s.stderr_log] {
            assert!(plist.contains(want.as_str()), "plist lacks {want}");
        }
        assert!(plist.contains("/session.json"));
        for want in [
            &s.label,
            &s.plist,
            &s.install_dir,
            &s.log_dir,
            &s.sock,
            &s.stderr_log,
        ] {
            assert!(
                uninstall.contains(want.as_str()),
                "uninstall.sh lacks {want}"
            );
        }
    }

    #[test]
    fn collection_waits_for_awake_time_but_not_beyond_the_maximum() {
        let mut s = sess();
        assert!(!s.collection_done(1050.0));
        // Old enough but mostly asleep: keep going.
        assert!(!s.collection_done(1150.0));
        s.awake_s = 40.0;
        assert!(s.collection_done(1150.0));
        s.awake_s = 1.0;
        assert!(s.collection_done(1300.0));
    }

    #[test]
    fn sleep_gaps_do_not_count_as_awake_time() {
        let mut c = SessionClock::new("/nonexistent/never-saved", sess());
        for i in 0..10 {
            c.tick(1000.0 + i as f64 * 0.2).unwrap();
        }
        c.tick(5000.0).unwrap();
        assert!((c.session.awake_s - 1.8).abs() < 1e-9);
    }

    #[test]
    fn retry_window_runs_from_the_start_of_sending() {
        let mut s = sess();
        assert!(!s.retry_exhausted(10_000.0));
        s.finish_started_at = Some(2000.0);
        assert!(!s.retry_exhausted(2049.0));
        assert!(s.retry_exhausted(2050.0));
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = std::env::temp_dir().join(format!("pacerill-sess-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("session.json");
        let s = sess();
        s.save(p.to_str().unwrap()).unwrap();
        let back = Session::load(p.to_str().unwrap()).unwrap();
        assert_eq!(back.friend_id, s.friend_id);
        assert_eq!(back.max_wall_s, s.max_wall_s);
        fs::remove_dir_all(&dir).unwrap();
    }
}
