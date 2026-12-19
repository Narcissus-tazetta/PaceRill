use socket2::{Domain, Protocol, Socket, Type};
use std::collections::VecDeque;
use std::io;
use std::mem::MaybeUninit;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_millis(100);
const KEEP: Duration = Duration::from_secs(10);
/// The side address (`Pinger::set_side`) gets one ping for this many regular ones.
const SIDE_EVERY: u32 = 5;

#[derive(Clone, Copy)]
struct Sample {
    seq: u16,
    sent: Instant,
    rtt: Option<Duration>,
}

/// Pings one address every 100 ms: the IPv4 gateway, or the first ISP hop over ICMPv6.
///
/// Only one ICMPv4 socket should be open per process: with two, macOS delivered most echo replies
/// to only one of them (measured with bench/run.py). An ICMPv6 socket next to it did not steal
/// replies (bench/hoptest.py ran beside the daemon). Datagram ICMP sockets are used so the same
/// code also works without root.
pub struct Pinger {
    samples: Arc<Mutex<VecDeque<Sample>>>,
    stop: Arc<AtomicBool>,
    sock: Arc<Socket>,
    dst: socket2::SockAddr,
    v6: bool,
    quantile: f64,
    ident: u16,
    seq: Arc<AtomicU16>,
    side: Arc<Mutex<Option<Side>>>,
    threads: Vec<JoinHandle<()>>,
}

/// A second address pinged through the same socket, because a second socket would take the replies
/// the signal is made of (see `Pinger`).
struct Side {
    addr: IpAddr,
    dst: socket2::SockAddr,
    samples: Mutex<VecDeque<Sample>>,
}

pub struct Window {
    /// The pinger's quantile of the window's RTTs.
    pub ms: f64,
    pub answered: usize,
    /// Pings of the window still unanswered, each counted as `lost_ms` in `ms`.
    pub lost: usize,
}

impl Pinger {
    /// Takes effect on the next `window`; history is kept.
    pub fn set_quantile(&mut self, quantile: f64) {
        self.quantile = quantile;
    }

