use std::io::{self, Write};
use std::process::{Command, Stdio};
use std::sync::Mutex;

/// The live shaper's pf token, for the watchdog: it releases pf from another thread while the
/// control loop (which owns the `Shaper`) is stuck.
static PF_TOKEN: Mutex<Option<String>> = Mutex::new(None);

const ANCHOR: &str = "com.apple/pacerill";
// Arbitrary but unusual numbers so that delete/flush never touches pipes owned by other tools.
const PIPE: u32 = 41100;
const QUEUE: u32 = 41101;
const PIPE_S: &str = "41100";
const QUEUE_S: &str = "41101";
const DOWN_PIPE: u32 = 41102;
const DOWN_QUEUE: u32 = 41103;
const DOWN_PIPE_S: &str = "41102";
const DOWN_QUEUE_S: &str = "41103";
/// Per-flow queue; it only delays that flow itself because every flow has its own queue. dnctl
/// refuses more than 1 MB. At 256 KB a single bulk TCP flow overflows it: its cwnd stalled near
/// 0.37 MB under a 140 Mbps cap (1024 KB: no drops) and, on a path that carries ~900 Mbps, it got
/// 140–220 Mbps of a 300+ Mbps cap (bench/data/lw_auto.json). Against speed.cloudflare.com
/// (~170 Mbps at most) 256 and 1024 KB left other traffic equally delayed under auto control. The
/// queue cannot follow the cap because reconfiguring it may drop what is queued.
pub const FLOW_QUEUE_KB: u32 = 1024;
const LOCAL: &str = "{ 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16, 100.64.0.0/10, \
    127.0.0.0/8, 224.0.0.0/4, 255.255.255.255, fe80::/10, fc00::/7, ff00::/8, ::1 }";

/// Upload and download shaping with pf + dummynet.
///
/// Internet-bound packets on the default interface go to one pipe whose bandwidth is the cap. In
/// front of it, dynamic WF2Q+ queues (`mask all`) give each flow its own queue, so a new
/// connection's first packets are not stuck behind a bulk upload. LAN traffic, including the
/// controller's ping to the gateway, bypasses the pipe.
///
/// Packets arriving from the internet go the same way through a second pipe when the download is
/// shaped. Holding them a little below what the link delivers moves a download's queue from the
/// router (shared by every flow) into these per-flow queues; the senders slow down because our
/// ACKs come back at the pipe's rate.
///
/// Rules live in an anchor under `com.apple`, which /etc/pf.conf already hooks with
/// `dummynet-anchor "com.apple/*"`; the main ruleset is never reloaded. pf is enabled through a
/// reference token so other users of pf are unaffected when we release it.
pub struct Shaper {
    token: Option<String>,
    iface: Option<String>,
    cap_kbps: u64,
    queue_kb: u32,
    noerror: bool,
    pipe_only: bool,
    /// `pipe_only` the loaded rules were written for.
    rules_pipe_only: bool,
    /// Observation only: never touches pf or dummynet, not even to clean up.
    inert: bool,
    /// Download cap now configured, 0 before the download pipe exists.
    down_kbps: u64,
    /// Whether arriving packets are to go through the download pipe, and whether the loaded rules
    /// send them there.
    down: bool,
    rules_down: bool,
}

