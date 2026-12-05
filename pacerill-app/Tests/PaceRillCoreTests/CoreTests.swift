import XCTest
@testable import PaceRillCore

final class CoreTests: XCTestCase {
    let profiler = "      Current Network Information:\n        home:\n          PHY Mode: 802.11ax\n          Channel: 44 (5GHz, 160MHz)\n          Country Code: JP\n"
    let log = "x Updated AWDL channel sequence to [44 44 44 0 0 0 0 44 6 44 44 44 0 0 0 44], will notify 2 observers\nx Updated AWDL channel sequence to [44 0 44 0 0 0 0 0 6 0 44 0 0 0 0 0], will notify 2 observers\n"

    func testParsesThisMacsOutput() {
        XCTAssertEqual(AdviceCheck.parseWifi(profiler), Wifi(channel: 44, bandGHz: 5, widthMHz: 160))
        XCTAssertEqual(AdviceCheck.parseSequence(log)?.count, 16)
        XCTAssertEqual(AdviceCheck.parseSequence(log)?.first, 44)
        XCTAssertNil(AdviceCheck.parseSequence("Updated AWDL channel sequence to none, x"))
        XCTAssertNil(AdviceCheck.parseWifi("no network"))
    }

    func testChannel44CoversAwdl44AndCh100DoesNot() {
        let seq = AdviceCheck.parseSequence(log)!
        XCTAssertEqual(AdviceCheck.judge(Wifi(channel: 44, bandGHz: 5, widthMHz: 160), seq), .clear(wifiChannel: 44))
        // The ch100/160 MHz block is 100...128, so three of the 16 slots (all 44) are off-channel.
        guard case .stall(_, let share, let want) = AdviceCheck.judge(Wifi(channel: 100, bandGHz: 5, widthMHz: 160), seq) else {
            return XCTFail("expected stall")
        }
        XCTAssertEqual(want, [44])
        XCTAssertEqual(share, 3.0 / 16.0, accuracy: 1e-9)
    }

    func testTwoPointFourAssociationIsNotJudged() {
        let seq = AdviceCheck.parseSequence(log)!
        XCTAssertEqual(AdviceCheck.judge(Wifi(channel: 1, bandGHz: 2, widthMHz: 20), seq), .band24(wifiChannel: 1))
    }

    func testBlockMatchesUniiLayout() {
        XCTAssertEqual(AdviceCheck.block(100, 160), [100, 104, 108, 112, 116, 120, 124, 128])
        XCTAssertEqual(AdviceCheck.block(44, 80), [36, 40, 44, 48])
        XCTAssertEqual(AdviceCheck.block(149, 20), [149])
    }

