import Foundation

/// The pairing QR (docs/mobile-api.md › Pairing QR).
struct PairingPayload: Codable, Equatable, Sendable {
    let v: Int
    let hubID: String
    let name: String
    let localURL: URL?
    let remoteURL: URL?
    let pairCode: String
    let hubPub: String

    enum CodingKeys: String, CodingKey {
        case v, name
        case hubID = "hub_id"
        case localURL = "local_url"
        case remoteURL = "remote_url"
        case pairCode = "pair_code"
        case hubPub = "hub_pub"
    }

    enum ParseError: Error, Equatable {
        case notPairingCode
        case unsupportedVersion
        case badHubKey
        case noAddress
    }

    /// The hub's pinned X25519 public key (32 bytes).
    var hubPublicKey: Data { Base64URL.decode(hubPub) ?? Data() }

    /// Parses QR text or pasted text. Tolerates typographic quotes (iOS smart punctuation) and
    /// surrounding whitespace.
    static func parse(_ text: String) throws -> PairingPayload {
        let cleaned = text
            .replacingOccurrences(of: "\u{201C}", with: "\"")
            .replacingOccurrences(of: "\u{201D}", with: "\"")
            .replacingOccurrences(of: "\u{201E}", with: "\"")
            .replacingOccurrences(of: "\u{00AB}", with: "\"")
            .replacingOccurrences(of: "\u{00BB}", with: "\"")
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard let data = cleaned.data(using: .utf8),
              let raw = try? JSONDecoder().decode(Lenient.self, from: data) else { throw ParseError.notPairingCode }
        guard raw.v == 1 else { throw ParseError.unsupportedVersion }
        guard let code = raw.pair_code, !code.isEmpty, let hubID = raw.hub_id, let pub = raw.hub_pub else { throw ParseError.notPairingCode }
        guard Base64URL.decode(pub)?.count == 32 else { throw ParseError.badHubKey }
        // Local: http(s). Remote: https only (it crosses the internet; ATS would refuse http anyway).
        let local = raw.local_url.flatMap(URL.init(string:)).flatMap { ["http", "https"].contains($0.scheme?.lowercased() ?? "") && $0.host != nil ? $0 : nil }
        let remote = raw.remote_url.flatMap(URL.init(string:)).flatMap { $0.scheme?.lowercased() == "https" && $0.host != nil ? $0 : nil }
        guard local != nil || remote != nil else { throw ParseError.noAddress }
        let name = (raw.name ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        return PairingPayload(v: 1, hubID: hubID, name: name.isEmpty ? "Alfred" : name, localURL: local, remoteURL: remote, pairCode: code, hubPub: pub)
    }

    private struct Lenient: Decodable {
        let v: Int?
        let hub_id: String?
        let name: String?
        let local_url: String?
        let remote_url: String?
        let pair_code: String?
        let hub_pub: String?
    }
}
