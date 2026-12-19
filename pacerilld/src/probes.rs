//! Readings of the machine and its network that the observation log records next to the
//! controller's own state. Each reader is independent: a failing one is reported in the record it
//! belongs to and the others still run.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::process::Command;
use std::time::{Duration, Instant};

fn run(cmd: &str, args: &[&str]) -> io::Result<String> {
    let out = Command::new(cmd)
        .args(args)
        .output()
        .map_err(|e| io::Error::other(format!("{cmd}: {e}")))?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "{cmd} {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn indent(l: &str) -> usize {
    l.len() - l.trim_start().len()
}

/// "44 (5GHz, 160MHz)" -> (44, "5GHz", 160)
fn parse_channel(v: &str) -> Option<(u32, String, u32)> {
    let (ch, rest) = v.split_once(" (")?;
    let (band, width) = rest.trim_end_matches(')').split_once(", ")?;
    Some((
        ch.parse().ok()?,
        band.to_string(),
        width.trim_end_matches("MHz").parse().ok()?,
    ))
}

/// The connected network's radio state and the other networks heard on the air, from
/// `system_profiler SPAirPortDataType`. The SSID is redacted by macOS and never read. None when
/// the Wi-Fi interface is not connected.
pub fn parse_wifi(text: &str) -> Option<Value> {
    let lines: Vec<&str> = text.lines().collect();
    let cur = lines
        .iter()
        .position(|l| l.trim() == "Current Network Information:")?;
    let header_indent = indent(lines.get(cur + 1)?);
    let mut fields: HashMap<&str, &str> = HashMap::new();
    for l in &lines[cur + 2..] {
        if l.trim().is_empty() || indent(l) <= header_indent {
            break;
        }
        if let Some((k, v)) = l.trim().split_once(": ") {
            fields.insert(k, v);
        }
    }
    let (channel, band, width) = parse_channel(fields.get("Channel")?)?;
    let (rssi, noise) = fields
        .get("Signal / Noise")
        .and_then(|v| {
            let (s, n) = v.split_once(" / ")?;
            Some((
                s.trim_end_matches(" dBm").parse::<i32>().ok()?,
                n.trim_end_matches(" dBm").parse::<i32>().ok()?,
            ))
        })
        .unzip();
    let mut neighbors: Vec<(u32, String, u32)> = Vec::new();
    if let Some(o) = lines
        .iter()
        .position(|l| l.trim() == "Other Local Wi-Fi Networks:")
    {
        for l in &lines[o + 1..] {
            if !l.trim().is_empty() && indent(l) < header_indent {
                break;
            }
            if let Some(v) = l.trim().strip_prefix("Channel: ")
                && let Some(c) = parse_channel(v)
            {
                neighbors.push(c);
            }
        }
    }
    let same = neighbors
        .iter()
        .filter(|(c, b, _)| *c == channel && *b == band)
        .count();
    Some(json!({
        "phy": fields.get("PHY Mode"),
        "channel": channel,
        "band": band,
        "width_mhz": width,
        "rssi_dbm": rssi,
        "noise_dbm": noise,
        "tx_rate_mbps": fields.get("Transmit Rate").and_then(|v| v.parse::<u32>().ok()),
        "mcs": fields.get("MCS Index").and_then(|v| v.parse::<u32>().ok()),
        "neighbors": neighbors.len(),
        "neighbors_same_channel": same,
        "neighbor_channels": neighbors.iter().take(40).map(|(c, b, w)| json!([c, b, w])).collect::<Vec<_>>(),
    }))
}

/// Takes ~9 s and scans the air: pings to the gateway read 20 ms or more for about a third of that
/// time (measured 2026-11-23, with and without `-detailLevel mini`; CoreWLAN reads showed none).
/// Callers must mark the span so the pings of it can be left out of the delay statistics.
pub fn wifi_scan() -> io::Result<Option<Value>> {
    Ok(parse_wifi(&run(
        "/usr/sbin/system_profiler",
        &["SPAirPortDataType"],
    )?))
}

