import CryptoKit
import Foundation
import Security

/// Persistent device identity for an iOS / iPadOS entity node.
/// - `name` follows `docs/contracts.md §1`: `[A-Za-z0-9_-]` (used for `events/<node>.jsonl` and bridge `hello`).
/// - `endpointPublicKeyHex` is derived from a persistent 32-byte Ed25519 key (compatible with `iroh::SecretKey`
///   when the iroh wire transport is enabled later).
public struct NodeIdentity: Codable, Equatable, Sendable {
    public var name: String
    public var endpointPublicKeyHex: String
    public var bridgeURL: String
    public var bridgeToken: String?
    public var irohTicket: String?

    public init(
        name: String,
        endpointPublicKeyHex: String,
        bridgeURL: String = "ws://127.0.0.1:7878",
        bridgeToken: String? = nil,
        irohTicket: String? = nil
    ) {
        self.name = Self.sanitize(name)
        self.endpointPublicKeyHex = endpointPublicKeyHex
        self.bridgeURL = bridgeURL
        let trimmedTok = bridgeToken?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.bridgeToken = (trimmedTok?.isEmpty == false) ? trimmedTok : nil
        self.irohTicket = irohTicket
    }

    /// Short human-readable iroh-style endpoint fingerprint (first 12 hex chars).
    public var shortKey: String {
        String(endpointPublicKeyHex.prefix(12))
    }

    /// Sanitize any device name into valid contract node characters `[A-Za-z0-9_-]`.
    public static func sanitize(_ raw: String) -> String {
        let lower = raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        var out = ""
        for ch in lower {
            if ch.isASCII && (ch.isLetter || ch.isNumber || ch == "-" || ch == "_") {
                out.append(ch)
            } else if ch == " " || ch == "." {
                if !out.hasSuffix("-") { out.append("-") }
            }
        }
        let trimmed = out.trimmingCharacters(in: CharacterSet(charactersIn: "-_"))
        if trimmed.isEmpty { return "ios-node" }
        return String(trimmed.prefix(48))
    }
}

/// Loads and persists `NodeIdentity` and its Ed25519 key (Keychain on iOS, fallback defaults/file for tests).
public final class NodeIdentityStore {
    private let defaults: UserDefaults
    private let keychainAccount: String
    private let useKeychain: Bool
    private let identityKey = "entity.node.identity.v1"

    public init(
        defaults: UserDefaults = .standard,
        keychainAccount: String = "dev.entity.node.ed25519",
        useKeychain: Bool = {
            #if os(iOS)
            return true
            #else
            return false
            #endif
        }()
    ) {
        self.defaults = defaults
        self.keychainAccount = keychainAccount
        self.useKeychain = useKeychain
    }

    public func loadOrCreate(defaultName: String = "ios-node") -> NodeIdentity {
        let pubHex = loadOrCreatePublicKeyHex()
        if let data = defaults.data(forKey: identityKey),
           var saved = try? JSONDecoder().decode(NodeIdentity.self, from: data) {
            saved.name = NodeIdentity.sanitize(saved.name)
            if saved.endpointPublicKeyHex.isEmpty {
                saved.endpointPublicKeyHex = pubHex
            }
            return saved
        }
        let created = NodeIdentity(name: defaultName, endpointPublicKeyHex: pubHex)
        save(created)
        return created
    }

    public func save(_ identity: NodeIdentity) {
        var clean = identity
        clean.name = NodeIdentity.sanitize(identity.name)
        if let data = try? JSONEncoder().encode(clean) {
            defaults.set(data, forKey: identityKey)
        }
    }

    private func loadOrCreatePublicKeyHex() -> String {
        if let raw = readKeychainSecret(), let key = try? Curve25519.Signing.PrivateKey(rawRepresentation: raw) {
            return key.publicKey.rawRepresentation.map { String(format: "%02x", $0) }.joined()
        }
        let key = Curve25519.Signing.PrivateKey()
        _ = writeKeychainSecret(key.rawRepresentation)
        return key.publicKey.rawRepresentation.map { String(format: "%02x", $0) }.joined()
    }

    private func readKeychainSecret() -> Data? {
        if useKeychain {
            let query: [String: Any] = [
                kSecClass as String: kSecClassGenericPassword,
                kSecAttrService as String: "dev.entity.node",
                kSecAttrAccount as String: keychainAccount,
                kSecReturnData as String: true,
            ]
            var out: AnyObject?
            let status = SecItemCopyMatching(query as CFDictionary, &out)
            if status == errSecSuccess, let data = out as? Data { return data }
        }
        return defaults.data(forKey: "\(keychainAccount).fallback")
    }

    @discardableResult
    private func writeKeychainSecret(_ data: Data) -> Bool {
        if useKeychain {
            let query: [String: Any] = [
                kSecClass as String: kSecClassGenericPassword,
                kSecAttrService as String: "dev.entity.node",
                kSecAttrAccount as String: keychainAccount,
            ]
            SecItemDelete(query as CFDictionary)
            var add = query
            add[kSecValueData as String] = data
            add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
            if SecItemAdd(add as CFDictionary, nil) == errSecSuccess { return true }
        }
        // Simulator / unsigned test environment fallback when keychain entitlements are unavailable.
        defaults.set(data, forKey: "\(keychainAccount).fallback")
        return false
    }
}
