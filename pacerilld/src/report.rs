//! Usage data of a public install: an id from the server (`POST /v1/register`), then once a day the
//! observation records written since the last report, anonymized like the friends' results
//! (`export::anonymize`), to `PUT /v1/report/<id>`. A report that does not get through is retried
//! every hour and its records stay for the next one.
//!
//! Nothing is sent, and no transfer is left uncontrolled (`holdout`), unless sharing is on. Only
//! records written after it was turned on are sent.

use crate::export;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

/// Root only: holds the install's key. `uninstall.sh` removes the folder.
pub const DIR: &str = "/Library/Application Support/PaceRill";
/// Builds for local tests point this at `wrangler dev`.
pub const URL: &str = match option_env!("PACERILL_REPORT_URL") {
    Some(u) => u,
    None => "https://pacerill.pacerill.workers.dev",
};
const SEND_EVERY_S: f64 = 86_400.0;
const RETRY_EVERY_S: f64 = 3_600.0;
/// Records older than this are left out of a report that comes after a long time offline.
const MAX_AGE_S: f64 = 7.0 * 86_400.0;
/// The server's REPORT_MAX_BYTES.
const MAX_BYTES: u64 = 5 * 1024 * 1024;
const CHECK_EVERY: Duration = Duration::from_secs(60);

/// Where in the observation log the last report ended. Record times cannot serve: an upload record
/// is written when the upload ends but carries its start, so records are not in time order.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Cursor {
    ino: u64,
    offset: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct State {
    /// Sharing was agreed to (at install or later from the menu).
    pub consent: bool,
    /// The user answered whether to share. A fresh install has not; the app asks once. Files
    /// written before this field existed came from the curl installer, which always asked.
    #[serde(default = "answered")]
    pub decided: bool,
    pub enabled: bool,
    /// When sharing was last turned on; earlier records are never sent.
    pub enabled_at: Option<f64>,
    /// When the user agreed to a text that names downloading apps. Earlier consents named only
    /// uploading ones, so without this those names are left out.
    #[serde(default)]
    pub download_apps_at: Option<f64>,
    pub id: Option<String>,
    pub key: Option<String>,
    /// Hashes network ids and uncommon app names; never sent.
    pub salt: String,
    pub cursor: Option<Cursor>,
    pub last_sent: Option<f64>,
    /// The last attempt (registering or sending) that failed; the next waits RETRY_EVERY_S.
    pub last_failure: Option<f64>,
}

/// `report` in `ctl status`.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Summary {
    pub consent: bool,
    pub decided: bool,
    pub enabled: bool,
    pub last_sent: Option<f64>,
}

pub struct Reporter {
    dir: PathBuf,
    url: String,
    log: String,
    state: Mutex<State>,
    wake: Condvar,
}

fn answered() -> bool {
    true
}

