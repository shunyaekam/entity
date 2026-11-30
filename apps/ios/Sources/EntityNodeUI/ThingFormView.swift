import EntityNodeKit
import SwiftUI
import WebKit
#if os(iOS)
import PDFKit
import UIKit
#elseif os(macOS)
import AppKit
#endif

/// Renders a `SceneThing` in its true visual form (`apps/shell/README.md`, `apps/shell/src/forms.js`):
/// server/node, person, message, code/terminal, photo (real blob), pdf/doc/note (real PDFKit/text blob),
/// plan, variant, and view (sandboxed WKWebView).
public struct ThingFormView: View {
    public let thing: SceneThing
    public let isFocused: Bool
    public let isDimmed: Bool
    public let stackCount: Int
    public let fetchBlob: (@Sendable (String, Int?) async -> BlobPayload?)?
    public let onHeaderTap: (() -> Void)?
    public let headerDragGesture: AnyGesture<Void>?

    public init(
        thing: SceneThing,
        isFocused: Bool = false,
        isDimmed: Bool = false,
        stackCount: Int = 0,
        fetchBlob: (@Sendable (String, Int?) async -> BlobPayload?)? = nil,
        onHeaderTap: (() -> Void)? = nil,
        headerDragGesture: AnyGesture<Void>? = nil
    ) {
        self.thing = thing
        self.isFocused = isFocused
        self.isDimmed = isDimmed
        self.stackCount = stackCount
        self.fetchBlob = fetchBlob
        self.onHeaderTap = onHeaderTap
        self.headerDragGesture = headerDragGesture
    }

    private var accent: Color { EntityTheme.color(for: thing.state) }
    private var isOpen: Bool { thing.open == true }
    private var isPutAway: Bool { (thing.z ?? 0) <= TouchKernel.farZ }

    public var body: some View {
        let baseScale = pow(2.0, 0.22 * (thing.z ?? 0)) * (isFocused ? 1.08 : (isDimmed ? 0.90 : 1.0))
        let baseOpacity: Double = {
            let z = thing.z ?? 0
            let zAlpha = z < 0 ? max(0.24, 1.0 + 0.24 * z) : 1.0
            return zAlpha * (isDimmed ? 0.42 : 1.0)
        }()

        ZStack(alignment: .topTrailing) {
            contentForKind
                .frame(width: cardWidth)
                .background(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .fill(EntityTheme.surface.opacity(isFocused ? 0.98 : 0.92))
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .strokeBorder(
                            isFocused ? accent : (thing.state == .needs ? EntityTheme.amber : (thing.state == .working ? EntityTheme.cyan.opacity(0.75) : EntityTheme.hairline)),
                            lineWidth: (isFocused || thing.state == .needs) ? 1.5 : 1
                        )
                )
                .shadow(color: thing.state == .needs ? EntityTheme.amber.opacity(0.25) : (thing.state == .working ? EntityTheme.cyan.opacity(0.18) : .black.opacity(0.45)), radius: isFocused ? 16 : 8, y: 4)

            if stackCount > 0 {
                Text("+\(stackCount)")
                    .font(.system(size: 10, weight: .bold, design: .monospaced))
                    .foregroundStyle(EntityTheme.bg)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(Capsule().fill(EntityTheme.cyan))
                    .offset(x: 6, y: -6)
            }
        }
        .scaleEffect(baseScale)
        .opacity(baseOpacity)
        .animation(.spring(response: 0.22, dampingFraction: 0.84), value: thing.open)
        .animation(.spring(response: 0.22, dampingFraction: 0.84), value: thing.z)
        .animation(.spring(response: 0.22, dampingFraction: 0.84), value: isFocused)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(thing.label), \(thing.kind), \(thing.state.rawValue)")
    }

    private var cardWidth: CGFloat {
        let kind = thing.kind.lowercased()
        if kind == "view" {
            if let sz = thing.size, sz.count == 2 {
                return CGFloat(min(isOpen ? 460 : 340, max(210, sz[0])))
            }
            return isOpen ? 360 : 270
        }
        if isPutAway { return 120 }
        if kind == "photo" || kind == "image" {
            return isOpen ? 280 : 196
        }
        if kind == "pdf" || kind == "doc" || kind == "note" || kind == "paper" {
            return isOpen ? 272 : 192
        }
        return isOpen ? 240 : 178
    }

