//! Turns an observation log into what leaves the machine: addresses and names are removed or
//! hashed with a salt that stays behind, and the result is gzip-compressed JSON Lines.

use crate::probes::fnv_hex;
use flate2::Compression;
use flate2::write::GzEncoder;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::LazyLock;

/// Programs whose names are kept: system parts and widely used applications, which say which kind
/// of upload it was without saying anything about the person. Any other name becomes a hash.
const KEEP_EXACT: &[&str] = &[
    "safari",
    "firefox",
    "arc",
    "brave browser",
    "opera",
    "vivaldi",
    "chrome",
    "dropbox",
    "onedrive",
    "google drive",
    "googledrivefs",
    "box",
    "backblaze",
    "bztransmit",
    "arq",
    "cloudd",
    "bird",
    "nsurlsessiond",
    "photolibraryd",
    "backupd",
    "mediaanalysisd",
    "assetsd",
    "trustd",
    "mdnsresponder",
    "apsd",
    "rapportd",
    "syncdefaultsd",
    "accountsd",
    "networkserviceproxy",
    "steam",
    "steam_osx",
    "epicgameslauncher",
    "battle.net",
    "discord",
    "zoom.us",
    "slack",
    "teams",
    "spotify",
    "telegram",
    "line",
    "whatsapp",
    "signal",
    "obs",
    "obs-ffmpeg-mux",
    "ffmpeg",
    "curl",
    "ssh",
    "scp",
    "sftp",
    "rsync",
    "git",
    "git-remote-https",
    "node",
    "python",
    "python3",
    "ruby",
    "java",
    "docker",
    "com.docker.backend",
    "transmission",
    "qbittorrent",
    "utorrent",
    "bittorrent",
    "plex media server",
    "vlc",
    "quicktime player",
    "finder",
    "mail",
    "messages",
    "photos",
    "music",
    "tv",
    "podcasts",
    "news",
    "notes",
    "xcode",
    "itunes",
    "airdrop",
    "sharingd",
    "remotepairingdeviced",
    "timemachine",
    "backupd-helper",
];
const KEEP_PREFIX: &[&str] = &[
    "com.apple.",
    "google chrome",
    "microsoft ",
    "adobe ",
    "creative cloud",
    "steam",
    "zoom",
    "slack",
    "discord",
    "firefox",
    "brave",
    "docker",
    "com.docker.",
];

static KEEP: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| KEEP_EXACT.iter().copied().collect());
static IPV4: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\d{1,3}(?:\.\d{1,3}){3}\b").unwrap());
static MAC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b[0-9a-f]{1,2}(?::[0-9a-f]{1,2}){5}\b").unwrap());
static IPV6: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:[0-9a-f]{1,4}:){4,7}[0-9a-f]{1,4}\b|(?i)\b(?:[0-9a-f]{1,4}:){1,6}:(?:[0-9a-f]{1,4}(?::[0-9a-f]{1,4}){0,5})?",
    )
    .unwrap()
});

pub struct Meta<'a> {
    pub friend_id: &'a str,
    pub salt: &'a str,
    pub installed_at: f64,
    pub awake_s: f64,
    /// "scheduled" or "manual".
    pub reason: &'a str,
}

pub struct Stats {
    pub lines: usize,
    pub skipped: usize,
}

fn salted(salt: &str, x: &str) -> String {
    fnv_hex(&format!("{salt}|{x}"))
}

fn keep_name(name: &str) -> bool {
    let n = name.to_lowercase();
    KEEP.contains(n.as_str()) || KEEP_PREFIX.iter().any(|p| n.starts_with(p))
}

fn anonymize_name(salt: &str, name: &str) -> String {
    if keep_name(name) {
        name.to_string()
    } else {
        format!("app-{}", &salted(salt, name)[..6])
    }
}

/// Addresses can sit in any message a reader failed with (an `arp` error names the gateway).
fn scrub(s: &str) -> String {
    let s = MAC.replace_all(s, "<mac>");
    let s = IPV4.replace_all(&s, "<ipv4>");
    IPV6.replace_all(&s, "<ipv6>").into_owned()
}