/// Radio state from CoreWLAN: the connection's PHY, channel, signal and rate, without scanning.
/// None when the machine has no Wi-Fi interface.
pub fn wifi_live() -> Option<Value> {
    use objc2_core_wlan::CWWiFiClient;
    // SAFETY: plain property reads on CoreWLAN objects; none of them takes arguments.
    unsafe {
        let i = CWWiFiClient::sharedWiFiClient().interface()?;
        let name = i.interfaceName().map(|n| n.to_string());
        let Some(ch) = i.wlanChannel() else {
            return Some(
                json!({"source": "corewlan", "iface": name, "powered": i.powerOn(), "connected": false}),
            );
        };
        let band = match ch.channelBand().0 {
            1 => Some("2GHz"),
            2 => Some("5GHz"),
            3 => Some("6GHz"),
            _ => None,
        };
        let width = match ch.channelWidth().0 {
            1 => Some(20),
            2 => Some(40),
            3 => Some(80),
            4 => Some(160),
            5 => Some(320),
            _ => None,
        };
        let phy = match i.activePHYMode().0 {
            1 => Some("802.11a"),
            2 => Some("802.11b"),
            3 => Some("802.11g"),
            4 => Some("802.11n"),
            5 => Some("802.11ac"),
            6 => Some("802.11ax"),
            7 => Some("802.11be"),
            _ => None,
        };
        // CoreWLAN reports 0 for RSSI and noise while not associated.
        let (rssi, noise) = (i.rssiValue(), i.noiseMeasurement());
        Some(json!({
            "source": "corewlan",
            "iface": name,
            "powered": i.powerOn(),
            "connected": rssi != 0,
            "phy": phy,
            "channel": ch.channelNumber(),
            "band": band,
            "width_mhz": width,
            "rssi_dbm": (rssi != 0).then_some(rssi),
            "noise_dbm": (noise != 0).then_some(noise),
            "tx_rate_mbps": i.transmitRate(),
            "tx_power_mw": i.transmitPower(),
        }))
    }
}

/// Per-process byte and TCP loss counters, summed over processes of the same name.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Proc {
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub rx_dupe: u64,
    pub rx_ooo: u64,
    pub retx: u64,
}

pub fn parse_nettop(text: &str) -> io::Result<HashMap<String, Proc>> {
    let mut lines = text.lines();
    let header = lines
        .next()
        .ok_or_else(|| io::Error::other("nettop printed nothing"))?;
    let cols: Vec<&str> = header.split(',').collect();
    let col = |name: &str| {
        cols.iter()
            .position(|c| *c == name)
            .ok_or_else(|| io::Error::other(format!("nettop has no column {name}: {header}")))
    };
    let (i_in, i_out, i_dupe, i_ooo, i_retx) = (
        col("bytes_in")?,
        col("bytes_out")?,
        col("rx_dupe")?,
        col("rx_ooo")?,
        col("re-tx")?,
    );
    let mut out: HashMap<String, Proc> = HashMap::new();
    for l in lines {
        let f: Vec<&str> = l.split(',').collect();
        if f.len() < cols.len() - 1 {
            continue;
        }
        // "Microsoft Teams.36014": the pid is not part of the name.
        let name = match f[0].rsplit_once('.') {
            Some((n, pid)) if pid.chars().all(|c| c.is_ascii_digit()) => n,
            _ => f[0],
        };
        let n = |i: usize| f[i].parse::<u64>().unwrap_or(0);
        let p = out.entry(name.to_string()).or_default();
        p.bytes_in += n(i_in);
        p.bytes_out += n(i_out);
        p.rx_dupe += n(i_dupe);
        p.rx_ooo += n(i_ooo);
        p.retx += n(i_retx);
    }
    Ok(out)
}

pub fn nettop() -> io::Result<HashMap<String, Proc>> {
    parse_nettop(&run(
        "/usr/bin/nettop",
        &[
            "-P",
            "-L",
            "1",
            "-x",
            "-J",
            "bytes_in,bytes_out,rx_dupe,rx_ooo,re-tx",
        ],
    )?)
}

pub fn parse_power(batt: &str, pm: &str, therm: &str) -> Value {
    let pct = batt
        .split_whitespace()
        .find_map(|w| w.strip_suffix("%;").and_then(|n| n.parse::<u32>().ok()));
    let low_power = pm
        .lines()
        .find_map(|l| l.trim().strip_prefix("lowpowermode"))
        .map(|v| v.trim() == "1");
    let speed_limit = therm.lines().find_map(|l| {
        l.trim().strip_prefix("CPU_Speed_Limit").and_then(|v| {
            v.trim_start_matches(|c: char| c.is_whitespace() || c == '=')
                .trim()
                .parse::<u32>()
                .ok()
        })
    });
    json!({
        "on_ac": batt.contains("AC Power"),
        "battery_pct": pct,
        "low_power_mode": low_power,
        "cpu_speed_limit_pct": speed_limit,
    })
}