    @ViewBuilder
    private var contentForKind: some View {
        switch thing.kind.lowercased() {
        case "person", "face":
            personCard
        case "message", "mail", "chat":
            messageCard
        case "code", "terminal":
            codeCard
        case "photo", "image":
            photoCard
        case "pdf", "doc", "note", "paper", "file":
            artifactDocCard
        case "view":
            sandboxedViewCard
        case "variant":
            variantCard
        case "plan":
            planCard
        default:
            genericNodeCard
        }
    }

    private var headerStrip: some View {
        HStack(spacing: 6) {
            Circle()
                .fill(accent)
                .frame(width: 7, height: 7)
            Image(systemName: sfSymbol)
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(accent)
            Text(thing.label)
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(EntityTheme.ink)
                .lineLimit(1)
            Spacer(minLength: 2)
            stateGlyph
        }
    }

    @ViewBuilder
    private var stateGlyph: some View {
        switch thing.state {
        case .working:
            Text("RUN")
                .font(.system(size: 9, weight: .bold, design: .monospaced))
                .foregroundStyle(EntityTheme.cyan)
        case .needs:
            Text("NEEDS")
                .font(.system(size: 9, weight: .bold, design: .monospaced))
                .foregroundStyle(EntityTheme.bg)
                .padding(.horizontal, 5)
                .padding(.vertical, 1.5)
                .background(Capsule().fill(EntityTheme.amber))
        case .done:
            Image(systemName: "checkmark")
                .font(.system(size: 10, weight: .bold))
                .foregroundStyle(EntityTheme.emerald)
        case .idle:
            EmptyView()
        }
    }

    private var genericNodeCard: some View {
        VStack(alignment: .leading, spacing: 6) {
            headerStrip
            if thing.icon == "server" || thing.label.lowercased().contains("server") {
                // Physical server LED bank
                HStack(spacing: 4) {
                    ForEach(0..<4, id: \.self) { i in
                        RoundedRectangle(cornerRadius: 1.5)
                            .fill(i == 0 ? accent : (thing.state == .working && i < 3 ? EntityTheme.cyan.opacity(0.6) : EntityTheme.hairline))
                            .frame(width: i == 0 ? 18 : 8, height: 3)
                    }
                    Spacer()
                    Text(thing.kind.uppercased())
                        .font(.system(size: 8.5, weight: .medium, design: .monospaced))
                        .foregroundStyle(EntityTheme.inkDim)
                }
            }
            if let sub = thing.sub, !sub.isEmpty {
                Text(sub)
                    .font(.system(size: 11))
                    .foregroundStyle(EntityTheme.inkMuted)
                    .lineLimit(isOpen ? 4 : 1)
            }
            if isOpen, let body = thing.body, !body.isEmpty {
                Divider().overlay(EntityTheme.hairline.opacity(0.6))
                Text(body)
                    .font(.system(size: 11.5))
                    .foregroundStyle(EntityTheme.ink)
                    .fixedSize(horizontal: false, vertical: true)
            } else if isOpen && thing.state == .working {
                HStack(spacing: 6) {
                    ProgressView().scaleEffect(0.65).tint(EntityTheme.cyan)
                    Text("Running…")
                        .font(.system(size: 10.5, design: .monospaced))
                        .foregroundStyle(EntityTheme.cyan)
                }
                .padding(.top, 2)
            }
        }
        .padding(10)
    }