/// Keys whose values look like addresses to the patterns above but are not: the vendor part of a
/// MAC and the first half of an ISP's IPv6 prefix.
const EXEMPT_KEYS: &[&str] = &["router_oui", "hop_prefix32"];

fn walk(v: &mut Value, key: &str, salt: &str) {
    match v {
        Value::String(s) if !EXEMPT_KEYS.contains(&key) => *s = scrub(s),
        Value::Array(a) => {
            for x in a {
                walk(x, key, salt);
            }
        }
        Value::Object(o) => {
            for (k, x) in o.iter_mut() {
                if (k == "top_upload" || k == "top_download")
                    && let Value::Array(items) = x
                {
                    for it in items {
                        if let Some(n) = it.get("name").and_then(Value::as_str) {
                            it["name"] = Value::String(anonymize_name(salt, n));
                        }
                    }
                    continue;
                }
                walk(x, k, salt);
            }
        }
        _ => {}
    }
}

/// The names of downloading apps were added after most people had agreed to share; records going to
/// anyone's server leave them out unless that person's consent named them.
pub fn drop_download_apps(rec: &mut Value) {
    if let Some(p) = rec
        .pointer_mut("/counters/procs")
        .and_then(Value::as_object_mut)
    {
        p.remove("top_download");
    }
}

pub fn anonymize(mut rec: Value, salt: &str) -> Value {
    let net = rec
        .get("net")
        .and_then(Value::as_str)
        .map(|n| salted(salt, n));
    let info_id = rec
        .pointer("/info/id")
        .and_then(Value::as_str)
        .map(|n| salted(salt, n));
    walk(&mut rec, "", salt);
    if let Some(n) = net {
        rec["net"] = Value::String(n);
    }
    if let Some(n) = info_id {
        rec["info"]["id"] = Value::String(n);
    }
    rec
}

/// Reads the logs oldest first and writes the anonymized result gzip-compressed to `out`.
/// A last line cut short by a crash is skipped and counted; any other unreadable line is an error,
/// since it would mean the file is not what this daemon wrote.
pub fn export(logs: &[&str], out: &Path, meta: &Meta) -> io::Result<Stats> {
    let (lines, skipped) = read_logs(logs, meta.salt)?;
    let head = json!({
        "type": "export_meta",
        "friend_id": meta.friend_id,
        "exported_at": crate::wall_now(),
        "installed_at": meta.installed_at,
        "awake_s": meta.awake_s.round(),
        "reason": meta.reason,
        "lines": lines.len(),
        "skipped_lines": skipped,
        "version": env!("CARGO_PKG_VERSION"),
    });
    write_gz(out, &head, &lines)?;
    Ok(Stats {
        lines: lines.len(),
        skipped,
    })
}

/// The anonymized records of `logs` (oldest first), and how many cut-off last lines were skipped.
fn read_logs(logs: &[&str], salt: &str) -> io::Result<(Vec<Value>, usize)> {
    let mut lines: Vec<Value> = Vec::new();
    let mut skipped = 0;
    for path in logs {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound && path.ends_with(".1") => continue,
            Err(e) => return Err(io::Error::other(format!("{path}: {e}"))),
        };
        let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        for (i, l) in all.iter().enumerate() {
            match serde_json::from_str::<Value>(l) {
                Ok(mut v) => {
                    drop_download_apps(&mut v);
                    lines.push(anonymize(v, salt));
                }
                Err(_) if i + 1 == all.len() => skipped += 1,
                Err(e) => {
                    return Err(io::Error::other(format!("{path} line {}: {e}", i + 1)));
                }
            }
        }
    }
    Ok((lines, skipped))
}

