import Foundation

/// Production WebSocket bridge transport (`ws://<host>:7878` over LAN or SSH tunnel).
/// Implements automatic exponential backoff reconnection, periodic ping keepalive, node hello handshake,
/// and a bounded offline outbound queue so commands sent during a brief blip are not dropped.
public final class WebSocketTransport: NodeTransport, @unchecked Sendable {
    public let kind: TransportKind = .directWebSocket
    public let messages: AsyncStream<BridgeInbound>
    public let states: AsyncStream<ConnectionState>

    private let msgCont: AsyncStream<BridgeInbound>.Continuation
    private let stateCont: AsyncStream<ConnectionState>.Continuation
    private let actor = TransportActor()

    /// Build the WebSocket `URLRequest`, attaching `Authorization: Bearer <token>` when configured.
    public static func makeRequest(for identity: NodeIdentity) -> URLRequest? {
        guard let url = URL(string: identity.bridgeURL),
              url.scheme == "ws" || url.scheme == "wss" else {
            return nil
        }
        var request = URLRequest(url: url)
        if let tok = identity.bridgeToken?.trimmingCharacters(in: .whitespacesAndNewlines), !tok.isEmpty {
            request.setValue("Bearer \(tok)", forHTTPHeaderField: "Authorization")
        }
        return request
    }

    /// Build an authenticated `GET /blob/<hash>[?thumb=N]` request matching the bridge origin.
    public static func makeBlobRequest(for identity: NodeIdentity, hash: String, thumb: Int? = nil) -> URLRequest? {
        guard var comps = URLComponents(string: identity.bridgeURL),
              let scheme = comps.scheme else {
            return nil
        }
        if scheme == "wss" { comps.scheme = "https" }
        else if scheme == "ws" { comps.scheme = "http" }
        else if scheme != "http" && scheme != "https" { return nil }

        let cleanHash = hash.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanHash.isEmpty else { return nil }
        var allowed = CharacterSet.urlPathAllowed
        allowed.remove(charactersIn: "/")
        let encoded = cleanHash.addingPercentEncoding(withAllowedCharacters: allowed) ?? cleanHash
        comps.percentEncodedPath = "/blob/\(encoded)"
        if let thumb {
            comps.queryItems = [URLQueryItem(name: "thumb", value: "\(thumb)")]
        } else {
            comps.queryItems = nil
        }
        guard let url = comps.url else { return nil }
        var req = URLRequest(url: url)
        req.timeoutInterval = 20
        if let tok = identity.bridgeToken?.trimmingCharacters(in: .whitespacesAndNewlines), !tok.isEmpty {
            req.setValue("Bearer \(tok)", forHTTPHeaderField: "Authorization")
        }
        return req
    }

    public init() {
        var mc: AsyncStream<BridgeInbound>.Continuation!
        var sc: AsyncStream<ConnectionState>.Continuation!
        messages = AsyncStream { mc = $0 }
        states = AsyncStream { sc = $0 }
        msgCont = mc
        stateCont = sc
    }

    public func connect(identity: NodeIdentity) async {
        await actor.start(identity: identity, msgCont: msgCont, stateCont: stateCont)
    }

    public func disconnect() async {
        await actor.stop(stateCont: stateCont)
    }

    public func send(_ message: BridgeOutbound) async {
        await actor.enqueue(message)
    }

    public static func makeAPIRequest(
        for identity: NodeIdentity,
        path: String,
        query: [String: String] = [:],
        method: String = "GET"
    ) -> URLRequest? {
        guard var comps = URLComponents(string: identity.bridgeURL),
              let scheme = comps.scheme else {
            return nil
        }
        if scheme == "wss" { comps.scheme = "https" }
        else if scheme == "ws" { comps.scheme = "http" }
        else if scheme != "http" && scheme != "https" { return nil }
        comps.path = path.hasPrefix("/") ? path : "/\(path)"
        comps.queryItems = query.isEmpty ? nil : query.map { URLQueryItem(name: $0.key, value: $0.value) }
        guard let url = comps.url else { return nil }
        var req = URLRequest(url: url)
        req.httpMethod = method
        req.timeoutInterval = method == "POST" ? 60 : 20
        if let tok = identity.bridgeToken?.trimmingCharacters(in: .whitespacesAndNewlines), !tok.isEmpty {
            req.setValue("Bearer \(tok)", forHTTPHeaderField: "Authorization")
        }
        return req
    }

    public func fetchBlob(hash: String, thumb: Int?) async throws -> BlobPayload {
        try await actor.fetchBlob(hash: hash, thumb: thumb)
    }

    public func fetchJSON(path: String, query: [String: String] = [:], method: String = "GET") async throws -> Data {
        try await actor.fetchJSON(path: path, query: query, method: method)
    }
}

