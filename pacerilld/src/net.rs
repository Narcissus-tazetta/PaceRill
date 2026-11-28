use std::ffi::CStr;
use std::io;
use std::net::Ipv4Addr;
use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub gateway: Ipv4Addr,
    pub iface: String,
    /// Set by `observe_route` when the system's default route runs through a VPN or other tunnel
    /// and this is the physical route beside it.
    pub tunnel: Option<String>,
}

/// Interfaces that carry another interface's traffic: their counters and gateway say nothing about
/// the radio or the line underneath.
fn is_tunnel(iface: &str) -> bool {
    ["utun", "ipsec", "ppp", "gif", "stf", "tun", "tap"]
        .iter()
        .any(|p| iface.starts_with(p))
}

/// `default_route`, except that when a VPN owns the default route the physical default beside it
/// is used, so that what is observed is still the local link. `tunnel` then names the VPN.
pub fn observe_route() -> io::Result<Route> {
    let primary = default_route();
    if let Ok(r) = &primary
        && !is_tunnel(&r.iface)
    {
        return primary;
    }
    let text = Command::new("/usr/sbin/netstat")
        .args(["-rn", "-f", "inet"])
        .output()?;
    if !text.status.success() {
        return Err(io::Error::other(format!(
            "netstat -rn failed: {}",
            String::from_utf8_lossy(&text.stderr).trim()
        )));
    }
    match physical_default(&String::from_utf8_lossy(&text.stdout)) {
        Some(mut r) => {
            r.tunnel = Some(match primary {
                Ok(p) => p.iface,
                Err(_) => "unresolved".into(),
            });
            Ok(r)
        }
        None => primary,
    }
}

/// First default route in `netstat -rn -f inet` output that has an IPv4 gateway on a
/// non-tunnel interface.
fn physical_default(text: &str) -> Option<Route> {
    text.lines().find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 4 || f[0] != "default" {
            return None;
        }
        let gateway = f[1].parse().ok()?;
        let iface = f[3];
        (!is_tunnel(iface)).then(|| Route {
            gateway,
            iface: iface.to_string(),
            tunnel: None,
        })
    })
}

/// IPv4 default route; the first ISP hop for the signal is found separately over IPv6.
pub fn default_route() -> io::Result<Route> {
    let out = Command::new("/sbin/route")
        .args(["-n", "get", "default"])
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "route -n get default failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.trim().strip_prefix(name).map(|v| v.trim().to_string()))
    };
    let gateway =
        field("gateway:").ok_or_else(|| io::Error::other("default route has no gateway"))?;
    let gateway = gateway
        .parse()
        .map_err(|_| io::Error::other(format!("gateway is not an IPv4 address: {gateway}")))?;
    let iface =
        field("interface:").ok_or_else(|| io::Error::other("default route has no interface"))?;
    Ok(Route {
        gateway,
        iface,
        tunnel: None,
    })
}

/// Tells networks apart by the router's MAC: the gateway address alone is 192.168.1.1 in many
/// homes, and a cap learned on one line would then start the next. Without an ARP entry the
/// gateway address has to do.
pub fn network_key(route: &Route) -> String {
    let gw = route.gateway.to_string();
    let mac = Command::new("/usr/sbin/arp")
        .args(["-n", "-i", &route.iface, &gw])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            let text = String::from_utf8_lossy(&o.stdout).to_string();
            text.split_once(" at ")
                .and_then(|(_, r)| r.split_whitespace().next().map(str::to_string))
        })
        .filter(|m| m.contains(':'));
    format!("{}|{}", route.iface, mac.unwrap_or(gw))
}

#[derive(Clone, Copy, Debug)]
pub struct Counters {
    pub tx: u32,
    pub rx: u32,
}

/// Byte counters of one interface. They are 32-bit and wrap (every ~35 s at 1 Gbps), so callers
/// must take differences with `wrapping_sub` over short intervals.
pub fn counters(iface: &str) -> io::Result<Counters> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut found = None;
    let mut cur = head;
    while !cur.is_null() {
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        if ifa.ifa_addr.is_null() || ifa.ifa_data.is_null() {
            continue;
        }
        if unsafe { (*ifa.ifa_addr).sa_family } as i32 != libc::AF_LINK {
            continue;
        }
        if unsafe { CStr::from_ptr(ifa.ifa_name) }.to_bytes() != iface.as_bytes() {
            continue;
        }
        let data = unsafe { &*(ifa.ifa_data as *const libc::if_data) };
        found = Some(Counters {
            tx: data.ifi_obytes,
            rx: data.ifi_ibytes,
        });
        break;
    }
    unsafe { libc::freeifaddrs(head) };
    found.ok_or_else(|| io::Error::other(format!("interface {iface} not found")))
}

/// The interface's error and drop counters next to its traffic ones; all 32-bit and wrapping.
#[derive(Clone, Copy, Debug)]
pub struct CountersExt {
    pub ipackets: u32,
    pub opackets: u32,
    pub ierrors: u32,
    pub oerrors: u32,
    pub collisions: u32,
    pub iqdrops: u32,
}

pub fn counters_ext(iface: &str) -> io::Result<CountersExt> {
    let mut found = None;
    for_each_link(|name, _, data| {
        if name == iface.as_bytes() {
            found = Some(CountersExt {
                ipackets: data.ifi_ipackets,
                opackets: data.ifi_opackets,
                ierrors: data.ifi_ierrors,
                oerrors: data.ifi_oerrors,
                collisions: data.ifi_collisions,
                iqdrops: data.ifi_iqdrops,
            });
        }
    })?;
    found.ok_or_else(|| io::Error::other(format!("interface {iface} not found")))
}

/// Whether an interface is up and running; None when the machine has no such interface.
pub fn iface_running(iface: &str) -> io::Result<Option<bool>> {
    let mut found = None;
    for_each_link(|name, flags, _| {
        if name == iface.as_bytes() {
            found = Some(
                flags & (libc::IFF_UP | libc::IFF_RUNNING) as u32
                    == (libc::IFF_UP | libc::IFF_RUNNING) as u32,
            );
        }
    })?;
    Ok(found)
}

fn for_each_link(mut f: impl FnMut(&[u8], u32, &libc::if_data)) -> io::Result<()> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut cur = head;
    while !cur.is_null() {
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        if ifa.ifa_addr.is_null() || ifa.ifa_data.is_null() {
            continue;
        }
        if unsafe { (*ifa.ifa_addr).sa_family } as i32 != libc::AF_LINK {
            continue;
        }
        let name = unsafe { CStr::from_ptr(ifa.ifa_name) }.to_bytes();
        f(name, ifa.ifa_flags, unsafe {
            &*(ifa.ifa_data as *const libc::if_data)
        });
    }
    unsafe { libc::freeifaddrs(head) };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_default_skips_tunnels_and_unresolved_gateways() {
        let t = "Destination        Gateway            Flags               Netif Expire
default            link#21            UCSIg               utun4
default            192.168.1.1        UGScg                 en0
default            10.0.0.1           UGScIg                en5
127                127.0.0.1          UCS                   lo0
";
        let r = physical_default(t).unwrap();
        assert_eq!(
            (r.gateway.to_string(), r.iface.as_str()),
            ("192.168.1.1".into(), "en0")
        );
    }

    #[test]
    fn physical_default_none_when_only_tunnels() {
        let t = "default            10.8.0.1           UGScg               utun3\n";
        assert!(physical_default(t).is_none());
    }
}