fn random_hex(n: usize) -> io::Result<String> {
    let mut b = vec![0u8; n];
    File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn ino_len(path: &str) -> Option<(u64, u64)> {
    fs::metadata(path).ok().map(|m| (m.ino(), m.len()))
}

impl Reporter {
    pub fn open(dir: &Path, url: &str, log: &str) -> io::Result<Arc<Reporter>> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let path = dir.join("report.json");
        let state = match fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b)
                .map_err(|e| io::Error::other(format!("{}: {e}", path.display())))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => State {
                consent: false,
                decided: false,
                enabled: false,
                enabled_at: None,
                download_apps_at: None,
                id: None,
                key: None,
                salt: random_hex(16)?,
                cursor: None,
                last_sent: None,
                last_failure: None,
            },
            Err(e) => return Err(io::Error::other(format!("{}: {e}", path.display()))),
        };
        Ok(Arc::new(Reporter {
            dir: dir.into(),
            url: url.trim_end_matches('/').into(),
            log: log.into(),
            state: Mutex::new(state),
            wake: Condvar::new(),
        }))
    }

    fn save(&self, st: &State) -> io::Result<()> {
        let tmp = self.dir.join("report.json.tmp");
        let mut f = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&serde_json::to_vec(st)?)?;
        f.sync_all()?;
        fs::rename(&tmp, self.dir.join("report.json"))
    }

    pub fn summary(&self) -> Summary {
        let st = self.state.lock().unwrap();
        Summary {
            consent: st.consent,
            decided: st.decided,
            enabled: st.enabled,
            last_sent: st.last_sent,
        }
    }

    #[cfg(test)]
    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    /// `ctl report on|off`. Turning it on registers right away; the first report follows a day
    /// later and holds only what was recorded from now on. `download_apps`: the answer was given to
    /// a text that names downloading apps (the menu item shows no text, so it does not set this).
    pub fn set(&self, on: bool, download_apps: bool, now: f64) -> io::Result<()> {
        let mut st = self.state.lock().unwrap();
        st.decided = true;
        if on && download_apps && st.download_apps_at.is_none() {
            st.download_apps_at = Some(now);
        }
        if on && !st.enabled {
            st.enabled = true;
            st.consent = true;
            st.enabled_at = Some(now);
            st.last_failure = None;
            st.cursor = ino_len(&self.log).map(|(ino, offset)| Cursor { ino, offset });
        } else if !on {
            st.enabled = false;
        }
        self.save(&st)?;
        self.wake.notify_all();
        Ok(())
    }

    pub fn spawn(self: &Arc<Self>, term: Arc<AtomicBool>) -> io::Result<()> {
        let me = self.clone();
        thread::Builder::new()
            .name("report".into())
            .spawn(move || {
                while !term.load(Ordering::Relaxed) {
                    me.step(crate::wall_now());
                    let st = me.state.lock().unwrap();
                    drop(me.wake.wait_timeout(st, CHECK_EVERY).unwrap());
                }
            })?;
        Ok(())
    }

    /// Registers or sends when it is time; failures are logged and retried later.
    pub fn step(&self, now: f64) {
        let st = self.state.lock().unwrap().clone();
        if !st.enabled || st.last_failure.is_some_and(|f| now - f < RETRY_EVERY_S) {
            return;
        }
        let r = if st.id.is_none() {
            self.register()
        } else if now - st.last_sent.or(st.enabled_at).unwrap_or(now) >= SEND_EVERY_S {
            self.send(&st, now)
        } else {
            return;
        };
        if let Err(e) = r {
            eprintln!("pacerilld: usage data: {e}; retrying in an hour");
            let mut cur = self.state.lock().unwrap();
            cur.last_failure = Some(now);
            if let Err(e) = self.save(&cur) {
                eprintln!("pacerilld: usage data: saving state: {e}");
            }
        }
    }

    fn register(&self) -> io::Result<()> {
        let (code, body) = curl("POST", &format!("{}/v1/register", self.url), None, None)?;
        if code != 201 {
            return Err(io::Error::other(format!("register: http {code}")));
        }
        let v: Value = serde_json::from_str(&body)
            .map_err(|e| io::Error::other(format!("register: bad reply: {e}")))?;
        let (Some(id), Some(key)) = (v["id"].as_str(), v["key"].as_str()) else {
            return Err(io::Error::other("register: reply without id or key"));
        };
        // Both end up in a URL and a curl config line.
        let id_ok = id.len() == 18
            && id.starts_with("p-")
            && id[2..].bytes().all(|b| b.is_ascii_hexdigit());
        let key_ok = key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit());
        if !id_ok || !key_ok {
            return Err(io::Error::other(
                "register: id or key not in the expected form",
            ));
        }
        let mut st = self.state.lock().unwrap();
        st.id = Some(id.into());
        st.key = Some(key.into());
        st.last_failure = None;
        self.save(&st)?;
        eprintln!("pacerilld: usage data: registered as {id}");
        Ok(())
    }

    fn send(&self, st: &State, now: f64) -> io::Result<()> {
        let since = st.enabled_at.unwrap_or(now).max(now - MAX_AGE_S);
        let (mut lines, skipped, end) = self.collect(st, since)?;
        let out = self.dir.join("report.jsonl.gz");
        let mut dropped = 0;
        loop {
            let head = json!({
                "type": "report_meta",
                "id": st.id,
                "version": env!("CARGO_PKG_VERSION"),
                "exported_at": now,
                "enabled_at": st.enabled_at,
                "lines": lines.len(),
                "skipped_lines": skipped,
                "dropped_lines": dropped,
            });
            export::write_gz(&out, &head, &lines)?;
            if fs::metadata(&out)?.len() <= MAX_BYTES || lines.is_empty() {
                break;
            }
            // Over the server's limit: the newest half is the more useful one.
            let n = lines.len().div_ceil(2);
            dropped += n;
            lines.drain(..n);
        }
        let url = format!("{}/v1/report/{}", self.url, st.id.as_deref().unwrap());
        let (code, body) = curl("PUT", &url, st.key.as_deref(), Some(&out))?;
        fs::remove_file(&out)?;
        // 409: today's report is already there (an earlier answer got lost).
        if !matches!(code, 201 | 409) {
            return Err(io::Error::other(format!(
                "report: http {code}: {}",
                body.trim()
            )));
        }
        let mut cur = self.state.lock().unwrap();
        // Sharing was turned off and on while sending: the new cursor stands.
        if cur.enabled_at == st.enabled_at {
            cur.cursor = end.or(cur.cursor);
        }
        cur.last_sent = Some(now);
        cur.last_failure = None;
        self.save(&cur)?;
        eprintln!(
            "pacerilld: usage data: sent {} records (http {code})",
            lines.len()
        );
        Ok(())
    }

    /// Records written after the cursor (in the rotated log, then the current one) whose time is
    /// at least `since`, anonymized; how many lines could not be read; where the read ended.
    fn collect(&self, st: &State, since: f64) -> io::Result<(Vec<Value>, usize, Option<Cursor>)> {
        let old = format!("{}.1", self.log);
        let (cur, prev) = (ino_len(&self.log), ino_len(&old));
        let at = |c: Option<(u64, u64)>| match (st.cursor, c) {
            (Some(k), Some((ino, len))) if k.ino == ino && k.offset <= len => Some(k.offset),
            _ => None,
        };
        let mut parts: Vec<(&str, u64)> = Vec::new();
        match (at(cur), at(prev)) {
            (Some(o), _) => parts.push((&self.log, o)),
            (None, Some(o)) => {
                parts.push((&old, o));
                parts.push((&self.log, 0));
            }
            // First report, or the log rotated twice since: everything that is left.
            (None, None) => {
                parts.push((&old, 0));
                parts.push((&self.log, 0));
            }
        }
        let (mut lines, mut skipped, mut end) = (Vec::new(), 0, None);
        for (path, from) in parts {
            let Some((ino, _)) = ino_len(path) else {
                continue;
            };
            let mut f = File::open(path)?;
            f.seek(SeekFrom::Start(from))?;
            let mut buf = Vec::new();
            f.read_to_end(&mut buf)?;
            // A line still being written stays for the next report.
            let complete = buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
            for l in buf[..complete].split(|&b| b == b'\n') {
                if l.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                // A line cut by a crash has the next start's line glued to it.
                match serde_json::from_slice::<Value>(l) {
                    Ok(mut v) if v["wall"].as_f64().is_some_and(|w| w >= since) => {
                        if st
                            .download_apps_at
                            .is_none_or(|at| v["wall"].as_f64() < Some(at))
                        {
                            export::drop_download_apps(&mut v);
                        }
                        lines.push(export::anonymize(v, &st.salt))
                    }
                    Ok(_) => {}
                    Err(_) => skipped += 1,
                }
            }
            if path == self.log {
                end = Some(Cursor {
                    ino,
                    offset: from + complete as u64,
                });
            }
        }
        Ok((lines, skipped, end))
    }
}