    private var personCard: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                ZStack {
                    Circle()
                        .fill(accent.opacity(0.18))
                        .frame(width: 28, height: 28)
                    Text(initials(for: thing.label))
                        .font(.system(size: 11, weight: .bold, design: .monospaced))
                        .foregroundStyle(accent)
                }
                VStack(alignment: .leading, spacing: 1) {
                    Text(thing.label)
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(EntityTheme.ink)
                        .lineLimit(1)
                    if let sub = thing.sub {
                        Text(sub)
                            .font(.system(size: 10.5))
                            .foregroundStyle(EntityTheme.inkMuted)
                            .lineLimit(1)
                    }
                }
                Spacer(minLength: 2)
                stateGlyph
            }
            if isOpen || thing.state == .needs, let body = thing.body, !body.isEmpty {
                Text("“\(body)”")
                    .font(.system(size: 11.5))
                    .foregroundStyle(EntityTheme.ink)
                    .padding(7)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: 8).fill(EntityTheme.elevated))
            }
        }
        .padding(10)
    }

    private var messageCard: some View {
        VStack(alignment: .leading, spacing: 5) {
            headerStrip
            let text = thing.body ?? thing.sub ?? thing.label
            Text(text)
                .font(.system(size: 11.5))
                .foregroundStyle(EntityTheme.ink)
                .lineLimit(isOpen ? 8 : 2)
                .padding(7)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: 8).fill(EntityTheme.elevated))
        }
        .padding(10)
    }

    private var codeCard: some View {
        VStack(alignment: .leading, spacing: 6) {
            headerStrip
            if let text = thing.body ?? thing.sub, !text.isEmpty {
                Text(text)
                    .font(.system(size: 10.5, design: .monospaced))
                    .foregroundStyle(EntityTheme.cyan.opacity(0.9))
                    .lineLimit(isOpen ? 8 : 2)
                    .padding(7)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: 6).fill(Color.black.opacity(0.55)))
            }
        }
        .padding(10)
    }

    private var variantCard: some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 5) {
                Image(systemName: "square.split.2x1")
                    .font(.system(size: 11))
                    .foregroundStyle(accent)
                Text(thing.label)
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(EntityTheme.ink)
                    .lineLimit(1)
                Spacer()
                stateGlyph
            }
            if let sub = thing.sub {
                Text(sub)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkMuted)
                    .lineLimit(isOpen ? 4 : 2)
            }
        }
        .padding(10)
    }

    private var planCard: some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 5) {
                Image(systemName: "ruler")
                    .font(.system(size: 11))
                    .foregroundStyle(EntityTheme.cyan)
                Text(thing.label)
                    .font(.system(size: 12, weight: .semibold, design: .monospaced))
                    .foregroundStyle(EntityTheme.ink)
                    .lineLimit(1)
                Spacer()
                stateGlyph
            }
            if let sub = thing.sub {
                Text(sub)
                    .font(.system(size: 10.5, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkMuted)
                    .lineLimit(isOpen ? 6 : 2)
            }
        }
        .padding(10)
    }

    /// Real photo rendered from content-addressed store blob (`GET /blob/{hash}?thumb=...`).
    private var photoCard: some View {
        VStack(alignment: .leading, spacing: 6) {
            if let hash = NodeController.extractBlobHash(from: thing.body), let fetchBlob {
                BlobPhotoView(hash: hash, thumb: isOpen ? 960 : 480, height: isOpen ? 210 : 136, fetchBlob: fetchBlob)
                    .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
            } else {
                ZStack {
                    RoundedRectangle(cornerRadius: 8)
                        .fill(EntityTheme.elevated)
                    Image(systemName: "photo")
                        .font(.system(size: 24))
                        .foregroundStyle(EntityTheme.inkDim)
                }
                .frame(height: isOpen ? 160 : 104)
            }
            headerStrip
            if let sub = thing.sub, !sub.isEmpty {
                Text(sub)
                    .font(.system(size: 10.5, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkMuted)
                    .lineLimit(1)
            }
        }
        .padding(8)
    }

    /// Real PDF / note / document rendered from content-addressed blob or inline text.
    private var artifactDocCard: some View {
        VStack(alignment: .leading, spacing: 6) {
            headerStrip
            if let sub = thing.sub, !sub.isEmpty {
                Text(sub)
                    .font(.system(size: 10.5, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkMuted)
                    .lineLimit(1)
            }
            if let hash = NodeController.extractBlobHash(from: thing.body), let fetchBlob {
                BlobDocumentView(hash: hash, isOpen: isOpen, fetchBlob: fetchBlob)
            } else if let body = thing.body, !body.isEmpty {
                Text(body)
                    .font(.system(size: 11.5))
                    .foregroundStyle(EntityTheme.ink.opacity(0.92))
                    .lineLimit(isOpen ? 10 : 3)
                    .padding(7)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: 7).fill(EntityTheme.elevated))
            }
        }
        .padding(10)
    }

    /// Model-written HTML/SVG `view` rendered in a sandboxed WKWebView (CSP `default-src 'none'`, no network).
    /// Header strip handles card tap & drag so touches inside the interactive canvas pass straight through.
    private var sandboxedViewCard: some View {
        VStack(alignment: .leading, spacing: 6) {
            headerStrip
                .contentShape(Rectangle())
                .onTapGesture { onHeaderTap?() }
                .modifier(OptionalGestureModifier(gesture: headerDragGesture))
            let h: CGFloat = {
                if let sz = thing.size, sz.count == 2 { return CGFloat(min(isOpen ? 340 : 240, max(140, sz[1]))) }
                return isOpen ? 260 : 184
            }()
            if let html = thing.body, !html.isEmpty {
                SandboxedHTMLView(html: html)
                    .frame(height: h)
                    .clipShape(RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(EntityTheme.hairline.opacity(0.65), lineWidth: 0.75))
            }
        }
        .padding(8)
    }

    private var sfSymbol: String {
        switch (thing.icon ?? thing.kind).lowercased() {
        case "server": return "server.rack"
        case "calendar", "event": return "calendar"
        case "video", "zoom", "meeting": return "video"
        case "link", "web", "page": return "globe"
        case "message", "mail", "chat": return "bubble.left.fill"
        case "code", "terminal": return "terminal"
        case "cloud": return "cloud"
        case "photo", "image": return "photo"
        case "note", "doc", "file", "pdf": return "doc.text"
        case "clock": return "clock"
        case "person", "face": return "person.fill"
        case "view": return "sparkles.rectangle.stack"
        default: return "cpu"
        }
    }

    private func initials(for name: String) -> String {
        let parts = name.split(separator: " ").prefix(2)
        let s = parts.compactMap { $0.first.map(String.init) }.joined()
        return s.isEmpty ? "?" : s.uppercased()
    }
}