pub fn power() -> io::Result<Value> {
    Ok(parse_power(
        &run("/usr/bin/pmset", &["-g", "batt"])?,
        &run("/usr/bin/pmset", &["-g"])?,
        &run("/usr/bin/pmset", &["-g", "therm"])?,
    ))
}

/// CPU seconds this process has used, to see what the daemon itself costs.
pub fn own_cpu_s() -> io::Result<f64> {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let s = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    Ok(s(ru.ru_utime) + s(ru.ru_stime))
}

pub fn load_avg() -> io::Result<f64> {
    let mut l = [0f64; 1];
    if unsafe { libc::getloadavg(l.as_mut_ptr(), 1) } != 1 {
        return Err(io::Error::other("getloadavg failed"));
    }
    Ok(l[0])
}

/// Time to open (and close) a TCP connection: what a new web request or call setup feels, which
/// the controller only infers from pings. None when it did not connect in time.
pub fn connect_ms(addr: SocketAddr, timeout: Duration) -> Option<f64> {
    let t = Instant::now();
    TcpStream::connect_timeout(&addr, timeout).ok()?;
    Some(t.elapsed().as_secs_f64() * 1e3)
}

/// 64-bit FNV-1a: only to tell networks apart in the log without writing their addresses.
pub fn fnv_hex(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")[..12].to_string()
}

/// What kind of network the default route runs over, and a stable id for the router behind it
/// (its MAC address, hashed), so logs from different places and routers can be told apart.
pub fn network_info(iface: &str, gateway: std::net::Ipv4Addr, tunnel: Option<&str>) -> Value {
    let mut errors: Vec<String> = Vec::new();
    let port = run("/usr/sbin/networksetup", &["-listallhardwareports"])
        .map(|t| {
            let mut port = None;
            let mut cur = None;
            for l in t.lines() {
                if let Some(p) = l.strip_prefix("Hardware Port: ") {
                    cur = Some(p.to_string());
                } else if l.strip_prefix("Device: ") == Some(iface) {
                    port = cur.clone();
                }
            }
            port
        })
        .map_err(|e| errors.push(e.to_string()))
        .ok()
        .flatten();
    // The ARP entry is missing until something has talked to the router, which is the case right
    // after boot or a network change: one ping creates it.
    // Entries are bound to their interface; without -i a lookup can report "no entry".
    let arp = |gw: &str| run("/usr/sbin/arp", &["-n", "-i", iface, gw]);
    let gw = gateway.to_string();
    let gw_mac = arp(&gw)
        .or_else(|_| {
            run("/sbin/ping", &["-c", "1", "-t", "1", &gw])?;
            arp(&gw)
        })
        .map(|t| {
            t.split_once(" at ")
                .and_then(|(_, r)| r.split_whitespace().next().map(str::to_string))
        })
        .map_err(|e| errors.push(e.to_string()))
        .ok()
        .flatten();
    let (oui, local_admin) = gw_mac.as_deref().map_or((None, None), oui_of);
    let id = match &gw_mac {
        Some(m) => fnv_hex(&format!("{iface}|{m}")),
        None => fnv_hex(&format!("{iface}|{gateway}")),
    };
    json!({
        "id": id,
        "iface": iface,
        "hardware_port": port,
        "wifi": port.as_deref().map(|p| p == "Wi-Fi"),
        "router_mac_known": gw_mac.is_some(),
        // The vendor part of the router's MAC says which kind of router it is, which is not
        // personal; the rest is never written.
        "router_oui": oui,
        "router_mac_local_admin": local_admin,
        "default_via_tunnel": tunnel,
        "errors": errors,
    })
}

/// Seconds east of UTC now, so that times of day can be read off the epoch times of the log.
fn tz_offset_s() -> i64 {
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&now, &mut tm) };
    tm.tm_gmtoff as i64
}

/// "54:ce:82:84:5a:8c" -> ("54:ce:82", false). arp drops leading zeros of an octet ("4:ce:82"). A
/// locally administered address (second-lowest bit of the first octet) is made up by the device, so
/// its vendor part means nothing.
fn oui_of(mac: &str) -> (Option<String>, Option<bool>) {
    let o: Vec<u8> = mac
        .split(':')
        .filter_map(|x| u8::from_str_radix(x, 16).ok())
        .collect();
    if o.len() != 6 {
        return (None, None);
    }
    let local = o[0] & 0x02 != 0;
    (
        (!local).then(|| format!("{:02x}:{:02x}:{:02x}", o[0], o[1], o[2])),
        Some(local),
    )
}