private actor TransportActor {
    private let session: URLSession
    private var currentIdentity: NodeIdentity?
    private var task: URLSessionWebSocketTask?
    private var runLoop: Task<Void, Never>?
    private var pingLoop: Task<Void, Never>?
    private var active = false
    private var outbox: [BridgeOutbound] = []
    private let maxOutbox = 64

    init() {
        let cfg = URLSessionConfiguration.default
        cfg.waitsForConnectivity = true
        cfg.timeoutIntervalForRequest = 15
        self.session = URLSession(configuration: cfg)
    }

    func start(
        identity: NodeIdentity,
        msgCont: AsyncStream<BridgeInbound>.Continuation,
        stateCont: AsyncStream<ConnectionState>.Continuation
    ) {
        stopInternal()
        currentIdentity = identity
        active = true
        runLoop = Task { [weak self] in
            await self?.connectionLoop(identity: identity, msgCont: msgCont, stateCont: stateCont)
        }
    }

    func fetchBlob(hash: String, thumb: Int?) async throws -> BlobPayload {
        guard let id = currentIdentity,
              let req = WebSocketTransport.makeBlobRequest(for: id, hash: hash, thumb: thumb) else {
            throw BlobFetchError.invalidRequest
        }
        let (data, resp) = try await session.data(for: req)
        if let http = resp as? HTTPURLResponse, http.statusCode != 200 {
            throw BlobFetchError.httpStatus(http.statusCode)
        }
        let ct = (resp as? HTTPURLResponse)?.value(forHTTPHeaderField: "Content-Type") ?? "application/octet-stream"
        return BlobPayload(data: data, contentType: ct)
    }

    func fetchJSON(path: String, query: [String: String], method: String) async throws -> Data {
        guard let id = currentIdentity,
              let req = WebSocketTransport.makeAPIRequest(for: id, path: path, query: query, method: method) else {
            throw BlobFetchError.invalidRequest
        }
        let (data, resp) = try await session.data(for: req)
        if let http = resp as? HTTPURLResponse, http.statusCode != 200 {
            throw BlobFetchError.httpStatus(http.statusCode)
        }
        return data
    }

    func stop(stateCont: AsyncStream<ConnectionState>.Continuation) {
        stopInternal()
        stateCont.yield(.disconnected)
    }

    private func stopInternal() {
        active = false
        runLoop?.cancel()
        runLoop = nil
        pingLoop?.cancel()
        pingLoop = nil
        task?.cancel(with: .goingAway, reason: nil)
        task = nil
    }

    func enqueue(_ msg: BridgeOutbound) async {
        if let ws = task, ws.state == .running {
            do {
                let text = try BridgeFraming.encode(msg)
                try await ws.send(.string(text))
                return
            } catch {
                // Fall through to queue if socket just dropped.
            }
        }
        outbox.append(msg)
        if outbox.count > maxOutbox { outbox.removeFirst(outbox.count - maxOutbox) }
    }

    private func flushOutbox(on ws: URLSessionWebSocketTask) async {
        let pending = outbox
        outbox.removeAll()
        for msg in pending {
            if let text = try? BridgeFraming.encode(msg) {
                try? await ws.send(.string(text))
            }
        }
    }

    private func connectionLoop(
        identity: NodeIdentity,
        msgCont: AsyncStream<BridgeInbound>.Continuation,
        stateCont: AsyncStream<ConnectionState>.Continuation
    ) async {
        guard let request = WebSocketTransport.makeRequest(for: identity),
              let url = request.url else {
            stateCont.yield(.reconnecting(attempt: 1, lastError: "Invalid WebSocket URL: \(identity.bridgeURL)"))
            return
        }

        var attempt = 0
        while active && !Task.isCancelled {
            attempt += 1
            if attempt == 1 {
                stateCont.yield(.connecting)
            } else {
                stateCont.yield(.reconnecting(attempt: attempt, lastError: nil))
            }

            let ws = session.webSocketTask(with: request)
            self.task = ws
            ws.resume()

            do {
                // Handshake: announce our node identity (bridge tags emitted events with `node.<name>`).
                let helloText = try BridgeFraming.encode(.hello(node: identity.name))
                try await ws.send(.string(helloText))
                attempt = 0
                stateCont.yield(.connected(peerNode: url.host))
                await flushOutbox(on: ws)

                pingLoop?.cancel()
                pingLoop = Task { [weak ws] in
                    while !Task.isCancelled, let ws {
                        try? await Task.sleep(nanoseconds: 20_000_000_000)
                        guard !Task.isCancelled else { break }
                        ws.sendPing { _ in }
                    }
                }

                // Receive loop
                while active && !Task.isCancelled {
                    let frame = try await ws.receive()
                    let text: String
                    switch frame {
                    case .string(let s): text = s
                    case .data(let d): text = String(decoding: d, as: UTF8.self)
                    @unknown default: continue
                    }
                    for item in BridgeFraming.decode(text) {
                        if case .hello(let coreNode, _) = item {
                            stateCont.yield(.connected(peerNode: coreNode))
                        }
                        msgCont.yield(item)
                    }
                }
            } catch {
                pingLoop?.cancel()
                pingLoop = nil
                ws.cancel(with: .abnormalClosure, reason: nil)
                self.task = nil
                if !active || Task.isCancelled { break }
                let delaySec = min(15.0, pow(1.6, Double(min(attempt, 6))))
                stateCont.yield(.reconnecting(attempt: max(1, attempt), lastError: error.localizedDescription))
                try? await Task.sleep(nanoseconds: UInt64(delaySec * 1_000_000_000))
            }
        }
    }
}
