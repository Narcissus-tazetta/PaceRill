//! Self-update: Sparkle updates the app, which carries a daemon of its own
//! (`Contents/Resources/pacerilld`) with a manifest of its version and SHA-256, signed with the
//! Sparkle key. The installed daemon takes it only when the signature checks out against the key
//! compiled into the daemon itself (the app belongs to the user, the daemon runs as root), the
//! binary matches the manifest and the version is newer than its own. It then replaces its own
//! file and exits; launchd starts the new one.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime};

/// Sparkle's public EdDSA key (base64), set by dist/public/build-app.sh for release builds.
pub const PUBLIC_KEY: Option<&str> = option_env!("PACERILL_UPDATE_PUBLIC_KEY");
pub const APP_RESOURCES: &str = "/Applications/PaceRill.app/Contents/Resources";
/// Where install.sh puts the daemon; any other copy (a development run) never replaces itself.
pub const INSTALLED: &str = "/usr/local/libexec/pacerill/pacerilld";
const CHECK_EVERY: Duration = Duration::from_secs(60);
const MAX_MANIFEST: u64 = 4096;
const MAX_BINARY: u64 = 64 << 20;

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Newer(String),
    NotNewer(String),
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    sha256: String,
}

fn version(v: &str) -> Result<(u64, u64, u64), String> {
    let p: Vec<&str> = v.split('.').collect();
    let n = |s: &str| s.parse::<u64>().map_err(|_| format!("bad version {v:?}"));
    match p.as_slice() {
        [a, b, c] => Ok((n(a)?, n(b)?, n(c)?)),
        _ => Err(format!("bad version {v:?}")),
    }
}

/// Checks a bundled daemon against its manifest and the manifest's signature (`sig_b64` is what
/// Sparkle's `sign_update -p` prints).
pub fn verify(
    manifest: &[u8],
    sig_b64: &[u8],
    binary: &[u8],
    key_b64: &str,
    current: &str,
) -> Result<Verdict, String> {
    let key: [u8; 32] = B64
        .decode(key_b64.trim())
        .map_err(|e| format!("public key: {e}"))?
        .try_into()
        .map_err(|_| "public key is not 32 bytes".to_string())?;
    let key = VerifyingKey::from_bytes(&key).map_err(|e| format!("public key: {e}"))?;
    let sig = B64
        .decode(String::from_utf8_lossy(sig_b64).trim())
        .map_err(|e| format!("signature: {e}"))?;
    let sig = Signature::from_slice(&sig).map_err(|e| format!("signature: {e}"))?;
    key.verify_strict(manifest, &sig)
        .map_err(|_| "manifest signature does not match".to_string())?;
    let m: Manifest = serde_json::from_slice(manifest).map_err(|e| format!("manifest: {e}"))?;
    let got: String = Sha256::digest(binary)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if !got.eq_ignore_ascii_case(m.sha256.trim()) {
        return Err(format!(
            "binary SHA-256 {got} is not the manifest's {}",
            m.sha256
        ));
    }
    Ok(if version(&m.version)? > version(current)? {
        Verdict::Newer(m.version)
    } else {
        Verdict::NotNewer(m.version)
    })
}

fn read_limited(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    File::open(path)?.take(max + 1).read_to_end(&mut b)?;
    if b.len() as u64 > max {
        return Err(io::Error::other(format!(
            "{}: larger than {max} bytes",
            path.display()
        )));
    }
    Ok(b)
}

/// Replaces `target` with `bytes` through a root-owned file next to it, so that the file run next
/// is exactly what was checked, never what the user-owned app holds by then.
pub fn install(target: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = target.with_extension("new");
    match fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o755)
        .open(&tmp)?;
    f.write_all(bytes)?;
    // The umask may have taken bits off the mode given at creation.
    f.set_permissions(fs::Permissions::from_mode(0o755))?;
    f.sync_all()?;
    fs::rename(&tmp, target)
}

pub struct Watcher {
    resources: String,
    target: String,
    key: String,
    /// A transfer is under way: restarting now would leave it uncontrolled for a moment.
    busy: Arc<AtomicBool>,
    term: Arc<AtomicBool>,
}

type Seen = Option<(u64, u64, SystemTime)>;

impl Watcher {
    /// None (with the reason logged) where this daemon must not replace itself.
    pub fn new(busy: Arc<AtomicBool>, term: Arc<AtomicBool>) -> Option<Watcher> {
        let Some(key) = PUBLIC_KEY else {
            eprintln!("pacerilld: self-update off: built without a public key");
            return None;
        };
        match std::env::current_exe() {
            Ok(p) if p == Path::new(INSTALLED) => {}
            Ok(p) => {
                eprintln!(
                    "pacerilld: self-update off: running from {}, not {INSTALLED}",
                    p.display()
                );
                return None;
            }
            Err(e) => {
                eprintln!("pacerilld: self-update off: own path unknown: {e}");
                return None;
            }
        }
        Some(Watcher {
            resources: APP_RESOURCES.into(),
            target: INSTALLED.into(),
            key: key.into(),
            busy,
            term,
        })
    }

    pub fn spawn(self) -> io::Result<()> {
        thread::Builder::new()
            .name("update".into())
            .spawn(move || self.run())?;
        Ok(())
    }

    fn run(self) {
        let mut seen: Seen = None;
        while !self.term.load(Ordering::Relaxed) {
            self.check(&mut seen);
            thread::sleep(CHECK_EVERY);
        }
    }

