import Foundation

/// In-memory transport for XCTests and the UI smoke/snapshot harness.
public final class MockTransport: NodeTransport, @unchecked Sendable {
    public let kind: TransportKind = .directWebSocket
    public let messages: AsyncStream<BridgeInbound>
    public let states: AsyncStream<ConnectionState>

    private let msgCont: AsyncStream<BridgeInbound>.Continuation
    private let stateCont: AsyncStream<ConnectionState>.Continuation
    private let lock = NSLock()
    private var _sent: [BridgeOutbound] = []
    public var onSend: ((BridgeOutbound) -> Void)?

    public var sent: [BridgeOutbound] {
        lock.lock(); defer { lock.unlock() }
        return _sent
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
        stateCont.yield(.connected(peerNode: "backdesk"))
    }

    public func disconnect() async {
        stateCont.yield(.disconnected)
    }

    public func send(_ message: BridgeOutbound) async {
        lock.lock()
        _sent.append(message)
        let cb = onSend
        lock.unlock()
        cb?(message)
    }

    public func emit(_ inbound: BridgeInbound) {
        msgCont.yield(inbound)
    }

    public func setState(_ state: ConnectionState) {
        stateCont.yield(state)
    }
}
