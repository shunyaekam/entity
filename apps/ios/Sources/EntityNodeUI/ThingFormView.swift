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
    public let fillWidth: Bool
    public let customViewHeight: CGFloat?
    public let fetchBlob: (@Sendable (String, Int?) async -> BlobPayload?)?
    public let onHeaderTap: (() -> Void)?
    public let headerDragGesture: AnyGesture<Void>?
    public let onAskCard: ((String) -> Void)?
    public let onSendDraft: ((String, String) -> Void)?

    @State private var cardQuestion: String = ""
    @State private var draftText: String = ""
    @State private var draftInitialized: Bool = false
    @State private var privacyRevealed: Bool = false

    public init(
        thing: SceneThing,
        isFocused: Bool = false,
        isDimmed: Bool = false,
        stackCount: Int = 0,
        fillWidth: Bool = false,
        customViewHeight: CGFloat? = nil,
        fetchBlob: (@Sendable (String, Int?) async -> BlobPayload?)? = nil,
        onHeaderTap: (() -> Void)? = nil,
        headerDragGesture: AnyGesture<Void>? = nil,
        onAskCard: ((String) -> Void)? = nil,
        onSendDraft: ((String, String) -> Void)? = nil
    ) {
        self.thing = thing
        self.isFocused = isFocused
        self.isDimmed = isDimmed
        self.stackCount = stackCount
        self.fillWidth = fillWidth
        self.customViewHeight = customViewHeight
        self.fetchBlob = fetchBlob
        self.onHeaderTap = onHeaderTap
        self.headerDragGesture = headerDragGesture
        self.onAskCard = onAskCard
        self.onSendDraft = onSendDraft
    }

    private var accent: Color { EntityTheme.color(for: thing.state) }
    private var isOpen: Bool { thing.open == true || isFocused }
    private var isPutAway: Bool { (thing.z ?? 0) <= TouchKernel.farZ }

    public var body: some View {
        let baseScale = pow(2.0, 0.22 * (thing.z ?? 0)) * (isFocused ? 1.08 : (isDimmed ? 0.90 : 1.0))
        let baseOpacity: Double = {
            let z = thing.z ?? 0
            let zAlpha = z < 0 ? max(0.24, 1.0 + 0.24 * z) : 1.0
            return zAlpha * (isDimmed ? 0.42 : 1.0)
        }()

        ZStack(alignment: .topTrailing) {
            VStack(alignment: .leading, spacing: 0) {
                contentForKind
                if (isOpen || isFocused), let onAskCard {
                    HStack(spacing: 6) {
                        TextField("Ask about \(thing.label)…", text: $cardQuestion)
                            .textFieldStyle(.plain)
                            .font(.system(size: 11.5))
                            .foregroundStyle(EntityTheme.ink)
                            .onSubmit { submitCardQuestion(onAskCard) }
                        Button {
                            submitCardQuestion(onAskCard)
                        } label: {
                            Image(systemName: "arrow.up.circle.fill")
                                .font(.system(size: 16))
                                .foregroundStyle(cardQuestion.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? EntityTheme.inkDim : EntityTheme.cyan)
                        }
                        .buttonStyle(.plain)
                        .disabled(cardQuestion.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                    .padding(.horizontal, 9)
                    .padding(.vertical, 6)
                    .background(EntityTheme.bg.opacity(0.62))
                    .overlay(alignment: .top) { Divider().overlay(EntityTheme.hairline.opacity(0.55)) }
                }
            }
            .frame(maxWidth: fillWidth ? .infinity : cardWidth, alignment: .leading)
            .frame(width: fillWidth ? nil : cardWidth)
            .background(
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .fill(EntityTheme.surface.opacity(isFocused ? 0.96 : 0.90))
            )
            .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .strokeBorder(
                        isFocused ? accent.opacity(0.65) : (thing.state == .needs ? EntityTheme.amber : (thing.state == .working ? EntityTheme.cyan.opacity(0.75) : EntityTheme.hairline)),
                        lineWidth: (isFocused || thing.state == .needs) ? 1.25 : 0.9
                    )
            )
            .shadow(color: thing.state == .needs ? EntityTheme.amber.opacity(0.22) : (thing.state == .working ? EntityTheme.cyan.opacity(0.18) : .black.opacity(0.40)), radius: isFocused ? 14 : 8, y: 4)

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
        .scaleEffect(fillWidth ? 1.0 : baseScale)
        .opacity(fillWidth ? 1.0 : baseOpacity)
        .animation(.spring(response: 0.22, dampingFraction: 0.84), value: thing.open)
        .animation(.spring(response: 0.22, dampingFraction: 0.84), value: isFocused)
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
        case "elicit":
            ElicitCardView(rawBody: thing.body ?? "") { summary in
                onAskCard?(summary)
            }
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
        .contentShape(Rectangle())
        .onTapGesture { onHeaderTap?() }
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
                if isSensitiveFinancial && !privacyRevealed {
                    Button {
                        withAnimation(.easeOut(duration: 0.16)) { privacyRevealed = true }
                    } label: {
                        HStack(spacing: 6) {
                            Image(systemName: "eye.slash")
                                .font(.system(size: 10.5))
                            Text("$••,•••  ·  Tap to reveal")
                                .font(.system(size: 11, weight: .semibold, design: .monospaced))
                        }
                        .foregroundStyle(EntityTheme.inkMuted)
                        .padding(.vertical, 6)
                    }
                    .buttonStyle(.plain)
                } else {
                    Text(body)
                        .font(.system(size: 11.5))
                        .foregroundStyle(EntityTheme.ink)
                        .fixedSize(horizontal: false, vertical: true)
                }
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

    private var isSensitiveFinancial: Bool {
        let hay = "\(thing.label) \(thing.sub ?? "") \(thing.body ?? "")".lowercased()
        return hay.contains("mercury") || hay.contains("balance") || hay.contains("invoice") || hay.contains("bank") || hay.contains("$")
    }

    private func submitCardQuestion(_ send: (String) -> Void) {
        let q = cardQuestion.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else { return }
        cardQuestion = ""
        send(q)
    }

    private var messageCard: some View {
        let original = thing.body ?? thing.sub ?? ""
        return VStack(alignment: .leading, spacing: 6) {
            headerStrip
            if isOpen || isFocused, let onSendDraft {
                TextField("Edit reply…", text: $draftText, axis: .vertical)
                    .textFieldStyle(.plain)
                    .font(.system(size: 12))
                    .foregroundStyle(EntityTheme.ink)
                    .lineLimit(2...6)
                    .padding(7)
                    .background(RoundedRectangle(cornerRadius: 8).fill(EntityTheme.elevated))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(EntityTheme.cyan.opacity(0.35), lineWidth: 0.75))
                    .onAppear {
                        if !draftInitialized {
                            draftText = original
                            draftInitialized = true
                        }
                    }
                    .onChange(of: original) { _, newVal in
                        if !draftInitialized { draftText = newVal; draftInitialized = true }
                    }
                HStack {
                    if draftText.trimmingCharacters(in: .whitespacesAndNewlines) != original.trimmingCharacters(in: .whitespacesAndNewlines) {
                        Text("EDITED · LEARNS STYLE")
                            .font(.system(size: 8.5, weight: .bold, design: .monospaced))
                            .foregroundStyle(EntityTheme.violet)
                    }
                    Spacer()
                    Button {
                        onSendDraft(original, draftText)
                    } label: {
                        Text("Send")
                            .font(.system(size: 10.5, weight: .bold, design: .monospaced))
                            .foregroundStyle(EntityTheme.bg)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 4)
                            .background(Capsule().fill(EntityTheme.cyan))
                    }
                    .buttonStyle(.plain)
                }
            } else {
                Text(original.isEmpty ? thing.label : original)
                    .font(.system(size: 11.5))
                    .foregroundStyle(EntityTheme.ink)
                    .lineLimit(3)
                    .padding(7)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: 8).fill(EntityTheme.elevated))
            }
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
                if let custom = customViewHeight { return custom }
                if let sz = thing.size, sz.count == 2 { return CGFloat(min(isOpen ? 400 : 280, max(180, sz[1]))) }
                return isOpen ? 320 : 220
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
        <style>html,body{width:100%;height:100%;box-sizing:border-box;margin:0;padding:6px;background:#090B0E;color:#E5EDF7;font-family:-apple-system,sans-serif;overflow:hidden;}</style>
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

    final class Coordinator {
        var lastHTML: String = ""
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> WKWebView {
        let cfg = WKWebViewConfiguration()
        cfg.websiteDataStore = .nonPersistent()
        let wv = WKWebView(frame: .zero, configuration: cfg)
        wv.isOpaque = false
        wv.backgroundColor = .clear
        wv.scrollView.isScrollEnabled = false
        context.coordinator.lastHTML = html
        wv.loadHTMLString(html, baseURL: nil)
        return wv
    }

    func updateUIView(_ uiView: WKWebView, context: Context) {
        guard context.coordinator.lastHTML != html else { return }
        context.coordinator.lastHTML = html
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


// MARK: - Rapid Elicitation Card (`kind: "elicit"` — 1-tap structured spec builder)

private struct ElicitPayload: Decodable {
    struct Question: Decodable, Identifiable {
        let id: String
        let prompt: String
        let options: [String]
        let multi: Bool?
    }
    let title: String?
    let questions: [Question]
}

private struct ElicitCardView: View {
    let rawBody: String
    let onSubmit: (String) -> Void
    @State private var selections: [String: Set<String>] = [:]
    @State private var submitted = false

    private var payload: ElicitPayload? {
        guard let data = rawBody.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(ElicitPayload.self, from: data)
    }

    var body: some View {
        if let p = payload, !p.questions.isEmpty {
            VStack(alignment: .leading, spacing: 12) {
                if let title = p.title, !title.isEmpty {
                    Text(title)
                        .font(.system(size: 13.5, weight: .semibold))
                        .foregroundStyle(EntityTheme.ink)
                }
                ForEach(p.questions) { q in
                    VStack(alignment: .leading, spacing: 6) {
                        Text(q.prompt)
                            .font(.system(size: 12.5, weight: .medium))
                            .foregroundStyle(EntityTheme.inkMuted)
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 6) {
                                ForEach(q.options, id: \.self) { opt in
                                    let on = selections[q.id]?.contains(opt) ?? false
                                    Button {
                                        var cur = selections[q.id] ?? []
                                        if q.multi == true {
                                            if on { cur.remove(opt) } else { cur.insert(opt) }
                                        } else {
                                            cur = on ? [] : [opt]
                                        }
                                        selections[q.id] = cur
                                    } label: {
                                        Text(opt)
                                            .font(.system(size: 12, weight: .medium))
                                            .foregroundStyle(on ? EntityTheme.bg : EntityTheme.ink)
                                            .padding(.horizontal, 12)
                                            .padding(.vertical, 6)
                                            .background(Capsule().fill(on ? EntityTheme.ink : EntityTheme.tintSoft))
                                    }
                                    .buttonStyle(.plain)
                                }
                            }
                        }
                    }
                }
                Button {
                    let parts = p.questions.compactMap { q -> String? in
                        guard let picked = selections[q.id], !picked.isEmpty else { return nil }
                        return "\(q.prompt) -> \(picked.sorted().joined(separator: ", "))"
                    }
                    guard !parts.isEmpty else { return }
                    submitted = true
                    onSubmit("Elicited spec: " + parts.joined(separator: " | "))
                } label: {
                    Text(submitted ? "Sent ✓" : "Submit answers ✓")
                        .font(.system(size: 12.5, weight: .semibold))
                        .foregroundStyle(EntityTheme.bg)
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 9)
                        .background(Capsule().fill(selections.values.allSatisfy(\.isEmpty) ? EntityTheme.inkDim : EntityTheme.ink))
                }
                .buttonStyle(.plain)
                .disabled(selections.values.allSatisfy(\.isEmpty))
            }
        } else {
            Text(rawBody)
                .font(.system(size: 12.5))
                .foregroundStyle(EntityTheme.inkMuted)
        }
    }
}