    /// Looks again only when the manifest changed, so that a bad bundle is reported once.
    fn check(&self, seen: &mut Seen) {
        let dir = Path::new(&self.resources);
        let manifest = dir.join("pacerilld.manifest");
        let now = fs::metadata(&manifest).ok().map(|m| {
            (
                m.ino(),
                m.len(),
                m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            )
        });
        if now.is_none() || now == *seen {
            return;
        }
        *seen = now;
        let got = (|| -> Result<Option<(String, Vec<u8>)>, String> {
            let rd = |p: &Path, max| read_limited(p, max).map_err(|e| e.to_string());
            let m = rd(&manifest, MAX_MANIFEST)?;
            let sig = rd(&dir.join("pacerilld.manifest.sig"), MAX_MANIFEST)?;
            let bin = rd(&dir.join("pacerilld"), MAX_BINARY)?;
            match verify(&m, &sig, &bin, &self.key, env!("CARGO_PKG_VERSION"))? {
                Verdict::Newer(v) => Ok(Some((v, bin))),
                Verdict::NotNewer(_) => Ok(None),
            }
        })();
        let (v, bin) = match got {
            Ok(Some(x)) => x,
            Ok(None) => return,
            Err(e) => {
                eprintln!("pacerilld: self-update: the app's daemon is not taken: {e}");
                return;
            }
        };
        while self.busy.load(Ordering::Relaxed) && !self.term.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_secs(1));
        }
        match install(Path::new(&self.target), &bin) {
            Ok(()) => {
                eprintln!(
                    "pacerilld: self-update: {} → {v} installed; restarting",
                    env!("CARGO_PKG_VERSION")
                );
                self.term.store(true, Ordering::Relaxed);
            }
            Err(e) => eprintln!("pacerilld: self-update: installing {v} failed: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn bundle(version: &str, bin: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let sha: String = Sha256::digest(bin)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let m = format!("{{\"version\":\"{version}\",\"sha256\":\"{sha}\"}}\n").into_bytes();
        let sig = B64.encode(key().sign(&m).to_bytes()).into_bytes();
        (m, sig)
    }

    fn pubkey() -> String {
        B64.encode(key().verifying_key().to_bytes())
    }

    #[test]
    fn a_newer_signed_daemon_is_taken() {
        let bin = b"new daemon";
        let (m, sig) = bundle("0.2.1", bin);
        assert_eq!(
            verify(&m, &sig, bin, &pubkey(), "0.2.0"),
            Ok(Verdict::Newer("0.2.1".into()))
        );
        assert_eq!(
            verify(&m, &sig, bin, &pubkey(), "0.1.9"),
            Ok(Verdict::Newer("0.2.1".into()))
        );
        let (m, sig) = bundle("0.10.0", bin);
        assert_eq!(
            verify(&m, &sig, bin, &pubkey(), "0.9.9"),
            Ok(Verdict::Newer("0.10.0".into()))
        );
    }

    #[test]
    fn the_same_or_an_older_version_is_not_taken() {
        let bin = b"daemon";
        let (m, sig) = bundle("0.2.0", bin);
        assert_eq!(
            verify(&m, &sig, bin, &pubkey(), "0.2.0"),
            Ok(Verdict::NotNewer("0.2.0".into()))
        );
        let (m, sig) = bundle("0.1.9", bin);
        assert_eq!(
            verify(&m, &sig, bin, &pubkey(), "0.2.0"),
            Ok(Verdict::NotNewer("0.1.9".into()))
        );
    }

    #[test]
    fn a_tampered_manifest_binary_or_key_is_refused() {
        let bin = b"daemon";
        let (m, sig) = bundle("0.2.1", bin);
        let mut m2 = m.clone();
        let i = m2.iter().position(|&b| b == b'1').unwrap();
        m2[i] = b'9';
        assert!(
            verify(&m2, &sig, bin, &pubkey(), "0.2.0")
                .unwrap_err()
                .contains("signature")
        );
        assert!(
            verify(&m, &sig, b"other daemon", &pubkey(), "0.2.0")
                .unwrap_err()
                .contains("SHA-256")
        );
        let other = B64.encode(
            SigningKey::from_bytes(&[8u8; 32])
                .verifying_key()
                .to_bytes(),
        );
        assert!(
            verify(&m, &sig, bin, &other, "0.2.0")
                .unwrap_err()
                .contains("signature")
        );
        assert!(verify(&m, b"not base64!", bin, &pubkey(), "0.2.0").is_err());
        // Signed, but not a manifest this daemon understands.
        let bad = b"{\"version\":\"1\"}".to_vec();
        let bad_sig = B64.encode(key().sign(&bad).to_bytes()).into_bytes();
        assert!(verify(&bad, &bad_sig, bin, &pubkey(), "0.2.0").is_err());
    }

    /// A manifest signed by Sparkle's own sign_update (2.10.1) with a throwaway seed of 32 bytes
    /// of 0x01, as dist/public/build-app.sh signs releases.
    #[test]
    fn a_signature_from_sparkle_sign_update_verifies() {
        let m = include_bytes!("../testdata/pacerilld.manifest");
        let sig = include_bytes!("../testdata/pacerilld.manifest.sig");
        let pk = B64.encode(
            SigningKey::from_bytes(&[1u8; 32])
                .verifying_key()
                .to_bytes(),
        );
        assert_eq!(
            verify(m, sig, b"daemon bytes\n", &pk, "0.2.0"),
            Ok(Verdict::Newer("0.2.1".into()))
        );
    }

    #[test]
    fn install_replaces_the_file_with_exactly_the_checked_bytes() {
        let d = std::env::temp_dir().join(format!("pacerill-update-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let target = d.join("pacerilld");
        fs::write(&target, b"old").unwrap();
        fs::write(d.join("pacerilld.new"), b"leftover").unwrap();
        install(&target, b"new").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(fs::metadata(&target).unwrap().mode() & 0o777, 0o755);
        assert!(!d.join("pacerilld.new").exists());
    }
}
