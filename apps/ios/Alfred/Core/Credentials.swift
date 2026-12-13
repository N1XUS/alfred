import CryptoKit
import Foundation

/// Everything the phone keeps after pairing (one Keychain item).
struct Credentials: Codable, Equatable, Sendable {
    var hubID: String
    var hubName: String
    var localURL: URL?
    var remoteURL: URL?
    /// Pinned hub key (base64url), from the QR; the registration reply must match it.
    var hubPub: String
    var deviceID: String
    var token: String
    var webhookID: String
    /// Phone X25519 private key (raw 32 bytes).
    var phonePrivateKey: Data
    var userName: String?
    var deviceTracker: String?
    var deviceName: String
    var minAccuracyM: Double = 200

    static let key = "credentials"

    func keys() throws -> MobileCrypto.Keys {
        let priv = try Curve25519.KeyAgreement.PrivateKey(rawRepresentation: phonePrivateKey)
        return try MobileCrypto.deriveKeys(phonePrivate: priv, hubPublic: Base64URL.decode(hubPub) ?? Data())
    }

    static func load(from store: SecureStore) -> Credentials? {
        guard let d = try? store.data(for: key) else { return nil }
        return try? JSONDecoder().decode(Credentials.self, from: d)
    }

    func save(to store: SecureStore) throws {
        try store.set(JSONEncoder().encode(self), for: Self.key)
    }
}