impl Shaper {
    pub fn new() -> io::Result<Shaper> {
        cleanup();
        let anchors = run("/sbin/pfctl", &["-s", "Anchors"], None)?;
        if !anchors.lines().any(|l| l.trim() == "com.apple") {
            return Err(io::Error::other(
                "pf main ruleset has no com.apple anchor (is /etc/pf.conf modified?)",
            ));
        }
        let out = Command::new("/sbin/pfctl").arg("-E").output()?;
        let text = String::from_utf8_lossy(&out.stderr).to_string()
            + &String::from_utf8_lossy(&out.stdout);
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "pfctl -E failed: {}",
                text.trim()
            )));
        }
        let token = text
            .lines()
            .find_map(|l| l.strip_prefix("Token : ").map(|t| t.trim().to_string()))
            .ok_or_else(|| io::Error::other(format!("no token in pfctl -E output: {text}")))?;
        *PF_TOKEN.lock().unwrap() = Some(token.clone());
        let mut s = Shaper {
            token: Some(token),
            iface: None,
            cap_kbps: 0,
            queue_kb: FLOW_QUEUE_KB,
            noerror: true,
            pipe_only: false,
            rules_pipe_only: false,
            inert: false,
            down_kbps: 0,
            down: false,
            rules_down: false,
        };
        s.set_cap(2e9)?;
        Ok(s)
    }

    /// A shaper that does nothing. Observation-only runs on other people's machines, where even
    /// enabling pf (`pfctl -E`) would be a change they did not ask for.
    pub fn inert() -> Shaper {
        Shaper {
            token: None,
            iface: None,
            cap_kbps: 0,
            queue_kb: FLOW_QUEUE_KB,
            noerror: true,
            pipe_only: false,
            rules_pipe_only: false,
            inert: true,
            down_kbps: 0,
            down: false,
            rules_down: false,
        }
    }

    /// Applied on the next `set_cap`. Reconfiguring the queue may drop what is queued, so only
    /// change it between transfers.
    pub fn set_queue_kb(&mut self, kb: u32) {
        if kb != self.queue_kb {
            self.queue_kb = kb;
            self.cap_kbps = 0;
            self.down_kbps = 0;
        }
    }

    /// Benchmark switch for `noerror` (see `set_cap`); applied like `set_queue_kb`.
    pub fn set_noerror(&mut self, on: bool) {
        if on != self.noerror {
            self.noerror = on;
            self.cap_kbps = 0;
        }
    }

    /// Benchmark switch: send packets straight to the pipe (one shared FIFO, no WF2Q+). Applied on
    /// the next `set_cap` / `enable`.
    pub fn set_pipe_only(&mut self, on: bool) {
        if on != self.pipe_only {
            self.pipe_only = on;
            self.cap_kbps = 0;
        }
    }

    pub fn set_cap(&mut self, bps: f64) -> io::Result<()> {
        if self.inert {
            return Ok(());
        }
        let kbps = (bps / 1000.0).round().max(1.0) as u64;
        if kbps == self.cap_kbps {
            return Ok(());
        }
        let queue_kb = self.queue_kb;
        let noerror = self.noerror;
        // dnctl replaces every parameter on reconfigure, so the queue size must be repeated.
        let pipe = PIPE.to_string();
        let bw = format!("{kbps}Kbit/s");
        let qsize = format!("{queue_kb}Kbytes");
        // The pipe's own queue is used only in pipe-only mode.
        let mut args = vec!["pipe", &pipe, "config", "bw", &bw, "queue", &qsize];
        if noerror {
            args.push("noerror");
        }
        run("/usr/sbin/dnctl", &args, None)?;
        if self.cap_kbps == 0 {
            // `noerror`: by default a dummynet drop is returned to TCP as ENOBUFS, and XNU's
            // tcp_output then collapses cwnd to one segment. Reporting success makes the drop look
            // like ordinary network loss, which cubic/SACK recover from smoothly (measured: one
            // flow at cap 1000 / 256 KB queue, 140 Mbps with it, 122 without).
            let queue = QUEUE.to_string();
            let pipe = PIPE.to_string();
            let qsize = format!("{queue_kb}Kbytes");
            let mut args = vec![
                "queue", &queue, "config", "pipe", &pipe, "weight", "1", "mask", "all", "buckets",
                "256", "queue", &qsize,
            ];
            if noerror {
                args.push("noerror");
            }
            run("/usr/sbin/dnctl", &args, None)?;
        }
        self.cap_kbps = kbps;
        Ok(())
    }

    /// The download cap, or None to let arriving packets bypass dummynet. Applied to the rules on
    /// the next `enable`.
    pub fn set_down_cap(&mut self, bps: Option<f64>) -> io::Result<()> {
        if self.inert {
            return Ok(());
        }
        self.down = bps.is_some();
        let Some(bps) = bps else { return Ok(()) };
        let kbps = (bps / 1000.0).round().max(1.0) as u64;
        if kbps == self.down_kbps {
            return Ok(());
        }
        let pipe = DOWN_PIPE.to_string();
        let bw = format!("{kbps}Kbit/s");
        let qsize = format!("{}Kbytes", self.queue_kb);
        run(
            "/usr/sbin/dnctl",
            &["pipe", &pipe, "config", "bw", &bw, "queue", &qsize],
            None,
        )?;
        if self.down_kbps == 0 {
            // `noerror` only concerns packets this machine sends, so it is not used here.
            let queue = DOWN_QUEUE.to_string();
            run(
                "/usr/sbin/dnctl",
                &[
                    "queue", &queue, "config", "pipe", &pipe, "weight", "1", "mask", "all",
                    "buckets", "256", "queue", &qsize,
                ],
                None,
            )?;
        }
        self.down_kbps = kbps;
        Ok(())
    }

    pub fn enable(&mut self, iface: &str) -> io::Result<()> {
        if self.inert {
            return Ok(());
        }
        if self.iface.as_deref() == Some(iface)
            && self.rules_pipe_only == self.pipe_only
            && self.rules_down == self.down
        {
            return Ok(());
        }
        let target = if self.pipe_only {
            format!("pipe {PIPE}")
        } else {
            format!("pipe {QUEUE} queue {QUEUE}")
        };
        // TCP and UDP need their own rules: a rule without `proto` does not look at ports, so all
        // flows to one host would share a queue (dnctl(8) EXAMPLES).
        // No catch-all rule after them: when dummynet reinjects a packet, pf resumes matching after
        // the rule that sent it (pf_test_dummynet), so a catch-all would send every TCP/UDP packet
        // through the pipe a second time and halve the cap (measured: cap 10/60 → 5.1/27.6 Mbps).
        // Other protocols (ICMP, ESP, ...) are therefore not shaped.
        let mut rules = format!(
            "table <pacerill_local> const {LOCAL}\n\
             dummynet out quick on {iface} proto tcp from any to ! <pacerill_local> {target}\n\
             dummynet out quick on {iface} proto udp from any to ! <pacerill_local> {target}\n"
        );
        if self.down {
            // ICMP is not shaped, so the controller's pings are not delayed by this pipe either.
            let down = format!("pipe {DOWN_QUEUE} queue {DOWN_QUEUE}");
            rules += &format!(
                "dummynet in quick on {iface} proto tcp from ! <pacerill_local> to any {down}\n\
                 dummynet in quick on {iface} proto udp from ! <pacerill_local> to any {down}\n"
            );
        }
        run("/sbin/pfctl", &["-a", ANCHOR, "-f", "-"], Some(&rules))?;
        self.iface = Some(iface.to_string());
        self.rules_pipe_only = self.pipe_only;
        self.rules_down = self.down;
        Ok(())
    }

    pub fn disable(&mut self) -> io::Result<()> {
        if self.iface.is_none() {
            return Ok(());
        }
        run("/sbin/pfctl", &["-a", ANCHOR, "-F", "all"], None)?;
        self.iface = None;
        Ok(())
    }

    pub fn enabled(&self) -> bool {
        self.iface.is_some()
    }
}