    /// `quantile` of each window is reported (0.5 = median).
    pub fn start(dst: IpAddr, quantile: f64) -> io::Result<Pinger> {
        let v6 = dst.is_ipv6();
        let sock = if v6 {
            Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::ICMPV6))?
        } else {
            Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::ICMPV4))?
        };
        sock.set_read_timeout(Some(Duration::from_millis(200)))?;
        let sock = Arc::new(sock);
        let samples = Arc::new(Mutex::new(VecDeque::<Sample>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let ident = (std::process::id() & 0xffff) as u16;
        let seq = Arc::new(AtomicU16::new(0));
        let side = Arc::new(Mutex::new(None::<Side>));
        let dst: socket2::SockAddr = SocketAddr::new(dst, 0).into();

        let recv = {
            let (sock, samples, stop, side) =
                (sock.clone(), samples.clone(), stop.clone(), side.clone());
            thread::spawn(move || {
                let mut buf = [MaybeUninit::<u8>::uninit(); 1024];
                let mut failures = 0u32;
                while !stop.load(Ordering::Relaxed) {
                    let n = match sock.recv(&mut buf) {
                        Ok(n) => n,
                        Err(e)
                            if e.kind() == io::ErrorKind::WouldBlock
                                || e.kind() == io::ErrorKind::TimedOut =>
                        {
                            continue;
                        }
                        // The network going away (Wi-Fi off, cable pulled, a VPN switching) makes
                        // receives fail until it returns; dying here would blind the daemon until
                        // its next restart. Pings sent meanwhile simply stay unanswered.
                        Err(e) => {
                            if failures.is_multiple_of(300) {
                                eprintln!(
                                    "pacerilld: ICMP receive failed ({failures} so far): {e}"
                                );
                            }
                            failures += 1;
                            thread::sleep(Duration::from_millis(200));
                            continue;
                        }
                    };
                    let now = Instant::now();
                    let d: Vec<u8> = buf[..n]
                        .iter()
                        .map(|b| unsafe { b.assume_init() })
                        .collect();
                    let Some(seq) = echo_reply_seq(&d, v6, ident) else {
                        continue;
                    };
                    if !note_reply(&samples, seq, now)
                        && let Some(side) = &*side.lock().unwrap()
                    {
                        note_reply(&side.samples, seq, now);
                    }
                }
            })
        };

        let send = {
            let (sock, samples, stop, seq, dst, side) = (
                sock.clone(),
                samples.clone(),
                stop.clone(),
                seq.clone(),
                dst.clone(),
                side.clone(),
            );
            thread::spawn(move || {
                let start = Instant::now();
                let mut n: u32 = 0;
                while !stop.load(Ordering::Relaxed) {
                    send_one(&sock, &dst, &samples, v6, ident, &seq);
                    if n.is_multiple_of(SIDE_EVERY)
                        && let Some(s) = &*side.lock().unwrap()
                    {
                        send_one(&sock, &s.dst, &s.samples, v6, ident, &seq);
                    }
                    n += 1;
                    let next = start + INTERVAL * n;
                    thread::sleep(next.saturating_duration_since(Instant::now()));
                }
            })
        };

        Ok(Pinger {
            samples,
            stop,
            sock,
            dst,
            v6,
            quantile,
            ident,
            seq,
            side,
            threads: vec![recv, send],
        })
    }

    /// Pings `addr` too, less often, or stops doing so. It never counts towards the signal.
    pub fn set_side(&self, addr: Option<Ipv4Addr>) {
        let addr = addr.map(IpAddr::V4);
        let mut s = self.side.lock().unwrap();
        if s.as_ref().map(|s| s.addr) != addr {
            *s = addr.map(|addr| Side {
                addr,
                dst: SocketAddr::new(addr, 0).into(),
                samples: Mutex::default(),
            });
        }
    }

    /// `settled`, for the side address.
    pub fn side_settled(&self, after: Instant, settle: Duration) -> Vec<(Instant, Option<f64>)> {
        match &*self.side.lock().unwrap() {
            Some(s) => settled(&s.samples, after, settle),
            None => Vec::new(),
        }
    }

    /// One extra echo request now, between the regular 100 ms ones (for short probes).
    pub fn ping_now(&self) {
        send_one(
            &self.sock,
            &self.dst,
            &self.samples,
            self.v6,
            self.ident,
            &self.seq,
        );
    }

    /// RTTs (ms) of pings sent in [from, to], and how many of them are still unanswered.
    pub fn sent_between(&self, from: Instant, to: Instant) -> (Vec<f64>, usize) {
        let s = self.samples.lock().unwrap();
        let mut v = Vec::new();
        let mut lost = 0;
        for x in s.iter().filter(|x| x.sent >= from && x.sent <= to) {
            match x.rtt {
                Some(r) => v.push(r.as_secs_f64() * 1000.0),
                None => lost += 1,
            }
        }
        (v, lost)
    }

    /// Pings sent after `after` and at least `settle` ago (late replies count as answered until
    /// then), oldest first, as (sent, RTT ms or None if unanswered).
    pub fn settled(&self, after: Instant, settle: Duration) -> Vec<(Instant, Option<f64>)> {
        settled(&self.samples, after, settle)
    }

    /// Pings sent between `from` and `to` ago. A ping still unanswered counts as `lost_ms`: when
    /// replies stop arriving, the queue is already deep.
    pub fn window(&self, from: Duration, to: Duration, lost_ms: f64) -> Option<Window> {
        let now = Instant::now();
        let s = self.samples.lock().unwrap();
        let mut v: Vec<f64> = Vec::new();
        let mut answered = 0;
        let mut lost = 0;
        for x in s.iter() {
            let age = now - x.sent;
            if age < to || age > from {
                continue;
            }
            match x.rtt {
                Some(r) => {
                    answered += 1;
                    v.push(r.as_secs_f64() * 1000.0);
                }
                None => {
                    lost += 1;
                    v.push(lost_ms);
                }
            }
        }
        if v.is_empty() {
            return None;
        }
        Some(Window {
            ms: quantile(&mut v, self.quantile),
            answered,
            lost,
        })
    }
}