/// `head` then `lines` as gzip-compressed JSON Lines, readable by the owner only.
pub fn write_gz(out: &Path, head: &Value, lines: &[Value]) -> io::Result<()> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(out)?;
    let mut gz = GzEncoder::new(file, Compression::default());
    for v in std::iter::once(head).chain(lines.iter()) {
        serde_json::to_writer(&mut gz, v)?;
        gz.write_all(b"\n")?;
    }
    gz.finish()?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::GzDecoder;
    use std::io::Read;

    #[test]
    fn network_ids_and_unknown_apps_are_hashed_known_apps_kept() {
        let rec = json!({"type": "upload", "net": "abcdef012345",
            "counters": {"procs": {"top_upload": [
                {"name": "Dropbox", "bytes_out": 5},
                {"name": "MyBankingApp", "bytes_out": 3},
                {"name": "com.apple.WebKit.Networking", "bytes_out": 1}]}}});
        let a = anonymize(rec.clone(), "salt1");
        assert_ne!(a["net"], "abcdef012345");
        let names: Vec<&str> = a["counters"]["procs"]["top_upload"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["name"].as_str().unwrap())
            .collect();
        assert_eq!(names[0], "Dropbox");
        assert!(names[1].starts_with("app-") && !names[1].contains("Bank"));
        assert_eq!(names[2], "com.apple.WebKit.Networking");
        // Same input and salt give the same id, another salt another one.
        assert_eq!(anonymize(rec.clone(), "salt1")["net"], a["net"]);
        assert_ne!(anonymize(rec, "salt2")["net"], a["net"]);
    }

    #[test]
    fn addresses_in_messages_are_removed_but_vendor_part_and_prefix_stay() {
        let rec = json!({"type": "network", "net": "x", "info": {"id": "y",
            "errors": ["/usr/sbin/arp [\"-n\", \"-i\", \"en0\", \"192.168.1.1\"] failed: no entry for 54:ce:82:84:5a:8c",
                       "route to 2400:4050:1:2::1 failed"],
            "router_oui": "54:ce:82"},
            "hop_prefix32": "2400:4050"});
        let a = anonymize(rec, "s");
        let text = a.to_string();
        assert!(!text.contains("192.168"), "{text}");
        assert!(!text.contains("84:5a"), "{text}");
        assert!(!text.contains("2400:4050:1"), "{text}");
        assert_eq!(a["info"]["router_oui"], "54:ce:82");
        assert_eq!(a["hop_prefix32"], "2400:4050");
        assert_ne!(a["info"]["id"], "y");
    }

    fn read_gz(p: &Path) -> Vec<Value> {
        let mut s = String::new();
        GzDecoder::new(fs::File::open(p).unwrap())
            .read_to_string(&mut s)
            .unwrap();
        s.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("pacerill-exp-{}-{name}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn export_puts_meta_first_and_tolerates_a_cut_last_line() {
        let d = tmp("a");
        let old = d.join("o.jsonl.1");
        let cur = d.join("o.jsonl");
        fs::write(&old, "{\"type\":\"idle\",\"net\":\"n\"}\n").unwrap();
        fs::write(&cur, "{\"type\":\"sample\"}\n{\"type\":\"sam").unwrap();
        let out = d.join("x.gz");
        let meta = Meta {
            friend_id: "f1",
            salt: "s",
            installed_at: 1.0,
            awake_s: 2.0,
            reason: "scheduled",
        };
        let st = export(&[old.to_str().unwrap(), cur.to_str().unwrap()], &out, &meta).unwrap();
        assert_eq!((st.lines, st.skipped), (2, 1));
        let v = read_gz(&out);
        assert_eq!(v[0]["type"], "export_meta");
        assert_eq!(v[0]["friend_id"], "f1");
        assert_eq!(v[0]["skipped_lines"], 1);
        assert_eq!(v[1]["type"], "idle");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn export_rejects_a_broken_line_in_the_middle() {
        let d = tmp("b");
        let cur = d.join("o.jsonl");
        fs::write(&cur, "{\"type\":\"a\"}\nnot json\n{\"type\":\"b\"}\n").unwrap();
        let meta = Meta {
            friend_id: "f",
            salt: "s",
            installed_at: 0.0,
            awake_s: 0.0,
            reason: "manual",
        };
        let e = export(&[cur.to_str().unwrap()], &d.join("x.gz"), &meta)
            .err()
            .unwrap();
        assert!(e.to_string().contains("line 2"), "{e}");
        fs::remove_dir_all(&d).unwrap();
    }
}