/// The first 32 bits of an IPv6 address ("2400:4050"): which ISP network a hop belongs to, without
/// the rest of the address.
pub fn v6_prefix32(a: std::net::Ipv6Addr) -> String {
    let s = a.segments();
    format!("{:x}:{:x}", s[0], s[1])
}

pub fn host_info() -> Value {
    let get = |c: &str, a: &[&str]| run(c, a).map(|s| s.trim().to_string()).ok();
    json!({
        "os": get("/usr/bin/sw_vers", &["-productVersion"]),
        "model": get("/usr/sbin/sysctl", &["-n", "hw.model"]),
        "cpus": get("/usr/sbin/sysctl", &["-n", "hw.ncpu"]),
        "arch": get("/usr/bin/uname", &["-m"]),
        "build": get("/usr/bin/sw_vers", &["-buildVersion"]),
        "tz_offset_s": tz_offset_s(),
    })
}

/// What kind of network an address belongs to, recorded in place of the address.
fn v4_kind(a: Ipv4Addr) -> &'static str {
    let [first, second, ..] = a.octets();
    if a.is_private() {
        // The range tells home gear from the provider's when both are private.
        match first {
            10 => "private_10",
            172 => "private_172",
            _ => "private_192",
        }
    } else if first == 100 && (64..128).contains(&second) {
        "cgnat"
    } else if a.is_link_local() {
        "link_local"
    } else {
        "public"
    }
}

/// `traceroute -n` output as (TTL, first router that answered).
fn parse_traceroute(text: &str) -> Vec<(u32, Option<Ipv4Addr>)> {
    text.lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            let ttl = words.next()?.parse().ok()?;
            Some((ttl, words.find_map(|w| w.parse().ok())))
        })
        .collect()
}

/// (replies, fastest and mean RTT in ms) from `ping -q`; no RTTs when nothing answered.
fn parse_ping(text: &str) -> Option<(u32, Option<(f64, f64)>)> {
    let received = text
        .lines()
        .find_map(|l| l.split_once(" packets transmitted, "))?
        .1
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let rtt = text
        .lines()
        .find_map(|l| l.strip_prefix("round-trip "))
        .and_then(|l| {
            let mut v = l.split_once(" = ")?.1.split('/');
            Some((v.next()?.parse().ok()?, v.next()?.parse().ok()?))
        });
    Some((received, rtt))
}

/// A router beyond the gateway. The address is for pinging it, never for the log.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct V4Hop {
    pub addr: Ipv4Addr,
    ttl: u32,
    echo: u32,
}

pub struct Ipv4Path {
    pub record: Value,
    pub hop: Option<V4Hop>,
}

/// The first router outside the home that answers pings reliably. Behind two home routers the
/// second has a private address too, so a public (or carrier NAT) one is preferred.
fn pick_hop(hops: &[V4Hop]) -> Option<V4Hop> {
    let ok = || hops.iter().filter(|h| h.echo >= 4);
    ok().find(|h| matches!(v4_kind(h.addr), "public" | "cgnat"))
        .or_else(|| ok().next())
        .copied()
}