impl Drop for Pinger {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            t.join().expect("pinger thread panicked");
        }
    }
}

fn settled(
    samples: &Mutex<VecDeque<Sample>>,
    after: Instant,
    settle: Duration,
) -> Vec<(Instant, Option<f64>)> {
    let until = Instant::now() - settle;
    let s = samples.lock().unwrap();
    s.iter()
        .filter(|x| x.sent > after && x.sent <= until)
        .map(|x| (x.sent, x.rtt.map(|r| r.as_secs_f64() * 1000.0)))
        .collect()
}

/// False when no ping of `samples` waits for this reply.
fn note_reply(samples: &Mutex<VecDeque<Sample>>, seq: u16, now: Instant) -> bool {
    let mut s = samples.lock().unwrap();
    let Some(x) = s.iter_mut().rev().find(|x| x.seq == seq && x.rtt.is_none()) else {
        return false;
    };
    x.rtt = Some(now - x.sent);
    true
}

fn send_one(
    sock: &Socket,
    dst: &socket2::SockAddr,
    samples: &Mutex<VecDeque<Sample>>,
    v6: bool,
    ident: u16,
    seq: &AtomicU16,
) {
    let seq = seq.fetch_add(1, Ordering::Relaxed);
    let pkt = echo_request(v6, ident, seq);
    let sent = Instant::now();
    {
        let mut s = samples.lock().unwrap();
        s.push_back(Sample {
            seq,
            sent,
            rtt: None,
        });
        while s.front().is_some_and(|x| sent - x.sent > KEEP) {
            s.pop_front();
        }
    }
    // A send error (e.g. no route while Wi-Fi reassociates) is a lost ping, which the
    // controller already treats as a deep queue or a missing signal.
    let _ = sock.send_to(&pkt, dst);
}

fn quantile(v: &mut [f64], q: f64) -> f64 {
    if q == 0.5 {
        return median(v);
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * q).round() as usize]
}

pub fn median(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

/// The kernel computes the ICMPv6 checksum for datagram sockets (RFC 3542), so only ICMPv4 needs
/// one here.
fn echo_request(v6: bool, ident: u16, seq: u16) -> Vec<u8> {
    let mut p = vec![if v6 { 128u8 } else { 8 }, 0, 0, 0];
    p.extend_from_slice(&ident.to_be_bytes());
    p.extend_from_slice(&seq.to_be_bytes());
    p.extend_from_slice(b"pacerill");
    if v6 {
        return p;
    }
    let mut sum: u32 = p
        .chunks(2)
        .map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]) as u32)
        .sum();
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    let ck = !(sum as u16);
    p[2..4].copy_from_slice(&ck.to_be_bytes());
    p
}

/// Sequence number of an echo reply meant for us. macOS hands datagram ICMPv4 sockets the reply
/// with its IP header and ICMPv6 sockets without one.
fn echo_reply_seq(d: &[u8], v6: bool, ident: u16) -> Option<u16> {
    let off = if v6 {
        0
    } else {
        ((d.first()? & 0x0f) as usize) * 4
    };
    let h = d.get(off..off + 8)?;
    if h[0] != if v6 { 129 } else { 0 } {
        return None;
    }
    // The ICMPv6 identifier is not checked: with datagram sockets the kernel may assign its own,
    // and each socket only receives replies to its own requests.
    if !v6 && u16::from_be_bytes([h[4], h[5]]) != ident {
        return None;
    }
    Some(u16::from_be_bytes([h[6], h[7]]))
}

