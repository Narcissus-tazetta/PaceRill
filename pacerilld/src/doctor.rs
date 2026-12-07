//! A check of everything an observation run depends on, run by the installer before anything is
//! installed so that a machine where it cannot work says so up front, in words.

use crate::{net, ping, probes};
use std::net::IpAddr;
use std::process::Command;
use std::thread;
use std::time::Duration;

/// 0 works, 2 cannot observe (nothing is installed), 3 works but the result could not be sent
/// from here right now.
pub fn run(upload_url: Option<&str>) -> i32 {
    let mut fatal = false;
    let mut warn_upload = false;
    let ok = |s: &str| println!("  OK  {s}");
    let note = |s: &str| println!("  --  {s}");
    let bad = |s: &str| println!("  NG  {s}");

    println!("PaceRill 診断");
    if unsafe { libc::geteuid() } != 0 {
        bad("管理者権限(sudo)で実行されていません");
        return 2;
    }
    ok("管理者権限");

    let route = match net::observe_route() {
        Ok(r) => r,
        Err(e) => {
            bad(&format!("インターネットへの経路が見つかりません: {e}"));
            return 2;
        }
    };
    let via = route
        .tunnel
        .as_deref()
        .map(|t| format!("(VPN {t} が既定経路のため、手前の物理回線を観測)"))
        .unwrap_or_default();
    ok(&format!("経路 {} {via}", route.iface));

    let info = probes::network_info(&route.iface, route.gateway, route.tunnel.as_deref());
    let port = info["hardware_port"].as_str().unwrap_or("不明");
    ok(&format!("回線の種類: {port}"));
    if info["router_mac_known"] == true {
        ok(&format!(
            "ルーターのMACを取得 (メーカー部分 {})",
            info["router_oui"].as_str().unwrap_or("ランダム")
        ));
    } else {
        note("ルーターのMACを取得できません(ネットワークIDは別の方法で作ります)");
    }

    match ping::Pinger::start(IpAddr::V4(route.gateway), 0.5) {
        Err(e) => {
            bad(&format!("ICMP が使えません: {e}"));
            fatal = true;
        }
        Ok(p) => {
            thread::sleep(Duration::from_millis(3000));
            match p.window(
                Duration::from_millis(2800),
                Duration::from_millis(200),
                1000.0,
            ) {
                Some(w) if w.answered >= 10 => {
                    ok(&format!("ルーターが ping に応答 (中央値 {:.1} ms)", w.ms))
                }
                _ => {
                    bad("ルーターが ping に応答しません(観測の中心が取れません)");
                    fatal = true;
                }
            }
        }
    }

    match ping::first_isp_hop() {
        Ok(Ok(h)) => ok(&format!(
            "ISP 側の最初の機器が応答 ({}…)",
            probes::v6_prefix32(h)
        )),
        Ok(Err(why)) => note(&format!(
            "ISP 側の機器は見つからず、ルーターだけで観測します({})",
            why.as_str()
        )),
        Err(e) => note(&format!(
            "ISP 側の機器の探索に失敗: {e}。ルーターだけで観測します"
        )),
    }

    match probes::wifi_live() {
        Some(w) if w["connected"] == true => ok(&format!(
            "Wi-Fi を読み取れます ({} {}ch 電波 {} dBm)",
            w["band"].as_str().unwrap_or("?"),
            w["channel"],
            w["rssi_dbm"]
        )),
        Some(_) => note("Wi-Fi は未接続です(有線なら正常)"),
        None => note("Wi-Fi の機器がありません(有線のみの Mac)"),
    }
    match probes::nettop() {
        Ok(p) => ok(&format!("アプリ別の通信量を読み取れます ({} 個)", p.len())),
        Err(e) => note(&format!("アプリ別の通信量は読み取れません: {e}")),
    }
    match probes::power() {
        Ok(_) => ok("電源の状態を読み取れます"),
        Err(e) => note(&format!("電源の状態は読み取れません: {e}")),
    }
    if probes::connect_ms(
        std::net::SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::new(1, 1, 1, 1)), 443),
        Duration::from_secs(3),
    )
    .is_some()
    {
        ok("1.1.1.1:443 に接続できます");
    } else {
        note("1.1.1.1:443 に接続できません(この項目の記録は空になります)");
    }
    if let Some(url) = upload_url {
        let out = Command::new("/usr/bin/curl")
            .args([
                "--silent",
                "--max-time",
                "15",
                "--output",
                "/dev/null",
                "--write-out",
                "%{http_code}",
            ])
            .arg(format!("{url}/ping"))
            .output();
        match out {
            Ok(o) if String::from_utf8_lossy(&o.stdout).trim() == "200" => {
                ok("結果の送信先に到達できます")
            }
            Ok(o) => {
                note(&format!(
                    "結果の送信先に今は到達できません (応答 {}) 。終了時に再試行します",
                    String::from_utf8_lossy(&o.stdout).trim()
                ));
                warn_upload = true;
            }
            Err(e) => {
                note(&format!("curl を実行できません: {e}"));
                warn_upload = true;
            }
        }
    }
    if fatal {
        2
    } else if warn_upload {
        3
    } else {
        0
    }
}
