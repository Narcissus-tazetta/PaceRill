//! The end of an observation run: send the anonymized result, then remove everything the run
//! installed. Sending is retried for as long as the session allows, because the result is the
//! only reason the run existed; removal always follows.

use crate::export::{self, Meta};
use crate::session::Session;
use std::fs;
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

const RETRY_EVERY: Duration = Duration::from_secs(1800);

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Everything is removed (the daemon is being unloaded).
    Removed,
    /// The daemon was told to stop while waiting to retry; nothing was removed, the next start
    /// picks up where this left off.
    Interrupted,
}

/// `YYYYMMDD-HHMMSS` in UTC, the name of the uploaded object.
fn utc_stamp(wall: f64) -> String {
    let t = wall as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::gmtime_r(&t, &mut tm) };
    let mut buf = [0u8; 32];
    let n = unsafe {
        libc::strftime(
            buf.as_mut_ptr().cast(),
            buf.len(),
            c"%Y%m%d-%H%M%S".as_ptr(),
            &tm,
        )
    };
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

/// PUTs the file; an object that already exists (409) counts as sent, because an earlier attempt
/// may have arrived although its answer did not.
fn upload(s: &Session, file: &Path, name: &str) -> io::Result<()> {
    let url = format!("{}/upload/{}/{}", s.upload_url, s.friend_id, name);
    // The credential goes through stdin: arguments are visible to every user in `ps`.
    let config = format!(
        "url = \"{url}\"\nrequest = \"PUT\"\nheader = \"Authorization: Bearer {}\"\nheader = \"Content-Type: application/gzip\"\n",
        s.token
    );
    let mut child = Command::new("/usr/bin/curl")
        .args([
            "--silent",
            "--show-error",
            "--connect-timeout",
            "20",
            "--max-time",
            "600",
            "--config",
            "-",
            "--data-binary",
        ])
        .arg(format!("@{}", file.display()))
        .args(["--output", "/dev/null", "--write-out", "%{http_code}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(config.as_bytes())?;
    let out = child.wait_with_output()?;
    let code = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && matches!(code.as_str(), "200" | "201" | "204" | "409") {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "upload to {}/upload/<id>/{name}: http {code}, curl {}: {}",
        s.upload_url,
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    )))
}

fn sleep_unless(term: &AtomicBool, d: Duration) -> bool {
    let end = std::time::Instant::now() + d;
    while std::time::Instant::now() < end {
        if term.load(Ordering::Relaxed) {
            return true;
        }
        thread::sleep(Duration::from_secs(1));
    }
    term.load(Ordering::Relaxed)
}

/// Sends (unless `send` is false) and removes. `reason` is "scheduled" or "manual".
pub fn run(path: &str, send: bool, reason: &str, term: &AtomicBool) -> io::Result<Outcome> {
    let mut s = Session::load(path)?;
    if s.finish_started_at.is_none() {
        s.finish_started_at = Some(crate::wall_now());
        s.save(path)?;
    }
    if send {
        let name = format!("{}.jsonl.gz", utc_stamp(s.finish_started_at.unwrap()));
        let out = Path::new(&s.install_dir).join("export.jsonl.gz");
        let old = format!("{}.1", s.log);
        let meta = Meta {
            friend_id: &s.friend_id,
            salt: &s.salt,
            installed_at: s.installed_at,
            awake_s: s.awake_s,
            reason,
        };
        loop {
            let attempt = export::export(&[&old, &s.log], &out, &meta).and_then(|st| {
                eprintln!(
                    "pacerilld: exported {} records ({} cut off)",
                    st.lines, st.skipped
                );
                upload(&s, &out, &name)
            });
            match attempt {
                Ok(()) => {
                    eprintln!("pacerilld: result sent as {name}");
                    break;
                }
                Err(e) => {
                    eprintln!("pacerilld: sending failed: {e}");
                    if s.retry_exhausted(crate::wall_now()) {
                        eprintln!("pacerilld: giving up on sending; removing everything");
                        break;
                    }
                    if sleep_unless(term, RETRY_EVERY) {
                        return Ok(Outcome::Interrupted);
                    }
                }
            }
        }
    }
    destroy(&s, true)?;
    Ok(Outcome::Removed)
}

fn rm(path: &str) -> io::Result<()> {
    let p = Path::new(path);
    let r = match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(p),
        Ok(_) => fs::remove_file(p),
        Err(e) => Err(e),
    };
    match r {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(io::Error::other(format!("removing {path}: {e}")))
        }
        _ => Ok(()),
    }
}