/// Why `first_isp_hop` found nothing. The names go into the usage report to tell apart networks
/// without IPv6 from ISP routers that stay silent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoHop {
    NoRoute,
    Silent,
    Unpingable,
}

impl NoHop {
    pub fn as_str(self) -> &'static str {
        match self {
            NoHop::NoRoute => "no_ipv6_route",
            NoHop::Silent => "no_time_exceeded",
            NoHop::Unpingable => "no_echo",
        }
    }
}

/// Public IPv6 address used only to find the path out; any stable, well-connected one would do.
const PATH_PROBE: Ipv6Addr = Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111);

/// The first router beyond the home router: the sender of ICMPv6 Time Exceeded for an echo request
/// with hop limit 2 (3 if 2 stays silent), kept only if it also answers echo requests.
///
/// Hop 1 is assumed to be the home router. Behind a second router or a mesh node hop 2 may still be
/// in the home, and the signal then misses the queue at the line (not checked automatically).
pub fn first_isp_hop() -> io::Result<Result<Ipv6Addr, NoHop>> {
    let sock = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::ICMPV6))?;
    sock.set_read_timeout(Some(Duration::from_millis(300)))?;
    let dst: socket2::SockAddr = SocketAddrV6::new(PATH_PROBE, 0, 0, 0).into();
    let mut buf = [MaybeUninit::<u8>::uninit(); 1500];
    for hops in 2..=3u32 {
        sock.set_unicast_hops_v6(hops)?;
        for attempt in 0..3u16 {
            // No IPv6 route: there is no hop to find.
            if sock.send_to(&echo_request(true, 0, attempt), &dst).is_err() {
                return Ok(Err(NoHop::NoRoute));
            }
            let deadline = Instant::now() + Duration::from_millis(300);
            while Instant::now() < deadline {
                let (n, from) = match sock.recv_from(&mut buf) {
                    Ok(v) => v,
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.kind() == io::ErrorKind::TimedOut =>
                    {
                        break;
                    }
                    Err(e) => return Err(e),
                };
                // type 3 = Time Exceeded
                if n > 0 && unsafe { buf[0].assume_init() } == 3 {
                    if let Some(SocketAddr::V6(a)) = from.as_socket() {
                        let hop = *a.ip();
                        return Ok(if answers_echo(hop)? {
                            Ok(hop)
                        } else {
                            Err(NoHop::Unpingable)
                        });
                    }
                }
            }
        }
    }
    Ok(Err(NoHop::Silent))
}

fn answers_echo(addr: Ipv6Addr) -> io::Result<bool> {
    let sock = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::ICMPV6))?;
    sock.set_read_timeout(Some(Duration::from_millis(300)))?;
    let dst: socket2::SockAddr = SocketAddrV6::new(addr, 0, 0, 0).into();
    let mut buf = [MaybeUninit::<u8>::uninit(); 1500];
    for seq in 0..3u16 {
        sock.send_to(&echo_request(true, 0, seq), &dst)?;
        match sock.recv(&mut buf) {
            Ok(n) if n > 0 && unsafe { buf[0].assume_init() } == 129 => return Ok(true),
            Ok(_) => {}
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => {
            }
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a network with IPv6; `cargo test first_isp_hop -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn first_isp_hop_answers_pings() {
        let hop = first_isp_hop().unwrap().expect("no ISP hop found");
        println!("first ISP hop {hop}");
        let p = Pinger::start(IpAddr::V6(hop), 0.5).unwrap();
        thread::sleep(Duration::from_millis(2500));
        let w = p
            .window(
                Duration::from_millis(2400),
                Duration::from_millis(200),
                1000.0,
            )
            .unwrap();
        println!("median {:.1} ms, answered {}", w.ms, w.answered);
        assert!(w.answered >= 18);
    }
}