    func testDecodesRealStatusAndNull() throws {
        let line = #"{"t":5.29,"wall":1795233584.45,"mode":"auto","shaping":true,"signal":true,"signal_src":"hop","signal_note":null,"gateway":"192.168.1.1","hop":"240d:11:ffff:55a::1","gw_rtt_ms":3.31,"hop_rtt_ms":7.8,"iface":"en0","cap_mbps":2000.0,"queue_kb":1024,"target_ms":3.0,"noerror":true,"tx_mbps":0.0,"rx_mbps":0.0,"rtt_ms":7.8,"base_ms":7.8,"q_ms":0.0,"margin_ms":3.0,"action":"hold","base_src":"min","paused":false,"probe_rtt_ms":null,"probe_drained":null}"#
        let st = try XCTUnwrap(Daemon.decodeStatus(line))
        XCTAssertEqual(st.mode, "auto")
        XCTAssertNil(st.mbps)
        XCTAssertEqual(st.capMbps, 2000)
        XCTAssertEqual(st.rttMs, 7.8)
        XCTAssertNil(try Daemon.decodeStatus("null"))
        let fixed = try XCTUnwrap(Daemon.decodeStatus(#"{"mode":"fixed","mbps":100.0,"shaping":true,"signal":true,"signal_src":"gateway","signal_note":"x","gateway":"g","iface":"en0","cap_mbps":100.0,"tx_mbps":1.0,"rx_mbps":2.0,"rtt_ms":null,"base_ms":null,"paused":false}"#))
        XCTAssertEqual(fixed.mbps, 100)
    }

    func testOldDaemonHasNoPublicFieldsAndNewOneDecodes() throws {
        let old = try XCTUnwrap(Daemon.decodeStatus(#"{"mode":"auto","shaping":true,"signal":true,"signal_src":"hop","signal_note":null,"gateway":"g","iface":"en0","cap_mbps":100.0,"tx_mbps":1.0,"rx_mbps":2.0,"rtt_ms":null,"base_ms":null,"paused":false}"#))
        XCTAssertNil(old.version)
        XCTAssertNil(old.holdout)
        XCTAssertNil(old.report)
        XCTAssertNil(old.safetyOff)
        XCTAssertNil(old.down)
        let new = try XCTUnwrap(Daemon.decodeStatus(#"{"mode":"auto","shaping":true,"signal":true,"signal_src":"hop","signal_note":null,"gateway":"g","iface":"en0","cap_mbps":100.0,"tx_mbps":1.0,"rx_mbps":2.0,"rtt_ms":null,"base_ms":null,"paused":false,"version":"0.2.0","holdout":true,"report":{"consent":true,"enabled":true,"last_sent":1795233584},"safety_off":"control loop stalled","down":{"mode":"auto","cap_mbps":640.5,"shaping":true,"target_ms":7.0,"base_ms":null,"margin_ms":null,"action":null,"cut_feedback":null}}"#))
        XCTAssertEqual(new.down, Down(capMbps: 640.5, shaping: true))
        XCTAssertEqual(new.version, "0.2.0")
        XCTAssertEqual(new.holdout, true)
        XCTAssertEqual(new.report, Report(consent: true, enabled: true, lastSent: 1795233584, decided: nil))
        XCTAssertEqual(new.report?.needsAnswer, false)
        XCTAssertEqual(new.safetyOff, "control loop stalled")
        let unsent = try XCTUnwrap(Daemon.decodeStatus(#"{"mode":"off","shaping":false,"signal":false,"signal_src":"gateway","signal_note":null,"gateway":"g","iface":"en0","cap_mbps":0,"tx_mbps":0,"rx_mbps":0,"rtt_ms":null,"base_ms":null,"paused":false,"report":{"consent":false,"enabled":false,"last_sent":null},"safety_off":null}"#))
        XCTAssertEqual(unsent.report?.lastSent, nil)
        XCTAssertNil(unsent.safetyOff)
        let fresh = try XCTUnwrap(Daemon.decodeStatus(#"{"mode":"auto","shaping":false,"signal":true,"signal_src":"hop","signal_note":null,"gateway":"g","iface":"en0","cap_mbps":0,"tx_mbps":0,"rx_mbps":0,"rtt_ms":null,"base_ms":null,"paused":false,"report":{"consent":false,"decided":false,"enabled":false,"last_sent":null},"safety_off":null}"#))
        XCTAssertEqual(fresh.report?.needsAnswer, true)
    }

    func testLanguagesHaveTheSameKeysAndPlaceholdersFill() {
        XCTAssertEqual(L10n.keys("en"), L10n.keys("ja"))
        XCTAssertFalse(L10n.keys("en").isEmpty)
        XCTAssertEqual(L10n.translated("version.withDaemon", arguments: ["0.2.0", "0.2.1"], language: "en"), "PaceRill 0.2.0 · daemon 0.2.1")
        XCTAssertEqual(L10n.translated("mode.fixedValue", arguments: ["100"], language: "ja"), "固定 100 Mbps")
    }

    func testLanguageFollowsTheMac() {
        XCTAssertEqual(L10n.resolveLanguage(["ja-JP", "en-US"]), "ja")
        XCTAssertEqual(L10n.resolveLanguage(["en-JP", "ja-JP"]), "en")
        XCTAssertEqual(L10n.resolveLanguage(["fr-FR"]), "en")
        XCTAssertEqual(L10n.resolveLanguage([]), "en")
    }

    /// Needs the installed daemon: `swift test --filter testLive` (skipped when no socket exists).
    func testLivePollingAndModeSwitch() throws {
        try XCTSkipUnless(FileManager.default.fileExists(atPath: Daemon.daemonSocket), "daemon not installed")
        let p = Poller()
        p.start()
        Thread.sleep(forTimeInterval: 3.5)
        guard case .up = p.snapshot.link else { return XCTFail("\(p.snapshot.link)") }
        XCTAssertGreaterThanOrEqual(p.snapshot.history.count, 3)
        try Daemon.setMode(.fixed(500))
        Thread.sleep(forTimeInterval: 1.5)
        var fixed = false
        if case .up(let st) = p.snapshot.link { fixed = st.mode == "fixed" && st.mbps == 500 }
        try Daemon.setMode(.auto)
        XCTAssertTrue(fixed)
        XCTAssertThrowsError(try Daemon.setMode(.fixed(0)))
    }
}
