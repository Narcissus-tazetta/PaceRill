import Foundation

/// Compares the Wi-Fi channel with AWDL's channel sequence, without root. AWDL slots on a 5 GHz
/// channel outside the Wi-Fi channel's block pull the radio off the infrastructure channel, which
/// shows up as a periodic stall (every 512 TU) on this Mac.

public enum Advice: Equatable {
    case checking
    /// Not associated to Wi-Fi (wired, or off).
    case noWifi
    /// Associated on 2.4 GHz, where the 5 GHz channel comparison does not apply and no effect of
    /// AWDL has been measured.
    case band24(wifiChannel: Int)
    /// AWDL is down or has no channel sequence, so it cannot interrupt Wi-Fi.
    case noSchedule(wifiChannel: Int)
    /// AWDL's 5 GHz slots all fall inside the Wi-Fi channel's block.
    case clear(wifiChannel: Int)
    /// `offShare`: share of AWDL's 524 ms cycle spent on a 5 GHz channel outside the Wi-Fi block.
    case stall(wifiChannel: Int, offShare: Double, want: [Int])
    case failed(String)
}

struct Wifi: Equatable {
    let channel: Int
    let bandGHz: Int
    let widthMHz: Int
}

public enum AdviceCheck {
    static func parseWifi(_ profiler: String) -> Wifi? {
        guard let after = profiler.components(separatedBy: "Current Network Information:").dropFirst().first,
              let rest = after.components(separatedBy: "Channel: ").dropFirst().first else { return nil }
        // "44 (5GHz, 160MHz)\n..."
        let scanner = Scanner(string: rest)
        guard let ch = scanner.scanInt(), scanner.scanString("(") != nil,
              let band = scanner.scanInt(), scanner.scanString("GHz,") != nil,
              let width = scanner.scanInt() else { return nil }
        return Wifi(channel: ch, bandGHz: band, widthMHz: width)
    }

    /// The newest sequence in the log; nil when AWDL last reported "none" or never reported.
    static func parseSequence(_ log: String) -> [Int]? {
        let key = "Updated AWDL channel sequence to "
        guard let r = log.range(of: key, options: .backwards) else { return nil }
        let tail = log[r.upperBound...]
        guard tail.hasPrefix("["), let end = tail.firstIndex(of: "]") else { return nil }
        let nums = tail[tail.index(after: tail.startIndex)..<end].split(separator: " ").map { Int($0) }
        return nums.contains(nil) ? nil : nums.compactMap { $0 }
    }

    /// 5 GHz channels in the same width-aligned block as `channel` (UNII numbering from 36).
    static func block(_ channel: Int, _ width: Int) -> [Int] {
        if width <= 20 { return [channel] }
        let n = width / 20
        let base = 36 + (channel - 36) / (4 * n) * 4 * n
        return stride(from: 0, to: 4 * n, by: 4).map { base + $0 }
    }

    static func judge(_ wifi: Wifi, _ seq: [Int]) -> Advice {
        if wifi.bandGHz != 5 { return .band24(wifiChannel: wifi.channel) }
        let home = block(wifi.channel, wifi.widthMHz)
        // 2.4 GHz AWDL slots did not stall a 5 GHz association on this Mac (N1 chip), so only
        // 5 GHz slots count.
        let off = seq.filter { $0 >= 36 && !home.contains($0) }
        if off.isEmpty { return .clear(wifiChannel: wifi.channel) }
        return .stall(wifiChannel: wifi.channel, offShare: Double(off.count) / Double(seq.count),
                      want: Array(Set(off)).sorted())
    }

    static func run(_ cmd: String, _ args: [String]) throws -> String {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: cmd.hasPrefix("/") ? cmd : "/usr/sbin/\(cmd)")
        p.arguments = args
        let out = Pipe(), err = Pipe()
        p.standardOutput = out
        p.standardError = err
        do { try p.run() } catch { throw DaemonError("\(cmd): \(error)") }
        // Read before waiting: a full pipe would block the child forever.
        let data = out.fileHandleForReading.readDataToEndOfFile()
        let errData = err.fileHandleForReading.readDataToEndOfFile()
        p.waitUntilExit()
        guard p.terminationStatus == 0 else {
            throw DaemonError("\(cmd) \(args.joined(separator: " ")): exit \(p.terminationStatus) \(String(decoding: errData, as: UTF8.self))")
        }
        return String(decoding: data, as: UTF8.self)
    }

    /// Runs the real commands (about 11 s, mostly system_profiler).
    public static func check() -> Advice {
        do {
            let profiler = try run("system_profiler", ["SPAirPortDataType"])
            guard let wifi = parseWifi(profiler) else { return .noWifi }
            // ifconfig exits non-zero only if the interface is missing, which is a real error.
            let awdlActive = try run("/sbin/ifconfig", ["awdl0"]).contains("status: active")
            let log = try run("/usr/bin/log", [
                "show", "--last", "180m", "--info", "--debug", "--predicate",
                #"process == "wifip2pd" AND eventMessage CONTAINS "AWDL channel sequence""#,
            ])
            if awdlActive, let seq = parseSequence(log), !seq.isEmpty { return judge(wifi, seq) }
            return .noSchedule(wifiChannel: wifi.channel)
        } catch {
            return .failed("\(error)")
        }
    }
}

/// Re-checks at start, every 10 minutes and when the daemon's route changes.
public final class AdviceMonitor {
    private let lock = NSLock()
    private var _advice: Advice = .checking
    private let route: () -> String?

    /// `route` identifies the current network (e.g. "en0 192.168.1.1"); nil when unknown.
    public init(route: @escaping () -> String?) { self.route = route }

    public var advice: Advice {
        lock.lock(); defer { lock.unlock() }
        return _advice
    }

    private func set(_ a: Advice) {
        lock.lock(); _advice = a; lock.unlock()
    }

    public func start() {
        let t = Thread { [self] in
            while true {
                let before = route()
                set(AdviceCheck.check())
                let done = Date()
                while done.timeIntervalSinceNow > -600 {
                    Thread.sleep(forTimeInterval: 5)
                    // A missing route is not a change.
                    if let a = before, let b = route(), a != b { break }
                }
                set(.checking)
            }
        }
        t.name = "pacerill.advice"
        t.start()
    }
}
