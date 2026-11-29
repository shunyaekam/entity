import Foundation

/// Sendable dynamic JSON value matching `serde_json::Value` in `crates/proto`.
public enum JSONValue: Codable, Equatable, Hashable, Sendable {
    case null
    case bool(Bool)
    case int(Int64)
    case double(Double)
    case string(String)
    case array([JSONValue])
    case object([String: JSONValue])

    public init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if c.decodeNil() {
            self = .null
        } else if let b = try? c.decode(Bool.self) {
            self = .bool(b)
        } else if let i = try? c.decode(Int64.self) {
            self = .int(i)
        } else if let d = try? c.decode(Double.self) {
            self = .double(d)
        } else if let s = try? c.decode(String.self) {
            self = .string(s)
        } else if let a = try? c.decode([JSONValue].self) {
            self = .array(a)
        } else if let o = try? c.decode([String: JSONValue].self) {
            self = .object(o)
        } else {
            throw DecodingError.dataCorruptedError(in: c, debugDescription: "Unsupported JSONValue")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self {
        case .null: try c.encodeNil()
        case .bool(let b): try c.encode(b)
        case .int(let i): try c.encode(i)
        case .double(let d): try c.encode(d)
        case .string(let s): try c.encode(s)
        case .array(let a): try c.encode(a)
        case .object(let o): try c.encode(o)
        }
    }

    public subscript(key: String) -> JSONValue? {
        guard case .object(let dict) = self else { return nil }
        return dict[key]
    }

    public var stringValue: String? {
        if case .string(let s) = self { return s }
        return nil
    }

    public var boolValue: Bool? {
        if case .bool(let b) = self { return b }
        return nil
    }

    public var intValue: Int? {
        switch self {
        case .int(let i): return Int(i)
        case .double(let d): return Int(d)
        default: return nil
        }
    }

    public var doubleValue: Double? {
        switch self {
        case .double(let d): return d
        case .int(let i): return Double(i)
        default: return nil
        }
    }

    public var objectValue: [String: JSONValue]? {
        if case .object(let o) = self { return o }
        return nil
    }

    public var arrayValue: [JSONValue]? {
        if case .array(let a) = self { return a }
        return nil
    }

    /// Decode a nested Codable value from this JSON subtree.
    public func decode<T: Decodable>(_ type: T.Type) -> T? {
        guard let data = try? EntityCodec.encoder.encode(self) else { return nil }
        return try? EntityCodec.decoder.decode(type, from: data)
    }

    public static func from<T: Encodable>(_ value: T) -> JSONValue? {
        guard let data = try? EntityCodec.encoder.encode(value) else { return nil }
        return try? EntityCodec.decoder.decode(JSONValue.self, from: data)
    }

    /// Human-readable compact rendering for transcripts and tool payloads.
    public var displayText: String {
        switch self {
        case .null: return ""
        case .bool(let b): return b ? "true" : "false"
        case .int(let i): return String(i)
        case .double(let d): return String(d)
        case .string(let s): return s
        case .array, .object:
            if let text = self["text"]?.stringValue, !text.isEmpty { return text }
            if let name = self["name"]?.stringValue {
                let input = self["input"]?.compactJSON ?? self["args"]?.compactJSON ?? ""
                return input.isEmpty ? name : "\(name)(\(input))"
            }
            if let output = self["output"]?.stringValue { return output }
            if let content = self["content"]?.stringValue { return content }
            return compactJSON
        }
    }

    public var compactJSON: String {
        guard let data = try? EntityCodec.encoder.encode(self),
              let s = String(data: data, encoding: .utf8) else { return "{}" }
        return s
    }
}
