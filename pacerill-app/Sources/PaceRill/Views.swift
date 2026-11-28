import AppKit
import PaceRillCore

let menuWidth: CGFloat = 300
let sideInset: CGFloat = 14
/// Where a menu item's title starts (after the checkmark column); text blocks line up with it.
let textInset: CGFloat = 30

/// One "icon  label ........ value" line, laid out like the system's info rows in a menu.
final class InfoRowView: NSView {
    private let label = NSTextField(labelWithString: "")
    private let value = NSTextField(labelWithString: "")

    init(symbol: String, title: String) {
        super.init(frame: NSRect(x: 0, y: 0, width: menuWidth, height: 26))
        let icon = NSImageView()
        icon.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
        icon.symbolConfiguration = .init(pointSize: 13, weight: .regular)
        icon.contentTintColor = .secondaryLabelColor
        icon.frame = NSRect(x: sideInset, y: 4, width: 18, height: 18)
        label.stringValue = title
        label.font = .systemFont(ofSize: 13)
        label.textColor = .secondaryLabelColor
        // English titles run longer than the Japanese ones, so the value starts after the title.
        let labelWidth = max(92, ceil(label.intrinsicContentSize.width))
        label.frame = NSRect(x: 40, y: 4, width: labelWidth, height: 18)
        value.font = .systemFont(ofSize: 13, weight: .medium)
        value.alignment = .right
        value.lineBreakMode = .byTruncatingTail
        let valueX = 40 + labelWidth + 4
        value.frame = NSRect(x: valueX, y: 4, width: menuWidth - valueX - sideInset, height: 18)
        [icon, label, value].forEach(addSubview)
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    func set(_ text: String, color: NSColor = .labelColor) {
        if value.stringValue != text { value.stringValue = text }
        value.textColor = color
    }
}

/// A title plus a wrapped detail line; used for the daemon banner and the AWDL advice.
final class TextBlockView: NSView {
    private let title = NSTextField(wrappingLabelWithString: "")
    private let detail = NSTextField(wrappingLabelWithString: "")
    private var shown: (String, String?, Bool)?

    init() {
        super.init(frame: NSRect(x: 0, y: 0, width: menuWidth, height: 30))
        title.font = .systemFont(ofSize: 12, weight: .medium)
        detail.font = .systemFont(ofSize: 11)
        detail.textColor = .secondaryLabelColor
        [title, detail].forEach {
            $0.isSelectable = false
            $0.preferredMaxLayoutWidth = menuWidth - textInset - sideInset
            addSubview($0)
        }
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    private func height(of f: NSTextField) -> CGFloat {
        f.cell!.cellSize(forBounds: NSRect(x: 0, y: 0, width: menuWidth - textInset - sideInset, height: 10_000)).height
    }

    func update(title t: String, detail d: String?, bad: Bool) {
        if let s = shown, s == (t, d, bad) { return }
        shown = (t, d, bad)
        title.stringValue = t
        title.textColor = bad ? .systemRed : .labelColor
        detail.stringValue = d ?? ""
        detail.isHidden = d == nil
        let w = menuWidth - textInset - sideInset
        let th = height(of: title)
        let dh = d == nil ? 0 : height(of: detail)
        let total = 6 + th + (d == nil ? 0 : 2 + dh) + 6
        frame = NSRect(x: 0, y: 0, width: menuWidth, height: total)
        detail.frame = NSRect(x: textInset, y: 6, width: w, height: dh)
        title.frame = NSRect(x: textInset, y: total - 6 - th, width: w, height: th)
    }
}

enum Metric: CaseIterable {
    case tx, rtt, cap

    var label: String {
        switch self {
        case .tx: return L10n.text("metric.tx")
        case .rtt: return L10n.text("metric.rtt")
        case .cap: return L10n.text("metric.cap")
        }
    }

    var unit: String { self == .rtt ? "ms" : "Mbps" }

    var color: NSColor {
        switch self {
        case .tx: return NSColor(srgbRed: 0.88, green: 0.56, blue: 0.29, alpha: 1)
        case .rtt: return NSColor(srgbRed: 0.37, green: 0.72, blue: 0.47, alpha: 1)
        case .cap: return NSColor(srgbRed: 0.42, green: 0.65, blue: 0.94, alpha: 1)
        }
    }