/// Sandboxed HTML renderer for `kind: "view"` things: strict CSP blocks all network & remote resources.
private struct SandboxedHTMLView: View {
    let html: String

    private var wrappedHTML: String {
        """
        <!doctype html><html><head><meta charset="utf-8">
        <meta name="viewport" content="width=device-width,initial-scale=1">
        <meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:;">
        <style>html,body{margin:0;padding:6px;background:#090B0E;color:#E5EDF7;font-family:-apple-system,sans-serif;overflow:hidden;}</style>
        </head><body>\(html)</body></html>
        """
    }

    var body: some View {
        #if os(iOS)
        IOSWebView(html: wrappedHTML)
        #else
        // In macOS snapshot harness (headless), display a clean vector/markup summary frame.
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Image(systemName: "lock.shield")
                    .font(.system(size: 10))
                    .foregroundStyle(EntityTheme.cyan)
                Text("SANDBOXED VIEW · NO NETWORK")
                    .font(.system(size: 9, weight: .bold, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkMuted)
            }
            Text(html.replacingOccurrences(of: "<[^>]+>", with: " ", options: .regularExpression).trimmingCharacters(in: .whitespacesAndNewlines))
                .font(.system(size: 11, design: .monospaced))
                .foregroundStyle(EntityTheme.ink)
                .lineLimit(5)
            Spacer(minLength: 0)
        }
        .padding(8)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(Color.black.opacity(0.6))
        #endif
    }
}

#if os(iOS)
private struct IOSWebView: UIViewRepresentable {
    let html: String

    func makeUIView(context: Context) -> WKWebView {
        let cfg = WKWebViewConfiguration()
        cfg.websiteDataStore = .nonPersistent()
        let wv = WKWebView(frame: .zero, configuration: cfg)
        wv.isOpaque = false
        wv.backgroundColor = .clear
        wv.scrollView.isScrollEnabled = false
        wv.loadHTMLString(html, baseURL: nil)
        return wv
    }

    func updateUIView(_ uiView: WKWebView, context: Context) {
        uiView.loadHTMLString(html, baseURL: nil)
    }
}

private struct IOSPDFPageView: UIViewRepresentable {
    let data: Data

    func makeUIView(context: Context) -> PDFView {
        let v = PDFView()
        v.autoScales = true
        v.displayMode = .singlePage
        v.backgroundColor = .clear
        v.document = PDFDocument(data: data)
        return v
    }