#[derive(serde::Serialize)]
pub struct FlowStat {
    pub proto: u8,
    pub src: String,
    pub dst: String,
    /// Packets / bytes waiting in this flow's queue now.
    pub len: u32,
    pub len_bytes: u32,
    pub tot_pkts: u64,
    pub tot_bytes: u64,
    pub drops: u32,
    /// "pipe" for the pipe's own queue (pipe-only mode), "queue" for a WF2Q+ flow queue of the
    /// upload, "down" for one of the download.
    pub via: &'static str,
}

// Layout of the IP_DUMMYNET_GET reply for a 64-bit caller (xnu bsd/netinet/ip_dummynet.h:
// dn_pipe_64, dn_flow_set_64, dn_flow_queue_64; offsets measured with a C copy of the structs).
// dnctl strides queue entries by its own `struct dn_flow_queue` (184 bytes, 64-bit q_time)
// while the kernel writes dn_flow_queue_64 (176 bytes, 32-bit q_time), so every entry after
// the first is misread by `dnctl queue show`.
const PIPE64: usize = 352;
const PIPE64_NR: usize = 8;
const PIPE64_FS: usize = 168;
const SET64: usize = 184;
const SET64_NR: usize = 8;
const SET64_RQ_ELEMENTS: usize = 100;
const QUEUE64: usize = 176;
const DN_IS_PIPE: u64 = 0x4000;
const DN_IS_QUEUE: u64 = 0x8000;