    func value(_ s: Sample) -> Double? {
        switch self {
        case .tx: return s.txMbps
        case .rtt: return s.rttMs
        case .cap: return s.capMbps
        }
    }
}

/// The rounded graph card: header, plot with grid lines, and a legend that switches the series.
final class GraphCardView: NSView {
    var samples: [Sample] = [] { didSet { needsDisplay = true } }
    private(set) var metric: Metric = .tx
    private var legendRects: [(Metric, NSRect)] = []

    init() {
        super.init(frame: NSRect(x: 0, y: 0, width: menuWidth, height: 176))
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    private func text(_ s: String, at p: NSPoint, size: CGFloat, color: NSColor, rightAlignedTo right: CGFloat? = nil) {
        let a: [NSAttributedString.Key: Any] = [.font: NSFont.systemFont(ofSize: size), .foregroundColor: color]
        let str = NSAttributedString(string: s, attributes: a)
        let x = right.map { $0 - str.size().width } ?? p.x
        str.draw(at: NSPoint(x: x, y: p.y))
    }

    override func draw(_ dirtyRect: NSRect) {
        let card = bounds.insetBy(dx: sideInset, dy: 4)
        let outline = NSBezierPath(roundedRect: card, xRadius: 12, yRadius: 12)
        NSColor.labelColor.withAlphaComponent(0.04).setFill()
        outline.fill()
        NSColor.tertiaryLabelColor.setStroke()
        outline.lineWidth = 1
        outline.stroke()

        let values = samples.map { metric.value($0) }
        let top = max((values.compactMap { $0 }.max() ?? 0) * 1.15, 10)
        let plot = NSRect(x: card.minX + 10, y: card.minY + 32, width: card.width - 20, height: card.height - 32 - 30)

        text(L10n.text("graph.header", "\(Int(top.rounded()))", metric.unit), at: NSPoint(x: plot.minX, y: card.maxY - 22),
             size: 11, color: .secondaryLabelColor)
        let latest = values.last.flatMap { $0 }.map { String(format: "%.1f %@", $0, metric.unit) } ?? "—"
        text(latest, at: NSPoint(x: 0, y: card.maxY - 22), size: 11, color: .secondaryLabelColor, rightAlignedTo: plot.maxX)

        NSColor.separatorColor.setStroke()
        for k in 0...6 {
            let y = plot.minY + plot.height * CGFloat(k) / 6
            let g = NSBezierPath()
            g.move(to: NSPoint(x: plot.minX, y: y))
            g.line(to: NSPoint(x: plot.maxX, y: y))
            g.lineWidth = 1
            g.stroke()
        }

        // One stroked run per stretch of consecutive samples; a missing value breaks the line.
        let step = plot.width / CGFloat(Poller.historyLimit - 1)
        let n = values.count
        var line: NSBezierPath?
        func flush() {
            if let l = line {
                metric.color.setStroke()
                l.lineWidth = 1.5
                l.lineJoinStyle = .round
                l.stroke()
            }
            line = nil
        }
        for (i, v) in values.enumerated() {
            guard let v else { flush(); continue }
            let p = NSPoint(x: plot.maxX - CGFloat(n - 1 - i) * step, y: plot.minY + plot.height * CGFloat(v / top))
            if line == nil { line = NSBezierPath(); line!.move(to: p) } else { line!.line(to: p) }
        }
        flush()

        legendRects = []
        var x = card.minX + 12
        for m in Metric.allCases {
            let color: NSColor = m == metric ? .labelColor : .secondaryLabelColor
            let y = card.minY + 9
            m.color.setFill()
            NSBezierPath(ovalIn: NSRect(x: x, y: y + 2, width: 9, height: 9)).fill()
            text(m.label, at: NSPoint(x: x + 13, y: y - 1), size: 11, color: color)
            let w: CGFloat = 13 + NSAttributedString(string: m.label, attributes: [.font: NSFont.systemFont(ofSize: 11)]).size().width
            legendRects.append((m, NSRect(x: x - 4, y: y - 6, width: w + 14, height: 22)))
            x += w + 14
        }
    }

    override func mouseDown(with event: NSEvent) {
        let p = convert(event.locationInWindow, from: nil)
        if let hit = legendRects.first(where: { $0.1.contains(p) }) {
            metric = hit.0
            needsDisplay = true
        }
    }
}