fn ipv4_hops(iface: &str, gateway: Ipv4Addr) -> io::Result<(Vec<Value>, Vec<V4Hop>)> {
    let trace = run(
        "/usr/sbin/traceroute",
        &[
            "-I", "-n", "-q", "2", "-m", "4", "-w", "1", "-i", iface, "1.1.1.1",
        ],
    )?;
    let mut hops = Vec::new();
    let mut beyond = Vec::new();
    for (ttl, addr) in parse_traceroute(&trace) {
        let Some(addr) = addr else {
            hops.push(json!({ "ttl": ttl, "kind": null }));
            continue;
        };
        // Not `run`: ping exits with an error when nothing answers, which is a result here.
        let out = Command::new("/sbin/ping")
            .args(["-n", "-q", "-c", "5", "-i", "0.2", "-t", "3", "-b", iface])
            .arg(addr.to_string())
            .output()?;
        let (echo, rtt) = parse_ping(&String::from_utf8_lossy(&out.stdout)).ok_or_else(|| {
            io::Error::other(format!(
                "ping failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        })?;
        if addr != gateway {
            beyond.push(V4Hop { addr, ttl, echo });
        }
        hops.push(json!({
            "ttl": ttl,
            "kind": v4_kind(addr),
            "gateway": addr == gateway,
            "echo": echo,
            "rtt_min_ms": rtt.map(|r| r.0),
            "rtt_avg_ms": rtt.map(|r| r.1),
        }));
    }
    Ok((hops, beyond))
}

/// Which of the first IPv4 routers answer and how fast, for networks where the IPv6 hop search
/// found none: what an IPv4 fallback would have to work with. No address is in the record. Takes up to
/// about 20 s, and runs other processes so as not to open a second ICMPv4 socket in this one
/// (see `ping::Pinger`).
pub fn ipv4_path(iface: &str, gateway: Ipv4Addr) -> Ipv4Path {
    match ipv4_hops(iface, gateway) {
        Ok((hops, beyond)) => {
            let hop = pick_hop(&beyond);
            Ipv4Path {
                record: json!({ "hops": hops, "pinged_ttl": hop.map(|h| h.ttl) }),
                hop,
            }
        }
        Err(e) => Ipv4Path {
            record: json!({ "error": e.to_string() }),
            hop: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traceroute_lines_give_ttl_and_first_router() {
        let t = "traceroute to 1.1.1.1 (1.1.1.1), 4 hops max\n \
                 1  192.168.0.1  5.4 ms  4.9 ms\n 2  * *\n 3  * 100.64.1.1  5.3 ms\n    10.0.0.9  6 ms\n";
        assert_eq!(
            parse_traceroute(t),
            vec![
                (1, Some(Ipv4Addr::new(192, 168, 0, 1))),
                (2, None),
                (3, Some(Ipv4Addr::new(100, 64, 1, 1))),
            ]
        );
    }

    #[test]
    fn ping_summary_with_and_without_replies() {
        let ok = "--- x ping statistics ---\n5 packets transmitted, 4 packets received, 20.0% packet loss\nround-trip min/avg/max/stddev = 5.1/6.8/9.3/1.3 ms\n";
        assert_eq!(parse_ping(ok), Some((4, Some((5.1, 6.8)))));
        let none = "5 packets transmitted, 0 packets received, 100.0% packet loss\n";
        assert_eq!(parse_ping(none), Some((0, None)));
        assert_eq!(parse_ping(""), None);
    }

    #[test]
    fn address_kinds() {
        let kind = |s: &str| v4_kind(s.parse().unwrap());
        assert_eq!(kind("10.1.2.3"), "private_10");
        assert_eq!(kind("172.16.0.1"), "private_172");
        assert_eq!(kind("192.168.1.1"), "private_192");
        assert_eq!(kind("100.127.0.1"), "cgnat");
        assert_eq!(kind("100.128.0.1"), "public");
        assert_eq!(kind("169.254.1.1"), "link_local");
    }

    #[test]
    fn pinged_hop_is_the_first_reliable_one_outside_the_home() {
        let hop = |a: &str, ttl, echo| V4Hop {
            addr: a.parse().unwrap(),
            ttl,
            echo,
        };
        let home2 = hop("192.168.0.1", 2, 5);
        let isp = hop("203.0.113.1", 3, 4);
        assert_eq!(pick_hop(&[home2, isp, hop("203.0.113.9", 4, 5)]), Some(isp));
        assert_eq!(pick_hop(&[home2, hop("203.0.113.1", 3, 1)]), Some(home2));
        assert_eq!(pick_hop(&[hop("203.0.113.1", 2, 0)]), None);
    }

    /// Sends real probes beside the gateway pinger, whose replies must keep arriving:
    /// `cargo test ipv4_path_live -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn ipv4_path_live() {
        let route = crate::net::default_route().unwrap();
        let p = crate::ping::Pinger::start(route.gateway.into(), 0.5).unwrap();
        let from = Instant::now();
        let Ipv4Path { record: v, hop } = ipv4_path(&route.iface, route.gateway);
        let to = Instant::now() - Duration::from_millis(500);
        let (answered, lost) = p.sent_between(from, to);
        println!(
            "{v}\ngateway pings during the probe: {} answered, {lost} lost",
            answered.len()
        );
        assert!(answered.len() > lost * 9);

        let Some(hop) = hop else { return };
        let from = Instant::now();
        p.set_side(Some(hop.addr));
        std::thread::sleep(Duration::from_secs(9));
        let (answered, lost) = p.sent_between(from, Instant::now() - Duration::from_millis(500));
        let side = p.side_settled(from, Duration::from_millis(500));
        let side_lost = side.iter().filter(|x| x.1.is_none()).count();
        println!(
            "beside the hop: gateway {} answered, {lost} lost; hop {} sent, {side_lost} lost",
            answered.len(),
            side.len()
        );
        assert!(answered.len() > lost * 9 && side.len() > side_lost * 2);
    }

    const WIFI: &str = "\
Wi-Fi:

      Interfaces:
        en0:
          Status: Connected
          Current Network Information:
            <redacted>:
              PHY Mode: 802.11ax
              Channel: 44 (5GHz, 160MHz)
              Country Code: JP
              Signal / Noise: -42 dBm / -95 dBm
              Transmit Rate: 2401
              MCS Index: 11
          Other Local Wi-Fi Networks:
            <redacted>:
              PHY Mode: 802.11b/g/n/ac/ax
              Channel: 11 (2GHz, 20MHz)
            <redacted>:
              PHY Mode: 802.11ax
              Channel: 44 (5GHz, 80MHz)
";

    #[test]
    fn router_vendor_part_is_kept_unless_the_address_is_made_up() {
        assert_eq!(
            oui_of("54:ce:82:84:5a:8c"),
            (Some("54:ce:82".into()), Some(false))
        );
        // arp prints octets without leading zeros.
        assert_eq!(
            oui_of("4:ce:82:84:5a:8c"),
            (Some("04:ce:82".into()), Some(false))
        );
        // Bit 1 of the first octet set: locally administered.
        assert_eq!(oui_of("a6:ce:82:84:5a:8c"), (None, Some(true)));
        assert_eq!(oui_of("not a mac"), (None, None));
    }

    #[test]
    fn v6_prefix_keeps_only_the_first_32_bits() {
        let a: std::net::Ipv6Addr = "2400:4050:abcd:1::1".parse().unwrap();
        assert_eq!(v6_prefix32(a), "2400:4050");
    }

    #[test]
    fn wifi_radio_state_and_neighbors() {
        let w = parse_wifi(WIFI).unwrap();
        assert_eq!(w["channel"], 44);
        assert_eq!(w["band"], "5GHz");
        assert_eq!(w["width_mhz"], 160);
        assert_eq!(w["rssi_dbm"], -42);
        assert_eq!(w["noise_dbm"], -95);
        assert_eq!(w["tx_rate_mbps"], 2401);
        assert_eq!(w["neighbors"], 2);
        assert_eq!(w["neighbors_same_channel"], 1);
    }

    #[test]
    fn wifi_not_connected_has_no_state() {
        assert!(parse_wifi("Wi-Fi:\n  Interfaces:\n    en0:\n      Status: Off\n").is_none());
    }

    #[test]
    fn nettop_sums_processes_of_one_name() {
        let t = ",bytes_in,bytes_out,rx_dupe,rx_ooo,re-tx,\n\
                 Microsoft Teams.1,10,20,1,2,3,\n\
                 Microsoft Teams.2,1,2,0,0,4,\n\
                 launchd.1,0,0,0,0,0,\n";
        let m = parse_nettop(t).unwrap();
        assert_eq!(
            m["Microsoft Teams"],
            Proc {
                bytes_in: 11,
                bytes_out: 22,
                rx_dupe: 1,
                rx_ooo: 2,
                retx: 7
            }
        );
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn nettop_without_expected_column_is_an_error() {
        assert!(parse_nettop(",bytes_in,bytes_out,\nx.1,1,2,\n").is_err());
    }

    #[test]
    fn power_readings() {
        let batt = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t78%; discharging; 5:45 remaining";
        let p = parse_power(
            batt,
            " lowpowermode         1\n",
            "CPU_Speed_Limit \t= 80\n",
        );
        assert_eq!(p["on_ac"], false);
        assert_eq!(p["battery_pct"], 78);
        assert_eq!(p["low_power_mode"], true);
        assert_eq!(p["cpu_speed_limit_pct"], 80);
    }

    /// Reads this machine for real: `cargo test live_probes -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_probes() {
        let r = crate::net::default_route().unwrap();
        println!("{}", network_info(&r.iface, r.gateway, None));
        println!("{}", host_info());
        println!("{:?}", wifi_live().map(|v| v.to_string()));
        println!("{}", power().unwrap());
        println!("nettop procs: {}", nettop().unwrap().len());
        println!(
            "connect: {:?}",
            connect_ms("1.1.1.1:443".parse().unwrap(), Duration::from_secs(2))
        );
        println!("cpu {:?} load {:?}", own_cpu_s(), load_avg());
        let c = crate::net::counters_ext(&r.iface).unwrap();
        println!("{c:?} awdl0={:?}", crate::net::iface_running("awdl0"));
    }
}
