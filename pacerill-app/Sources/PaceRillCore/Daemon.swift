import Foundation

/// Client for pacerilld's control socket plus a poller that keeps the latest status and a short
/// history for the graph.

public struct DaemonError: Error, CustomStringConvertible {
    public let description: String
    init(_ d: String) { description = d }
}

/// The fields of `pacerilld ctl status` the UI shows; unknown fields are ignored so the daemon can
/// grow new ones. The optional ones at the end are missing from daemons older than 0.2.
public struct Status: Decodable, Equatable {
    /// "auto", "off" or "fixed" (then `mbps` is set).
    public let mode: String
    public let mbps: Double?
    public let shaping: Bool
    public let signal: Bool
    public let signalSrc: String
    public let signalNote: String?
    public let gateway: String
    public let iface: String
    public let capMbps: Double
    public let txMbps: Double
    public let rxMbps: Double
    public let rttMs: Double?
    public let baseMs: Double?
    public let paused: Bool
    public let version: String?
    /// The current upload or download is left uncontrolled to compare against.
    public let holdout: Bool?
    public let report: Report?
    /// Why the daemon's watchdog took the rules off, while they are off.
    public let safetyOff: String?
    /// The download direction; missing from daemons before download control.
    public let down: Down?
}

public struct Down: Decodable, Equatable {
    /// nil while the download is not controlled (mode off, comparison).
    public let capMbps: Double?
    /// Arriving traffic goes through the cap now (only while downloading).
    public let shaping: Bool
}

public struct Report: Decodable, Equatable {
    /// Agreed to at install time.
    public let consent: Bool
    /// Sending now; off also means no comparison uploads.
    public let enabled: Bool
    /// Unix seconds of the last report that reached the server.
    public let lastSent: Double?
    /// The user answered whether to share; missing from daemons before 0.2.1, which were always
    /// installed by the curl installer that asked.
    public let decided: Bool?

    /// Not answered yet (installed from the .pkg): the app asks once.
    public var needsAnswer: Bool { decided == false }
}

public struct Sample: Equatable {
    public let txMbps: Double
    public let rttMs: Double?
    public let capMbps: Double
}

public enum Link: Equatable {
    /// The daemon answers but has not produced a status yet (just started, no default route).
    case starting
    case up(Status)
    /// Why the daemon could not be reached or its reply not understood.
    case down(String)
}

public enum ModeChange {
    case auto
    case off
    case fixed(Double)

    var command: String {
        switch self {
        case .auto: return "mode auto"
        case .off: return "mode off"
        case .fixed(let m): return "mode fixed \(m)"
        }
    }
}

public enum Daemon {
    static let daemonSocket = "/var/run/pacerill.sock"
    static let devSocket = "/tmp/pacerill.sock"

    static var socketPath: String {
        #if DEBUG
        // A stand-in daemon for checking the menu without touching the real one.
        if let path = ProcessInfo.processInfo.environment["PACERILL_SOCKET"] { return path }
        #endif
        return FileManager.default.fileExists(atPath: daemonSocket) ? daemonSocket : devSocket
    }

    static func request(_ cmd: String) throws -> String {
        let path = socketPath
        func fail(_ what: String) -> DaemonError {
            DaemonError("\(path): \(what): \(String(cString: strerror(errno)))")
        }
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { throw fail("socket") }
        defer { close(fd) }
        var tv = timeval(tv_sec: 2, tv_usec: 0)
        let tvLen = socklen_t(MemoryLayout<timeval>.size)
        var one: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, tvLen)
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, tvLen)
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))

        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let bytes = Array(path.utf8CString)
        guard bytes.count <= MemoryLayout.size(ofValue: addr.sun_path) else {
            throw DaemonError("\(path): socket path too long")
        }
        withUnsafeMutableBytes(of: &addr.sun_path) { buf in
            for (i, b) in bytes.enumerated() { buf[i] = UInt8(bitPattern: b) }
        }
        let connected = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard connected == 0 else { throw fail("connect") }

        let out = Array((cmd + "\n").utf8)
        var sent = 0
        while sent < out.count {
            let n = out[sent...].withUnsafeBytes { write(fd, $0.baseAddress, $0.count) }
            guard n > 0 else { throw fail("write") }
            sent += n
        }
        var reply = Data()
        var buf = [UInt8](repeating: 0, count: 4096)
        while true {
            let n = read(fd, &buf, buf.count)
            if n == 0 { break }
            guard n > 0 else { throw fail("read") }
            reply.append(buf, count: n)
        }
        return String(decoding: reply, as: UTF8.self)
    }

    private static let decoder: JSONDecoder = {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }()

    /// `nil` while the daemon has no status yet (it replies `null`).
    static func decodeStatus(_ reply: String) throws -> Status? {
        do {
            return try decoder.decode(Status?.self, from: Data(reply.utf8))
        } catch {
            throw DaemonError("bad status reply (\(error)): \(reply)")
        }
    }

    static func fetchStatus() throws -> Status? {
        try decodeStatus(request("status"))
    }

    public static func setMode(_ m: ModeChange) throws {
        try command(m.command)
    }

    public static func setReport(_ on: Bool) throws {
        try command(on ? "report on" : "report off")
    }

    /// The answer to the question whose text names downloading apps (`share.body`). Only this lets
    /// the daemon send their names; the menu item shows no text, so it uses `setReport`.
    public static func answerShareQuestion(_ on: Bool) throws {
        try command(on ? "report on download-apps" : "report off")
    }

    /// Sends a command whose reply is `{"ok":true}` or `{"error":…}`.
    static func command(_ cmd: String) throws {
        let reply = try request(cmd)
        struct Reply: Decodable { let ok: Bool?; let error: String? }
        let r: Reply
        do {
            r = try JSONDecoder().decode(Reply.self, from: Data(reply.utf8))
        } catch {
            throw DaemonError("bad reply to `\(cmd)` (\(error)): \(reply)")
        }
        if r.ok == true { return }
        if let e = r.error { throw DaemonError("`\(cmd)`: \(e)") }
        throw DaemonError("unexpected reply to `\(cmd)`: \(reply)")
    }
}

/// Polls once a second on its own queue; readers take a copy of the snapshot.
public final class Poller {
    public static let historyLimit = 300

    private let lock = NSLock()
    private var _link: Link = .starting
    private var _history: [Sample] = []
    private let queue = DispatchQueue(label: "pacerill.poller")
    private var timer: DispatchSourceTimer?

    public init() {}

    public var snapshot: (link: Link, history: [Sample]) {
        lock.lock(); defer { lock.unlock() }
        return (_link, _history)
    }

    public func start() {
        let t = DispatchSource.makeTimerSource(queue: queue)
        t.schedule(deadline: .now(), repeating: 1.0)
        t.setEventHandler { [weak self] in self?.poll() }
        t.resume()
        timer = t
    }

    public func pollNow() {
        queue.async { [weak self] in self?.poll() }
    }

    private func poll() {
        let result: Result<Status?, Error> = Result { try Daemon.fetchStatus() }
        lock.lock(); defer { lock.unlock() }
        switch result {
        case .success(let st?):
            if _history.count == Poller.historyLimit { _history.removeFirst() }
            _history.append(Sample(txMbps: st.txMbps, rttMs: st.rttMs, capMbps: st.capMbps))
            _link = .up(st)
        case .success(nil):
            _link = .starting
        case .failure(let e):
            _link = .down("\(e)")
        }
    }
}
