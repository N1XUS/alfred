import CryptoKit
import Foundation

enum WebhookType: String, Sendable, CaseIterable {
    case updateLocation = "update_location"
    case updateSensors = "update_sensors"
    case getZones = "get_zones"
    /// Never sent by free-account builds (push is off).
    case registerPush = "register_push"
    case updateRegistration = "update_registration"
    case notificationAction = "notification_action"
    /// Proof that the address is the paired hub, plus this phone's registration.
    case hubInfo = "hub_info"
}

/// Errors of hub calls, with the hub's error code (docs/mobile-api.md › Webhook › errors).
enum HubError: Error, Equatable, Sendable {
    /// No address of the hub answers.
    case offline
    /// Not paired (no credentials).
    case notPaired
    /// HTTP error with the hub's `error` code (`not_found`, `replay`, …) and message.
    case http(status: Int, code: String?, message: String?)
    /// Reply could not be read / decrypted.
    case badReply
    /// The hub's key changed since pairing (pinned `hub_pub`).
    case hubKeyMismatch
    /// The hub is too old to prove who it is (no `hub_info`): no token, no web UI.
    case hubOutdated
    /// Short-code lookup refused for a while (429): `hubWide` = every short code was cancelled.
    case tooManyAttempts(retryAfter: Int, hubWide: Bool)

    /// The phone was removed on the hub (or its token is gone): pair again.
    var needsRepair: Bool {
        switch self {
        case .http(404, "not_found", _), .http(401, _, _): return true
        default: return false
        }
    }

    /// Worth retrying later (keep queued data).
    var isTransient: Bool {
        switch self {
        case .offline: return true
        case let .http(status, code, _): return status == 429 || status >= 500 || code == "stale"
        default: return false
        }
    }
}

/// Builds encrypted webhook bodies and opens replies for one paired phone.
struct WebhookCodec: Sendable {
    let webhookID: String
    let keys: MobileCrypto.Keys

    private struct Inner<P: Encodable>: Encodable {
        let counter: UInt64
        let ts: Int64
        let payload: P
    }

    private struct Envelope: Codable {
        let type: String
        let encrypted: Bool
        let data: String
    }

    private struct ErrorBody: Decodable {
        let error: String?
        let message: String?
    }

    /// The plaintext `{"counter":…,"ts":…,"payload":…}`.
    static func plaintext<P: Encodable>(payload: P, counter: UInt64, timestamp: Int64) throws -> Data {
        try JSONEncoder().encode(Inner(counter: counter, ts: timestamp, payload: payload))
    }

    /// `{"type":…,"encrypted":true,"data":"<base64 sealed>"}`.
    func requestBody<P: Encodable>(type: WebhookType, payload: P, counter: UInt64, timestamp: Int64, nonce: ChaChaPoly.Nonce? = nil) throws -> Data {
        let plain = try Self.plaintext(payload: payload, counter: counter, timestamp: timestamp)
        let sealed = try MobileCrypto.sealBase64(plain, key: keys.phoneToHub, aad: MobileCrypto.aad(webhookID: webhookID, type: type.rawValue, response: false), nonce: nonce)
        return try JSONEncoder().encode(Envelope(type: type.rawValue, encrypted: true, data: sealed))
    }

    /// Decrypted reply body for HTTP 200; `HubError.http` for error statuses.
    func openReply(type: WebhookType, status: Int, body: Data) throws -> Data {
        guard status == 200 else {
            let e = try? JSONDecoder().decode(ErrorBody.self, from: body)
            throw HubError.http(status: status, code: e?.error, message: e?.message)
        }
        guard let env = try? JSONDecoder().decode(Envelope.self, from: body), env.encrypted, env.type == type.rawValue else { throw HubError.badReply }
        do {
            return try MobileCrypto.openBase64(env.data, key: keys.hubToPhone, aad: MobileCrypto.aad(webhookID: webhookID, type: type.rawValue, response: true))
        } catch {
            throw HubError.badReply
        }
    }

    func decodeReply<R: Decodable>(_: R.Type, type: WebhookType, status: Int, body: Data) throws -> R {
        let plain = try openReply(type: type, status: status, body: body)
        do { return try JSONDecoder().decode(R.self, from: plain) } catch { throw HubError.badReply }
    }
}