    func updateUIView(_ uiView: PDFView, context: Context) {
        if uiView.document == nil {
            uiView.document = PDFDocument(data: data)
        }
    }
}
#endif

private struct BlobPhotoView: View {
    let hash: String
    let thumb: Int
    let height: CGFloat
    let fetchBlob: @Sendable (String, Int?) async -> BlobPayload?

    @State private var payload: BlobPayload? = nil
    @State private var failed = false

    var body: some View {
        ZStack {
            EntityTheme.elevated
            if let data = payload?.data, let img = decodeImage(data) {
                img
                    .resizable()
                    .scaledToFill()
                    .frame(maxWidth: .infinity, minHeight: height, maxHeight: height)
                    .clipped()
            } else if failed {
                Image(systemName: "photo.badge.exclamationmark")
                    .font(.system(size: 18))
                    .foregroundStyle(EntityTheme.inkDim)
            } else {
                ProgressView()
                    .tint(EntityTheme.cyan)
            }
        }
        .frame(height: height)
        .task(id: "\(hash)|\(thumb)") {
            failed = false
            if let res = await fetchBlob(hash, thumb) {
                payload = res
            } else {
                failed = true
            }
        }
    }

    private func decodeImage(_ data: Data) -> Image? {
        #if os(iOS)
        guard let ui = UIImage(data: data) else { return nil }
        return Image(uiImage: ui)
        #elseif os(macOS)
        guard let ns = NSImage(data: data) else { return nil }
        return Image(nsImage: ns)
        #else
        return nil
        #endif
    }
}

private struct BlobDocumentView: View {
    let hash: String
    let isOpen: Bool
    let fetchBlob: @Sendable (String, Int?) async -> BlobPayload?

    @State private var payload: BlobPayload? = nil
    @State private var failed = false

    var body: some View {
        Group {
            if let payload {
                if payload.contentType.lowercased().contains("pdf") {
                    #if os(iOS)
                    IOSPDFPageView(data: payload.data)
                        .frame(height: isOpen ? 210 : 120)
                        .clipShape(RoundedRectangle(cornerRadius: 6))
                    #else
                    pdfStub
                    #endif
                } else if payload.contentType.lowercased().hasPrefix("image/") {
                    BlobPhotoView(hash: hash, thumb: isOpen ? 960 : 480, height: isOpen ? 180 : 110, fetchBlob: fetchBlob)
                        .clipShape(RoundedRectangle(cornerRadius: 6))
                } else {
                    let preview = String(decoding: payload.data.prefix(2048), as: UTF8.self)
                        .trimmingCharacters(in: .whitespacesAndNewlines)
                    Text(preview.isEmpty ? "(binary file · \(payload.data.count) B)" : preview)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(EntityTheme.ink.opacity(0.92))
                        .lineLimit(isOpen ? 12 : 4)
                        .padding(7)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(RoundedRectangle(cornerRadius: 7).fill(EntityTheme.elevated))
                }
            } else if failed {
                Text("Unavailable")
                    .font(.system(size: 10.5, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkDim)
            } else {
                HStack(spacing: 6) {
                    ProgressView().scaleEffect(0.7).tint(EntityTheme.cyan)
                    Text("Loading…")
                        .font(.system(size: 10.5, design: .monospaced))
                        .foregroundStyle(EntityTheme.inkDim)
                }
                .padding(.vertical, 6)
            }
        }
        .task(id: hash) {
            failed = false
            if let res = await fetchBlob(hash, nil) {
                payload = res
            } else {
                failed = true
            }
        }
    }

    private var pdfStub: some View {
        HStack(spacing: 6) {
            Image(systemName: "doc.richtext")
                .foregroundStyle(EntityTheme.amber)
            Text("PDF Document")
                .font(.system(size: 11, design: .monospaced))
                .foregroundStyle(EntityTheme.inkMuted)
        }
        .padding(8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 6).fill(EntityTheme.elevated))
    }
}

private struct OptionalGestureModifier: ViewModifier {
    let gesture: AnyGesture<Void>?
    @ViewBuilder
    func body(content: Content) -> some View {
        if let gesture {
            content.gesture(gesture)
        } else {
            content
        }
    }
}