/// One request; returns the status and the body. The key goes through stdin, since arguments are
/// visible to every user in `ps`.
fn curl(
    method: &str,
    url: &str,
    bearer: Option<&str>,
    body: Option<&Path>,
) -> io::Result<(u16, String)> {
    let mut config = format!("url = \"{url}\"\nrequest = \"{method}\"\n");
    if let Some(k) = bearer {
        config += &format!("header = \"Authorization: Bearer {k}\"\n");
    }
    match body {
        Some(p) => {
            config += "header = \"Content-Type: application/gzip\"\n";
            config += &format!("data-binary = \"@{}\"\n", p.display());
        }
        None => config += "data = \"\"\n",
    }
    let mut child = Command::new("/usr/bin/curl")
        .args([
            "--silent",
            "--show-error",
            "--connect-timeout",
            "20",
            "--max-time",
            "300",
            "--config",
            "-",
            "--write-out",
            "\n%{http_code}",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(config.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "{method} {url}: curl {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", &text));
    let code = code
        .trim()
        .parse()
        .map_err(|_| io::Error::other(format!("{method} {url}: no status from curl")))?;
    Ok((code, body.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::GzDecoder;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::mpsc;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pacerill-report-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn append(log: &Path, recs: &[Value]) {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .unwrap();
        for r in recs {
            writeln!(f, "{r}").unwrap();
        }
    }

    struct Req {
        method: String,
        path: String,
        auth: Option<String>,
        body: Vec<u8>,
    }

    /// A one-request-at-a-time HTTP server answering each request with the next of `replies`.
    fn server(replies: Vec<(u16, &'static str)>) -> (String, mpsc::Receiver<Req>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for (code, reply) in replies {
                let (s, _) = l.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let mut it = line.split_whitespace();
                let (method, path) = (
                    it.next().unwrap().to_string(),
                    it.next().unwrap().to_string(),
                );
                let (mut len, mut auth) = (0usize, None);
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    let (k, v) = h.split_once(':').unwrap();
                    match k.to_ascii_lowercase().as_str() {
                        "content-length" => len = v.trim().parse().unwrap(),
                        "authorization" => auth = Some(v.trim().to_string()),
                        _ => {}
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                tx.send(Req {
                    method,
                    path,
                    auth,
                    body,
                })
                .unwrap();
                let mut s = s;
                write!(
                    s,
                    "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
        });
        (url, rx)
    }

    fn records(gz: &[u8]) -> Vec<Value> {
        let mut s = String::new();
        GzDecoder::new(gz).read_to_string(&mut s).unwrap();
        s.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    const REG: &str = r#"{"id":"p-0123456789abcdef","key":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#;

    #[test]
    fn registers_on_turning_on_then_sends_only_later_records_once_a_day() {
        let d = tmp("flow");
        let log = d.join("obs.jsonl");
        append(
            &log,
            &[json!({"type": "idle", "wall": 100.0, "net": "home"})],
        );
        let (url, reqs) = server(vec![(201, REG), (201, ""), (201, "")]);
        let r = Reporter::open(&d.join("state"), &url, log.to_str().unwrap()).unwrap();
        r.step(1000.0);
        assert!(reqs.try_recv().is_err(), "nothing is sent while off");

        r.set(true, false, 1000.0).unwrap();
        r.step(1000.0);
        let reg = reqs.recv().unwrap();
        assert_eq!(
            (reg.method.as_str(), reg.path.as_str()),
            ("POST", "/v1/register")
        );
        assert_eq!(r.state().id.as_deref(), Some("p-0123456789abcdef"));

        append(
            &log,
            &[json!({"type": "upload", "wall": 1500.0, "net": "home"})],
        );
        r.step(1000.0 + SEND_EVERY_S - 1.0);
        assert!(reqs.try_recv().is_err(), "not a day yet");
        let day1 = 1000.0 + SEND_EVERY_S;
        r.step(day1);
        let put = reqs.recv().unwrap();
        assert_eq!(
            (put.method.as_str(), put.path.as_str()),
            ("PUT", "/v1/report/p-0123456789abcdef")
        );
        assert_eq!(
            put.auth.as_deref(),
            Some(&*format!("Bearer {}", "a".repeat(64)))
        );
        let got = records(&put.body);
        assert_eq!(got[0]["type"], "report_meta");
        assert_eq!(
            got.len(),
            2,
            "the record from before turning on is not sent"
        );
        assert_eq!(got[1]["type"], "upload");
        assert_ne!(got[1]["net"], "home", "network ids are hashed");
        assert_eq!(r.summary().last_sent, Some(day1));

        // A record written late with an early time still goes in the next report, once.
        append(
            &log,
            &[json!({"type": "idle", "wall": 1200.0, "net": "home"})],
        );
        r.step(day1 + SEND_EVERY_S);
        let got = records(&reqs.recv().unwrap().body);
        assert_eq!(got.len(), 2);
        assert_eq!(got[1]["wall"], 1200.0);
        assert!(!d.join("state/report.json.tmp").exists());
    }

    #[test]
    fn downloading_apps_are_sent_only_after_a_consent_that_names_them() {
        let d = tmp("apps");
        let log = d.join("obs.jsonl");
        append(&log, &[]);
        let rec = |wall: f64| {
            json!({"type": "download", "wall": wall, "counters": {"procs": {
                "total": {"bytes_in": 9}, "top_download": [{"name": "MyApp", "bytes_in": 9}]}}})
        };
        let r = Reporter::open(
            &d.join("state"),
            "http://127.0.0.1:9",
            log.to_str().unwrap(),
        )
        .unwrap();
        r.set(true, false, 0.0).unwrap();
        append(&log, &[rec(10.0)]);
        let sent = |r: &Reporter| r.collect(&r.state(), 0.0).unwrap().0;
        assert_eq!(
            sent(&r)[0]["counters"]["procs"],
            json!({"total": {"bytes_in": 9}})
        );
        r.set(true, true, 20.0).unwrap();
        append(&log, &[rec(30.0)]);
        let got = sent(&r);
        assert_eq!(got[0]["counters"]["procs"].get("top_download"), None);
        let name = &got[1]["counters"]["procs"]["top_download"][0]["name"];
        assert!(name.as_str().unwrap().starts_with("app-"), "{name}");
    }

    #[test]
    fn a_failed_report_is_retried_an_hour_later_with_its_records() {
        let d = tmp("retry");
        let log = d.join("obs.jsonl");
        append(&log, &[]);
        let (url, reqs) = server(vec![(201, REG), (500, "boom"), (201, "")]);
        let r = Reporter::open(&d.join("state"), &url, log.to_str().unwrap()).unwrap();
        r.set(true, false, 0.0).unwrap();
        r.step(0.0);
        reqs.recv().unwrap();
        append(&log, &[json!({"type": "upload", "wall": 10.0})]);
        let t = SEND_EVERY_S;
        r.step(t);
        assert_eq!(records(&reqs.recv().unwrap().body).len(), 2);
        assert_eq!(r.summary().last_sent, None);
        assert_eq!(r.state().last_failure, Some(t));

        append(&log, &[json!({"type": "idle", "wall": 20.0})]);
        r.step(t + RETRY_EVERY_S - 1.0);
        assert!(reqs.try_recv().is_err(), "waits an hour after a failure");
        r.step(t + RETRY_EVERY_S);
        let got = records(&reqs.recv().unwrap().body);
        assert_eq!(got.len(), 3, "the unsent record is carried over");
        assert_eq!(r.summary().last_sent, Some(t + RETRY_EVERY_S));
        assert_eq!(r.state().last_failure, None);
    }

    #[test]
    fn an_unreachable_server_counts_as_a_failure_and_state_survives_a_restart() {
        let d = tmp("down");
        let log = d.join("obs.jsonl");
        append(&log, &[]);
        let r = Reporter::open(
            &d.join("state"),
            "http://127.0.0.1:9",
            log.to_str().unwrap(),
        )
        .unwrap();
        r.set(true, false, 50.0).unwrap();
        r.step(60.0);
        assert_eq!(r.state().last_failure, Some(60.0));
        assert_eq!(r.state().id, None);
        let again = Reporter::open(
            &d.join("state"),
            "http://127.0.0.1:9",
            log.to_str().unwrap(),
        )
        .unwrap();
        assert_eq!(again.state(), r.state());
        let mode = fs::metadata(d.join("state")).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn the_answer_is_undecided_until_set_and_older_state_files_count_as_answered() {
        let d = tmp("decided");
        let log = d.join("obs.jsonl");
        let open = |dir: &str| {
            Reporter::open(&d.join(dir), "http://127.0.0.1:9", log.to_str().unwrap()).unwrap()
        };
        let fresh = open("state");
        assert!(!fresh.summary().decided);
        fresh.set(false, false, 0.0).unwrap();
        assert!(open("state").summary().decided);
        assert!(!open("state").summary().enabled);

        fs::create_dir_all(d.join("old")).unwrap();
        fs::write(
            d.join("old/report.json"),
            r#"{"consent":false,"enabled":false,"enabled_at":null,"id":null,"key":null,"salt":"00","cursor":null,"last_sent":null,"last_failure":null}"#,
        )
        .unwrap();
        assert!(open("old").summary().decided);
    }

    #[test]
    fn a_rejected_registration_reply_is_not_stored() {
        let d = tmp("badreg");
        let log = d.join("obs.jsonl");
        let (url, reqs) = server(vec![
            (201, r#"{"id":"../x","key":"k"}"#),
            (429, "slow down"),
        ]);
        let r = Reporter::open(&d.join("state"), &url, log.to_str().unwrap()).unwrap();
        r.set(true, false, 0.0).unwrap();
        r.step(0.0);
        reqs.recv().unwrap();
        assert_eq!(r.state().id, None);
        r.step(RETRY_EVERY_S);
        reqs.recv().unwrap();
        assert_eq!(r.state().id, None);
        assert_eq!(r.state().last_failure, Some(RETRY_EVERY_S));
    }

    #[test]
    fn rotation_reads_the_rest_of_the_old_file_then_the_new_one() {
        let d = tmp("rotate");
        let log = d.join("obs.jsonl");
        let (url, reqs) = server(vec![(201, REG), (201, ""), (409, "exists")]);
        append(&log, &[json!({"type": "a", "wall": 1.0})]);
        let r = Reporter::open(&d.join("state"), &url, log.to_str().unwrap()).unwrap();
        r.set(true, false, 0.0).unwrap();
        r.step(0.0);
        reqs.recv().unwrap();
        append(&log, &[json!({"type": "b", "wall": 2.0})]);
        r.step(SEND_EVERY_S);
        assert_eq!(records(&reqs.recv().unwrap().body).len(), 2);
        append(&log, &[json!({"type": "c", "wall": 3.0})]);
        fs::rename(&log, d.join("obs.jsonl.1")).unwrap();
        append(&log, &[json!({"type": "d", "wall": 4.0})]);
        r.step(2.0 * SEND_EVERY_S);
        let got = records(&reqs.recv().unwrap().body);
        let types: Vec<&str> = got[1..]
            .iter()
            .map(|v| v["type"].as_str().unwrap())
            .collect();
        assert_eq!(types, ["c", "d"]);
        assert_eq!(
            r.summary().last_sent,
            Some(2.0 * SEND_EVERY_S),
            "409 counts as delivered"
        );
    }

    /// Against `wrangler dev` (worker/README.md): `PACERILL_TEST_WORKER=http://127.0.0.1:8787
    /// cargo test -p pacerilld live_worker -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_worker() {
        let url = std::env::var("PACERILL_TEST_WORKER").unwrap();
        let d = tmp("live");
        let log = d.join("obs.jsonl");
        append(&log, &[]);
        let r = Reporter::open(&d.join("state"), &url, log.to_str().unwrap()).unwrap();
        r.set(true, false, 0.0).unwrap();
        r.step(0.0);
        let id = r.state().id.expect("registered");
        append(&log, &[json!({"type": "upload", "wall": 5.0})]);
        r.step(SEND_EVERY_S);
        assert_eq!(r.summary().last_sent, Some(SEND_EVERY_S));
        // The same UTC day again: the server answers 409, which counts as delivered.
        r.step(2.0 * SEND_EVERY_S);
        assert_eq!(r.summary().last_sent, Some(2.0 * SEND_EVERY_S));
        println!("registered {id}, sent twice");
    }
}
