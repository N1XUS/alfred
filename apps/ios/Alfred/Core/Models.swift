import Foundation

// Wire types of docs/mobile-api.md. Field names follow the hub (snake_case).

struct RegisterRequest: Encodable, Sendable {
    var pair_code: String
    var device_name: String
    var model: String
    var os: String = "iOS"
    var os_version: String
    var app_version: String
    var app_id: String
    /// Free Apple ID builds have no push: always `none` (see Push/PushSupport.swift).
    var push_platform: String = "none"
    var phone_pub: String
    var push_e2e: Bool = true
}

struct RegisterResponse: Decodable, Sendable {
    struct User: Decodable, Sendable {
        let id: String
        let name: String?
    }

    let device_id: String
    let token: String
    let webhook_id: String
    let hub_pub: String
    let user: User?
    let device_tracker: String?
    let person: String?
    let notify_service: String?
}

/// `GET /api/mobile/registration` (fields the app uses).
struct RegistrationInfo: Decodable, Sendable {
    struct Settings: Decodable, Sendable {
        let min_accuracy_m: Double?
    }

    let id: String
    let name: String?
    let user_name: String?
    let device_tracker: String?
    let hub_id: String?
    let settings: Settings?
    /// Not decoded by Codable: see `RemoteUpdate.parse` (needs "missing" vs "null").
    var remote: RemoteUpdate = .unchanged

    private enum CodingKeys: String, CodingKey { case id, name, user_name, device_tracker, hub_id, settings }
}

/// What a registration reply says about the hub's remote address (tunnel or relay).
enum RemoteUpdate: Equatable, Sendable {
    /// Key missing (older hub) or not a usable https address: keep what pairing stored.
    case unchanged
    /// `null`: the hub has no remote access now.
    case cleared
    case set(URL)

    static func parse(_ data: Data) -> RemoteUpdate {
        guard let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any], let v = obj["remote_url"] else { return .unchanged }
        if v is NSNull { return .cleared }
        // Same rule as pairing: remote must be https (it crosses the internet).
        guard let s = v as? String, let u = URL(string: s), u.scheme?.lowercased() == "https", u.host != nil else { return .unchanged }
        return .set(u)
    }

    /// The remote address after applying this update to `current`.
    func applied(to current: URL?) -> URL? {
        switch self {
        case .unchanged: current
        case .cleared: nil
        case .set(let u): u
        }
    }
}

struct Zone: Codable, Equatable, Sendable, Identifiable {
    let id: String
    let name: String
    let lat: Double
    let lon: Double
    let radius: Double
    let priority: Int?
}

struct ZonesReply: Decodable, Sendable {
    let zones: [Zone]
    let total: Int?
}

/// `update_location` payload; also the unit of the offline queue.
struct LocationPayload: Codable, Equatable, Sendable {
    struct ZoneEvent: Codable, Equatable, Sendable {
        let zone_id: String
        /// `enter` | `exit`
        let event: String
    }

    var lat: Double
    var lon: Double
    var accuracy_m: Double
    var altitude: Double?
    var speed: Double?
    var course: Double?
    var vertical_accuracy: Double?
    var battery: Int?
    /// `gps` | `significant_change` | `region` | `visit`
    var source: String
    /// Fix time, RFC 3339 (UTC).
    var ts: String
    var zone_event: ZoneEvent?

    var date: Date? { Self.parse(ts) }

    static func format(_ date: Date) -> String {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return f.string(from: date)
    }

    static func parse(_ text: String) -> Date? {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let d = f.date(from: text) { return d }
        f.formatOptions = [.withInternetDateTime]
        return f.date(from: text)
    }
}

/// `update_sensors` payload: only the keys that are set are sent.
struct SensorPayload: Encodable, Equatable, Sendable {
    var battery_level: Int?
    /// `charging` | `full` | `unplugged` | `unknown`
    var battery_state: String?
    var tracking_paused: Bool?

    var isEmpty: Bool { battery_level == nil && battery_state == nil && tracking_paused == nil }
}

/// Reply to `update_location`, `update_sensors`, `update_registration`.
struct ResultReply: Decodable, Sendable {
    let result: String
    let state: String?
    let reason: String?
    let sensors: [String]?
}

struct EmptyPayload: Codable, Sendable {}