/// Per-flow counters of our WF2Q+ queue, read from the kernel directly (see above).
pub fn flows() -> io::Result<Vec<FlowStat>> {
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_RAW, libc::IPPROTO_RAW) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u8; 4 << 20];
    let mut len = buf.len() as libc::socklen_t;
    // IP_DUMMYNET_GET from netinet/in.h (not exported by the libc crate).
    let rc =
        unsafe { libc::getsockopt(fd, libc::IPPROTO_IP, 64, buf.as_mut_ptr().cast(), &mut len) };
    let err = io::Error::last_os_error();
    unsafe { libc::close(fd) };
    if rc != 0 {
        return Err(err);
    }
    let b = &buf[..len as usize];
    let u16_at = |o: usize| u16::from_ne_bytes(b[o..o + 2].try_into().unwrap());
    let u32_at = |o: usize| u32::from_ne_bytes(b[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| u64::from_ne_bytes(b[o..o + 8].try_into().unwrap());
    let mut out = Vec::new();
    let mut o = 0;
    let read_queues =
        |o: usize, n: usize, via: &'static str, out: &mut Vec<FlowStat>| -> io::Result<usize> {
            let end = o + n * QUEUE64;
            if end > b.len() {
                return Err(io::Error::other(
                    "IP_DUMMYNET_GET reply shorter than its queue count",
                ));
            }
            for q in (o..end).step_by(QUEUE64) {
                let id = q + 8;
                // ip_flow_id keeps IPv4 addresses and ports in host order; IPv6 addresses (at 16 and
                // 32, addr_type 6) in network order.
                let v6 = b[id + 14] == 6;
                let addr = |v4: usize, v6o: usize, port: u16| {
                    if v6 {
                        let a: [u8; 16] = b[id + v6o..id + v6o + 16].try_into().unwrap();
                        format!("[{}]:{port}", std::net::Ipv6Addr::from(a))
                    } else {
                        format!("{}:{port}", std::net::Ipv4Addr::from(u32_at(id + v4)))
                    }
                };
                out.push(FlowStat {
                    proto: b[id + 12],
                    src: addr(4, 32, u16_at(id + 10)),
                    dst: addr(0, 16, u16_at(id + 8)),
                    len: u32_at(q + 80),
                    len_bytes: u32_at(q + 84),
                    tot_pkts: u64_at(q + 96),
                    tot_bytes: u64_at(q + 104),
                    drops: u32_at(q + 112),
                    via,
                });
            }
            Ok(end)
        };
    while o + PIPE64 <= b.len() && u64_at(o) == DN_IS_PIPE {
        let nr = u32_at(o + PIPE64_NR);
        let n = u32_at(o + PIPE64_FS + SET64_RQ_ELEMENTS) as usize;
        o = if nr == PIPE {
            read_queues(o + PIPE64, n, "pipe", &mut out)?
        } else {
            read_queues(o + PIPE64, n, "pipe", &mut Vec::new())?
        };
    }
    while o + SET64 <= b.len() && u64_at(o) == DN_IS_QUEUE {
        let nr = u16_at(o + SET64_NR) as u32;
        let n = u32_at(o + SET64_RQ_ELEMENTS) as usize;
        o = if nr == QUEUE {
            read_queues(o + SET64, n, "queue", &mut out)?
        } else if nr == DOWN_QUEUE {
            read_queues(o + SET64, n, "down", &mut out)?
        } else {
            read_queues(o + SET64, n, "queue", &mut Vec::new())?
        };
    }
    Ok(out)
}

impl Drop for Shaper {
    fn drop(&mut self) {
        if self.inert {
            return;
        }
        cleanup();
        if let Some(t) = self.token.take() {
            release(&t);
        }
        *PF_TOKEN.lock().unwrap() = None;
    }
}

fn release(token: &str) {
    if let Err(e) = run("/sbin/pfctl", &["-X", token], None) {
        eprintln!("pacerilld: releasing pf token failed: {e}");
    }
}

/// Takes everything of ours out of pf and dummynet, both directions, from any thread.
pub fn emergency_off() {
    cleanup();
    if let Some(t) = PF_TOKEN.lock().unwrap().take() {
        release(&t);
    }
}

/// Removes our rules, queue and pipe. Also used for leftovers after a crash or SIGKILL, so it
/// tolerates objects that do not exist and reports other failures without stopping.
pub fn cleanup() {
    let steps: [(&str, &[&str]); 5] = [
        ("/sbin/pfctl", &["-a", ANCHOR, "-F", "all"]),
        ("/usr/sbin/dnctl", &["queue", "delete", QUEUE_S]),
        ("/usr/sbin/dnctl", &["pipe", "delete", PIPE_S]),
        ("/usr/sbin/dnctl", &["queue", "delete", DOWN_QUEUE_S]),
        ("/usr/sbin/dnctl", &["pipe", "delete", DOWN_PIPE_S]),
    ];
    for (cmd, args) in steps {
        let out = Command::new(cmd).args(args).output();
        match out {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr);
                // dnctl reports a pipe/queue that does not exist as EINVAL.
                if !err.contains("IP_DUMMYNET_DEL): Invalid argument") {
                    eprintln!("pacerilld: cleanup {cmd} {args:?}: {}", err.trim());
                }
            }
            Err(e) => eprintln!("pacerilld: cleanup {cmd} {args:?}: {e}"),
        }
    }
}

fn run(cmd: &str, args: &[&str], stdin: Option<&str>) -> io::Result<String> {
    let mut c = Command::new(cmd);
    c.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    let mut child = c.spawn()?;
    if let Some(s) = stdin {
        child
            .stdin
            .take()
            .expect("stdin was piped")
            .write_all(s.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "{cmd} {args:?} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}
