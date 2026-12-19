import AppKit
import PaceRillCore

final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private let poller = Poller()
    private let updates = UpdateService()
    /// A mode or data-sharing change is on its way to the daemon.
    private var isChanging = false
    private var activeMode: ModeChange = .auto
    private let toggleItem = NSMenuItem(title: "", action: #selector(toggleMode), keyEquivalent: "")
    private lazy var adviceMonitor = AdviceMonitor(route: { [poller] in
        if case .up(let st) = poller.snapshot.link { return "\(st.iface) \(st.gateway)" }
        return nil
    })

    private let statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    private let menu = NSMenu()
    private var isOpen = false
    /// Why the last change failed; shown in the banner until a change succeeds.
    private var lastError: (title: String, detail: String)?
    /// The data-sharing question was shown in this run; asked again next launch if the answer
    /// did not reach the daemon.
    private var askedToShare = false

    private let banner = TextBlockView()
    private var bannerItem = NSMenuItem()
    private let modeRow = InfoRowView(symbol: "slider.horizontal.3", title: L10n.text("row.mode"))
    private let stateRow = InfoRowView(symbol: "waveform.path.ecg", title: L10n.text("row.state"))
    private let holdoutBlock = TextBlockView()
    private var holdoutItem = NSMenuItem()
    private let trafficRow = InfoRowView(symbol: "arrow.up.arrow.down", title: L10n.text("row.traffic"))
    private let delayRow = InfoRowView(symbol: "timer", title: L10n.text("row.delay"))
    private let capRow = InfoRowView(symbol: "gauge.with.dots.needle.67percent", title: L10n.text("row.cap"))
    private let signalRow = InfoRowView(symbol: "dot.radiowaves.left.and.right", title: L10n.text("row.signal"))
    private let routeRow = InfoRowView(symbol: "wifi", title: L10n.text("row.route"))
    private let graph = GraphCardView()
    private let adviceBlock = TextBlockView()
    private let autoItem = NSMenuItem(title: L10n.text("mode.auto"), action: #selector(chooseAuto), keyEquivalent: "")
    private let offItem = NSMenuItem(title: L10n.text("mode.off"), action: #selector(chooseOff), keyEquivalent: "")
    private let fixedItem = NSMenuItem(title: L10n.text("mode.fixedMenu"), action: nil, keyEquivalent: "")
    private var fixedChoices: [NSMenuItem] = []
    private let reportItem = NSMenuItem(title: L10n.text("menu.report"), action: #selector(toggleReport), keyEquivalent: "")
    private let updateItem = NSMenuItem(title: L10n.text("menu.checkForUpdates"), action: #selector(checkForUpdates), keyEquivalent: "")
    private let uninstallItem = NSMenuItem(title: L10n.text("menu.uninstall"), action: #selector(uninstall), keyEquivalent: "")
    private let versionItem = NSMenuItem(title: "", action: nil, keyEquivalent: "")

    private let appVersion = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "dev"
    /// Installed with the app by the public installer; a build from `swift build` has none.
    private let uninstaller = Bundle.main.path(forResource: "uninstall", ofType: "sh")
    private let lastSentFormat: DateFormatter = {
        let f = DateFormatter()
        f.locale = Locale(identifier: L10n.language)
        f.dateStyle = .medium
        f.timeStyle = .short
        return f
    }()

    func applicationDidFinishLaunching(_ notification: Notification) {
        statusItem.button?.image = routerIcon()
        buildMenu()
        statusItem.menu = menu
        poller.start()
        adviceMonitor.start()
        // .common so the open menu keeps refreshing: menu tracking runs in its own run loop mode.
        let timer = Timer(timeInterval: 1, repeats: true) { [weak self] _ in
            if self?.isOpen == true { self?.refresh() }
            self?.askToShareIfNeeded()
        }
        RunLoop.main.add(timer, forMode: .common)
        #if DEBUG
        // `-PopUpMenu YES`: opens the menu at a fixed place for screenshots, since a crowded menu
        // bar can hide the status item and it cannot be clicked through accessibility.
        if UserDefaults.standard.bool(forKey: "PopUpMenu") {
            DispatchQueue.main.asyncAfter(deadline: .now() + 3) { [self] in
                NSApp.activate()
                menu.popUp(positioning: nil, at: NSPoint(x: 200, y: 900), in: nil)
            }
        }
        // `-DumpMenu DIR`: writes each item (text) and each custom view (PNG) without showing
        // anything; `-DumpToggleReport YES` first flips data sharing, to check the round trip.
        if let dir = UserDefaults.standard.string(forKey: "DumpMenu") {
            DispatchQueue.main.asyncAfter(deadline: .now() + 2.5) { [self] in
                if UserDefaults.standard.bool(forKey: "DumpToggleReport") { toggleReport() }
                DispatchQueue.main.asyncAfter(deadline: .now() + 2.5) { [self] in
                    refresh()
                    dumpMenu(to: URL(fileURLWithPath: dir))
                    NSApp.terminate(nil)
                }
            }
        }
        #endif
    }

    #if DEBUG
    private func dumpMenu(to dir: URL) {
        try! FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        var lines: [String] = []
        for (i, item) in menu.items.enumerated() {
            let flags = "\(item.isHidden ? "hidden " : "")\(item.isEnabled ? "" : "disabled ")\(item.state == .on ? "checked " : "")"
            if item.isSeparatorItem { lines.append("\(i) ----"); continue }
            if let v = item.view {
                let rep = v.bitmapImageRepForCachingDisplay(in: v.bounds)!
                v.cacheDisplay(in: v.bounds, to: rep)
                try! rep.representation(using: .png, properties: [:])!.write(to: dir.appendingPathComponent("item\(i).png"))
                lines.append("\(i) [view \(Int(v.frame.width))x\(Int(v.frame.height))] \(flags)")
                continue
            }
            let sub = item.subtitle.map { " / \($0)" } ?? ""
            let children = item.submenu.map { " > " + $0.items.map { "\($0.title)\($0.state == .on ? "✓" : "")" }.joined(separator: ", ") } ?? ""
            lines.append("\(i) \(item.title)\(sub) \(flags)\(children)")
        }
        try! lines.joined(separator: "\n").write(to: dir.appendingPathComponent("menu.txt"), atomically: true, encoding: .utf8)
        // The visible custom views stacked on the menu background color, for looking at.
        let views = menu.items.filter { !$0.isHidden }.compactMap(\.view)
        let size = NSSize(width: menuWidth, height: views.reduce(0) { $0 + $1.frame.height })
        let sheet = NSImage(size: size, flipped: true) { _ in
            NSColor.windowBackgroundColor.setFill()
            NSRect(origin: .zero, size: size).fill()
            var y: CGFloat = 0
            for v in views {
                let rep = v.bitmapImageRepForCachingDisplay(in: v.bounds)!
                v.cacheDisplay(in: v.bounds, to: rep)
                rep.draw(in: NSRect(x: 0, y: y, width: v.frame.width, height: v.frame.height), from: .zero,
                         operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
                y += v.frame.height
            }
            return true
        }
        let tiff = sheet.tiffRepresentation!
        try! NSBitmapImageRep(data: tiff)!.representation(using: .png, properties: [:])!
            .write(to: dir.appendingPathComponent("views.png"))
    }
    #endif

    private func buildMenu() {
        menu.autoenablesItems = false
        menu.delegate = self
        func add(_ v: NSView) -> NSMenuItem {
            let i = NSMenuItem()
            i.view = v
            menu.addItem(i)
            return i
        }
        bannerItem = add(banner)
        bannerItem.isHidden = true
        toggleItem.target = self
        menu.addItem(toggleItem)
        [modeRow, stateRow].forEach { _ = add($0) }
        holdoutBlock.update(title: L10n.text("holdout.title"), detail: L10n.text("holdout.detail"), bad: false)
        holdoutItem = add(holdoutBlock)
        holdoutItem.isHidden = true
        menu.addItem(.separator())
        [trafficRow, delayRow, capRow, signalRow, routeRow].forEach { _ = add($0) }
        _ = add(graph)
        menu.addItem(.separator())

        [autoItem, offItem].forEach { $0.target = self; menu.addItem($0) }
        let sub = NSMenu()
        for mbps in [50.0, 100, 200, 500] {
            let i = NSMenuItem(title: "\(Int(mbps)) Mbps", action: #selector(chooseFixed(_:)), keyEquivalent: "")
            i.target = self
            i.representedObject = NSNumber(value: mbps)
            sub.addItem(i)
            fixedChoices.append(i)
        }
        fixedItem.submenu = sub
        menu.addItem(fixedItem)
        menu.addItem(.separator())
        _ = add(adviceBlock)
        menu.addItem(.separator())

        for item in [reportItem, updateItem, uninstallItem] {
            item.target = self
            menu.addItem(item)
        }
        reportItem.isHidden = true
        updateItem.isEnabled = updates.isAvailable
        if !updates.isAvailable { updateItem.subtitle = L10n.text("menu.updatesUnavailable") }
        uninstallItem.isEnabled = uninstaller != nil
        if uninstaller == nil { uninstallItem.subtitle = L10n.text("menu.uninstallUnavailable") }
        menu.addItem(.separator())
        versionItem.isEnabled = false
        menu.addItem(versionItem)
        let quit = NSMenuItem(title: L10n.text("menu.quit"), action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        menu.addItem(quit)
        refresh()
    }

    func menuWillOpen(_ menu: NSMenu) {
        isOpen = true
        refresh()
        poller.pollNow()
    }

    func menuDidClose(_ menu: NSMenu) { isOpen = false }

    @objc private func toggleMode() {
        guard case .up(let status) = poller.snapshot.link else { return }
        change(status.mode == "off" ? activeMode : .off)
    }

    @objc private func chooseAuto() { change(.auto) }
    @objc private func chooseOff() { change(.off) }
    @objc private func chooseFixed(_ item: NSMenuItem) {
        guard let mbps = (item.representedObject as? NSNumber)?.doubleValue else { return }
        change(.fixed(mbps))
    }

    private func change(_ m: ModeChange) {
        send(failure: L10n.text("banner.modeFailed")) { try Daemon.setMode(m) }
    }

    @objc private func toggleReport() {
        guard case .up(let st) = poller.snapshot.link, let report = st.report else { return }
        send(failure: L10n.text("banner.reportFailed")) { try Daemon.setReport(!report.enabled) }
    }

    /// The .pkg installer cannot ask, so a fresh install asks here once. Until it is answered
    /// nothing is sent and nothing is left uncontrolled.
    private func askToShareIfNeeded() {
        guard !askedToShare, case .up(let st) = poller.snapshot.link, st.report?.needsAnswer == true else { return }
        askedToShare = true
        // Out of the timer callback: the modal session would otherwise run inside it.
        DispatchQueue.main.async { [self] in
            NSApp.activate()
            let alert = NSAlert()
            alert.messageText = L10n.text("share.title")
            alert.informativeText = L10n.text("share.body")
            let yes = alert.addButton(withTitle: L10n.text("share.yes"))
            let no = alert.addButton(withTitle: L10n.text("share.no"))
            // Neither answer is the default: Return must not agree for the user.
            yes.keyEquivalent = ""
            no.keyEquivalent = "\u{1b}"
            // A menu bar app is not brought forward reliably; the Installer window may be on top.
            alert.window.level = .floating
            let on = alert.runModal() == .alertFirstButtonReturn
            send(failure: L10n.text("banner.reportFailed")) { try Daemon.answerShareQuestion(on) }
        }
    }

    private func send(failure: String, _ work: @escaping () throws -> Void) {
        guard !isChanging else { return }
        isChanging = true
        refresh()
        DispatchQueue.global().async { [weak self] in
            let result = Result { try work() }
            DispatchQueue.main.async {
                guard let self else { return }
                self.isChanging = false
                if case .failure(let e) = result {
                    self.lastError = (failure, "\(e)")
                } else {
                    self.lastError = nil
                }
                self.poller.pollNow()
            }
        }
    }

    @objc private func checkForUpdates() { updates.checkForUpdates() }

    @objc private func uninstall() {
        guard let uninstaller else { return }
        NSApp.activate()
        let confirm = NSAlert()
        confirm.messageText = L10n.text("uninstall.title")
        confirm.informativeText = L10n.text("uninstall.body")
        confirm.alertStyle = .warning
        confirm.addButton(withTitle: L10n.text("uninstall.button")).hasDestructiveAction = true
        confirm.addButton(withTitle: L10n.text("common.cancel"))
        guard confirm.runModal() == .alertFirstButtonReturn else { return }

        // The script removes the per-user parts too, so it is told whose they are; as root it
        // cannot tell who opened the menu. It leaves this app's launchd job to the app, since
        // booting the job out would also kill the script.
        let command = "/bin/sh \(shellQuoted(uninstaller)) \(getuid()) --from-app"
        let script = "do shell script \(appleScriptQuoted(command)) with administrator privileges"
        var error: NSDictionary?
        NSAppleScript(source: script)!.executeAndReturnError(&error)
        if let error {
            // -128: the password prompt was cancelled; nothing was removed.
            if error[NSAppleScript.errorNumber] as? Int == -128 { return }
            let failed = NSAlert()
            failed.messageText = L10n.text("uninstall.failed")
            failed.informativeText = error[NSAppleScript.errorMessage] as? String ?? "\(error)"
            failed.runModal()
            return
        }
        // The app and its login item are gone; a normal exit keeps launchd from restarting it.
        NSApp.terminate(nil)
    }

    private func shellQuoted(_ s: String) -> String {
        "'" + s.replacingOccurrences(of: "'", with: #"'\''"#) + "'"
    }

    private func appleScriptQuoted(_ s: String) -> String {
        "\"" + s.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "\"", with: "\\\"") + "\""
    }

    private func refresh() {
        let (link, history) = poller.snapshot
        var bannerText: (String, String?, Bool)?
        if let e = lastError { bannerText = (e.title, e.detail, true) }
        var st: Status?
        switch link {
        case .up(let s): st = s
        case .starting:
            bannerText = bannerText ?? (L10n.text("banner.starting.title"), L10n.text("banner.starting.detail"), false)
        case .down(let why):
            bannerText = bannerText ?? (L10n.text("banner.down.title"), why, true)
        }
        if let reason = st?.safetyOff {
            bannerText = bannerText ?? (L10n.text("banner.safetyOff.title"), reason, true)
        }
        let canChange = st != nil && !isChanging
        for item in [toggleItem, autoItem, offItem, fixedItem, reportItem] + fixedChoices {
            item.isEnabled = canChange
        }
        toggleItem.title = L10n.text(st.map { $0.mode != "off" } == true ? "menu.control.off" : "menu.control.on")
        if let b = bannerText {
            banner.update(title: b.0, detail: b.1, bad: b.2)
            bannerItem.isHidden = false
        } else {
            bannerItem.isHidden = true
        }
        holdoutItem.isHidden = st?.holdout != true
        versionItem.title = st?.version.map { L10n.text("version.withDaemon", appVersion, $0) }
            ?? L10n.text("version.app", appVersion)

        if let report = st?.report {
            reportItem.isHidden = false
            reportItem.state = report.enabled ? .on : .off
            reportItem.subtitle = reportSubtitle(report)
        } else {
            reportItem.isHidden = true
        }

        if let st {
            if st.mode == "auto" { activeMode = .auto }
            if st.mode == "fixed", let mbps = st.mbps { activeMode = .fixed(mbps) }
            modeRow.set(modeText(st))
            stateRow.set(stateText(st))
            trafficRow.set(String(format: "%.1f / %.1f Mbps", st.txMbps, st.rxMbps))
            delayRow.set(delayText(st))
            capRow.set(capText(st))
            signalRow.set(signalText(st), color: st.signal ? .labelColor : .systemRed)
            routeRow.set("\(st.iface) → \(st.gateway)")
            autoItem.state = st.mode == "auto" ? .on : .off
            offItem.state = st.mode == "off" ? .on : .off
            let fixedNow = st.mode == "fixed" ? st.mbps : nil
            for i in fixedChoices {
                i.state = (i.representedObject as? NSNumber)?.doubleValue == fixedNow ? .on : .off
            }
            fixedItem.state = fixedNow != nil ? .on : .off
        } else {
            [modeRow, stateRow, trafficRow, delayRow, capRow, signalRow, routeRow].forEach { $0.set("—") }
            [autoItem, offItem, fixedItem].forEach { $0.state = .off }
            fixedChoices.forEach { $0.state = .off }
        }
        graph.samples = history
        updateAdvice(adviceMonitor.advice)
    }

    private func reportSubtitle(_ r: Report) -> String {
        guard r.enabled else { return L10n.text("report.off") }
        guard let sent = r.lastSent else { return L10n.text("report.notYet") }
        return L10n.text("report.lastSent", lastSentFormat.string(from: Date(timeIntervalSince1970: sent)))
    }

    private func modeText(_ st: Status) -> String {
        switch (st.mode, st.mbps) {
        case ("auto", _): return L10n.text("mode.auto")
        case ("off", _): return L10n.text("mode.off")
        case (_, let m?): return L10n.text("mode.fixedValue", String(format: "%.0f", m))
        default: return st.mode
        }
    }

    private func stateText(_ st: Status) -> String {
        if st.safetyOff != nil { return L10n.text("state.safetyOff") }
        // A comparison takes the upload rules off, which would otherwise read as no route.
        if st.holdout == true { return L10n.text("state.holdout") }
        if !st.shaping && st.mode != "off" { return L10n.text("state.noRoute") }
        if st.paused { return L10n.text("state.probing") }
        if st.down?.shaping == true { return L10n.text("state.downShaping") }
        return L10n.text("state.running")
    }

    /// "↑130 / ↓640 Mbps" with a download cap, "130 Mbps" for daemons without download control.
    private func capText(_ st: Status) -> String {
        let up = st.shaping ? String(format: "%.0f", st.capMbps) : "—"
        guard let down = st.down else { return st.shaping ? "\(up) Mbps" : "—" }
        let dn = down.capMbps.map { String(format: "%.0f", $0) } ?? "—"
        return "↑\(up) / ↓\(dn) Mbps"
    }

    private func delayText(_ st: Status) -> String {
        switch (st.rttMs, st.baseMs) {
        case (let r?, let b?): return String(format: "%.1f ms (%+.1f)", r, r - b)
        case (let r?, nil): return String(format: "%.1f ms", r)
        default: return "—"
        }
    }

    private func signalText(_ st: Status) -> String {
        let src = L10n.text(st.signalSrc == "hop" ? "signal.hop" : "signal.gateway")
        return st.signal ? src : L10n.text("signal.noReply", src)
    }

    private func updateAdvice(_ a: Advice) {
        switch a {
        case .checking:
            adviceBlock.update(title: L10n.text("advice.checking"), detail: nil, bad: false)
        case .noWifi:
            adviceBlock.update(title: L10n.text("advice.noWifi"), detail: nil, bad: false)
        case .noSchedule(let ch):
            adviceBlock.update(title: L10n.text("advice.noSchedule.title", "\(ch)"),
                               detail: L10n.text("advice.noSchedule.detail"), bad: false)
        case .band24(let ch):
            adviceBlock.update(title: L10n.text("advice.band24.title", "\(ch)"),
                               detail: L10n.text("advice.band24.detail"), bad: false)
        case .clear(let ch):
            adviceBlock.update(title: L10n.text("advice.clear.title", "\(ch)"),
                               detail: L10n.text("advice.clear.detail"), bad: false)
        case .stall(let ch, let share, let want):
            let list = want.map { "ch\($0)" }.joined(separator: L10n.text("list.separator"))
            adviceBlock.update(
                title: L10n.text("advice.stall.title", "\(ch)"),
                detail: L10n.text("advice.stall.detail", list, String(format: "%.0f", share * 100)),
                bad: true)
        case .failed(let why):
            adviceBlock.update(title: L10n.text("advice.failed"), detail: why, bad: true)
        }
    }
}