/// Removes everything the installer put on the machine. The launch job goes first so that nothing
/// restarts the daemon, its own binary and session file last; unloading from launchd comes after
/// that, from a process of its own, because launchd stops this one while unloading.
/// Failures are collected and reported together: whatever can be removed still is.
pub fn destroy(s: &Session, unload: bool) -> io::Result<()> {
    let mut failures: Vec<String> = Vec::new();
    for p in [
        &s.plist,
        &s.sock,
        &s.log,
        &format!("{}.1", s.log),
        &s.stderr_log,
        &s.log_dir,
        &s.install_dir,
    ] {
        if let Err(e) = rm(p) {
            failures.push(e.to_string());
        }
    }
    if unload {
        let mut c = Command::new("/bin/launchctl");
        c.args(["bootout", &format!("system/{}", s.label)])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // A new session: launchd signals this daemon's process group while unloading it, which
        // must not reach the command that is doing the unloading.
        unsafe {
            c.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        if let Err(e) = c.spawn() {
            failures.push(format!("launchctl bootout: {e}"));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(failures.join("; ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session_in(d: &Path) -> Session {
        let p = |n: &str| d.join(n).to_string_lossy().into_owned();
        Session {
            friend_id: "friend-a".into(),
            token: "t".into(),
            upload_url: "http://127.0.0.1:9".into(),
            salt: "s".into(),
            installed_at: 0.0,
            min_wall_s: 1.0,
            min_awake_s: 1.0,
            max_wall_s: 2.0,
            awake_s: 0.0,
            finish_started_at: None,
            retry_for_s: 0.0,
            label: "x".into(),
            plist: p("job.plist"),
            install_dir: p("libexec"),
            log_dir: p("logdir"),
            log: p("logdir/o.jsonl"),
            sock: p("sock"),
            stderr_log: p("err.log"),
        }
    }

    #[test]
    fn destroy_removes_every_installed_path_and_tolerates_missing_ones() {
        let d = std::env::temp_dir().join(format!("pacerill-fin-{}", std::process::id()));
        fs::create_dir_all(d.join("libexec")).unwrap();
        fs::create_dir_all(d.join("logdir")).unwrap();
        fs::write(d.join("libexec/pacerilld"), "bin").unwrap();
        fs::write(d.join("logdir/o.jsonl"), "x").unwrap();
        fs::write(d.join("job.plist"), "x").unwrap();
        fs::write(d.join("err.log"), "x").unwrap();
        let s = session_in(&d);
        destroy(&s, false).unwrap();
        let left: Vec<_> = fs::read_dir(&d).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
        // Second time everything is already gone.
        destroy(&s, false).unwrap();
        fs::remove_dir_all(&d).unwrap();
    }

    /// Against a running endpoint: `UP_URL=http://localhost:8787 UP_TOKEN=... UP_FILE=x.gz cargo test
    /// live_upload -- --ignored`. The second upload of the same name must count as sent.
    #[test]
    #[ignore]
    fn live_upload() {
        let d = std::env::temp_dir();
        let mut s = session_in(&d);
        s.upload_url = std::env::var("UP_URL").unwrap();
        s.token = std::env::var("UP_TOKEN").unwrap();
        let f = std::env::var("UP_FILE").unwrap();
        let name = format!("{}.jsonl.gz", utc_stamp(crate::wall_now()));
        upload(&s, Path::new(&f), &name).unwrap();
        upload(&s, Path::new(&f), &name).unwrap();
        s.token = "wrong".into();
        let e = upload(&s, Path::new(&f), "20000101-000000.jsonl.gz").unwrap_err();
        assert!(e.to_string().contains("401"), "{e}");
    }

    #[test]
    fn utc_stamp_format() {
        assert_eq!(utc_stamp(0.0), "19700101-000000");
        assert_eq!(utc_stamp(86_400.0 * 365.0 + 61.0), "19710101-000101");
    }

    #[test]
    fn unreachable_endpoint_is_retried_until_the_window_closes_then_everything_is_removed() {
        let d = std::env::temp_dir().join(format!("pacerill-fin2-{}", std::process::id()));
        fs::create_dir_all(d.join("libexec")).unwrap();
        fs::create_dir_all(d.join("logdir")).unwrap();
        fs::write(d.join("logdir/o.jsonl"), "{\"type\":\"idle\"}\n").unwrap();
        let s = session_in(&d);
        let sp = d.join("libexec/session.json");
        s.save(sp.to_str().unwrap()).unwrap();
        let term = AtomicBool::new(false);
        // retry_for_s is 0: the first failed attempt already exhausts the window.
        let r = run(sp.to_str().unwrap(), true, "scheduled", &term);
        // launchctl fails to unload a job that does not exist, which is not a failure here.
        assert_eq!(r.unwrap(), Outcome::Removed);
        assert!(!d.join("libexec").exists() && !d.join("logdir").exists());
        fs::remove_dir_all(&d).ok();
    }
}
