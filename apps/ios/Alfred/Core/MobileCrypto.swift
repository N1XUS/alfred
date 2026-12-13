import CryptoKit
import Foundation

/// End-to-end encryption with the hub (docs/mobile-api.md › Crypto).
///
/// X25519 (phone static key × hub static key) → HKDF-SHA256 (salt `alfred-mobile-v1`) → one 32-byte key
/// per direction plus one for push payloads. ChaCha20-Poly1305, wire form `nonce ‖ ciphertext ‖ tag`
/// (= `ChaChaPoly.SealedBox.combined`), standard base64.
enum MobileCrypto {
    static let salt = Data("alfred-mobile-v1".utf8)

    enum Info: String, CaseIterable {
        case phoneToHub = "alfred phone-to-hub"
        case hubToPhone = "alfred hub-to-phone"
        case push = "alfred push"
    }

    struct Keys: Sendable {
        let phoneToHub: SymmetricKey
        let hubToPhone: SymmetricKey
        let push: SymmetricKey
    }

    enum CryptoError: Error, Equatable {
        case badPublicKey
        case lowOrderKey
        case tooShort
        case notBase64
    }

    static func sharedSecret(phonePrivate: Curve25519.KeyAgreement.PrivateKey, hubPublic: Data) throws -> SharedSecret {
        guard hubPublic.count == 32, let hub = try? Curve25519.KeyAgreement.PublicKey(rawRepresentation: hubPublic) else {
            throw CryptoError.badPublicKey
        }
        let shared: SharedSecret
        do {
            shared = try phonePrivate.sharedSecretFromKeyAgreement(with: hub)
        } catch {
            throw CryptoError.lowOrderKey
        }
        // The hub refuses all-zero (low-order) results; so do we.
        if shared.withUnsafeBytes({ $0.allSatisfy { $0 == 0 } }) { throw CryptoError.lowOrderKey }
        return shared
    }

    static func deriveKeys(phonePrivate: Curve25519.KeyAgreement.PrivateKey, hubPublic: Data) throws -> Keys {
        let shared = try sharedSecret(phonePrivate: phonePrivate, hubPublic: hubPublic)
        func key(_ info: Info) -> SymmetricKey {
            shared.hkdfDerivedSymmetricKey(using: SHA256.self, salt: salt, sharedInfo: Data(info.rawValue.utf8), outputByteCount: 32)
        }
        return Keys(phoneToHub: key(.phoneToHub), hubToPhone: key(.hubToPhone), push: key(.push))
    }

    // MARK: AAD

    /// Webhook request `<webhook_id>:<type>`, response `<webhook_id>:<type>:response`.
    static func aad(webhookID: String, type: String, response: Bool) -> Data {
        Data((response ? "\(webhookID):\(type):response" : "\(webhookID):\(type)").utf8)
    }

    /// Push payloads (`alfred_enc`): `push:<device_id>`.
    static func pushAAD(deviceID: String) -> Data { Data("push:\(deviceID)".utf8) }

    // MARK: AEAD

    /// `nonce ‖ ciphertext ‖ tag`; a fresh random nonce unless one is given (test vectors only).
    static func seal(_ plaintext: Data, key: SymmetricKey, aad: Data, nonce: ChaChaPoly.Nonce? = nil) throws -> Data {
        try ChaChaPoly.seal(plaintext, using: key, nonce: nonce ?? ChaChaPoly.Nonce(), authenticating: aad).combined
    }

    static func open(_ combined: Data, key: SymmetricKey, aad: Data) throws -> Data {
        guard combined.count >= 12 + 16 else { throw CryptoError.tooShort }
        return try ChaChaPoly.open(ChaChaPoly.SealedBox(combined: combined), using: key, authenticating: aad)
    }

    static func sealBase64(_ plaintext: Data, key: SymmetricKey, aad: Data, nonce: ChaChaPoly.Nonce? = nil) throws -> String {
        try seal(plaintext, key: key, aad: aad, nonce: nonce).base64EncodedString()
    }

    static func openBase64(_ text: String, key: SymmetricKey, aad: Data) throws -> Data {
        guard let raw = Data(base64Encoded: text.trimmingCharacters(in: .whitespacesAndNewlines)) else { throw CryptoError.notBase64 }
        return try open(raw, key: key, aad: aad)
    }

    /// Decrypts a push payload's `alfred_enc` (used by a future Notification Service Extension;
    /// push is off in free-account builds — see Push/PushSupport.swift).
    static func openPush(_ alfredEnc: String, keys: Keys, deviceID: String) throws -> Data {
        try openBase64(alfredEnc, key: keys.push, aad: pushAAD(deviceID: deviceID))
    }
}
