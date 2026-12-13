import CryptoKit
import XCTest
@testable import Alfred

final class MessageTests: XCTestCase {
    let hubPriv = Curve25519.KeyAgreement.PrivateKey()
    let phonePriv = Curve25519.KeyAgreement.PrivateKey()

    var codec: WebhookCodec {
        WebhookCodec(webhookID: "W", keys: try! MobileCrypto.deriveKeys(phonePrivate: phonePriv, hubPublic: hubPriv.publicKey.rawRepresentation))
    }

    /// What the hub does with a request: open with phone_to_hub and AAD `<id>:<type>`.
    func hubOpen(_ body: Data, type: String) throws -> [String: Any] {
        let env = try JSONSerialization.jsonObject(with: body) as! [String: Any]
        XCTAssertEqual(env["type"] as? String, type)
        XCTAssertEqual(env["encrypted"] as? Bool, true)
        let hubKeys = try MobileCrypto.deriveKeys(phonePrivate: hubPriv, hubPublic: phonePriv.publicKey.rawRepresentation)
        let plain = try MobileCrypto.openBase64(env["data"] as! String, key: hubKeys.phoneToHub, aad: Data("W:\(type)".utf8))
        return try JSONSerialization.jsonObject(with: plain) as! [String: Any]
    }

    func testPlaintextShape() throws {
        let d = try WebhookCodec.plaintext(payload: EmptyPayload(), counter: 1, timestamp: 1_765_000_000)
        let o = try JSONSerialization.jsonObject(with: d) as! [String: Any]
        XCTAssertEqual(o["counter"] as? Int, 1)
        XCTAssertEqual(o["ts"] as? Int, 1_765_000_000)
        XCTAssertEqual((o["payload"] as? [String: Any])?.count, 0)
    }

    func testLocationRequest() throws {
        let fix = LocationPayload(lat: 52.37, lon: 4.89, accuracy_m: 12, altitude: 3, speed: nil, course: nil, vertical_accuracy: 4, battery: 81, source: "gps", ts: "2026-12-13T10:15:02.000Z", zone_event: .init(zone_id: "home", event: "enter"))
        let body = try codec.requestBody(type: .updateLocation, payload: fix, counter: 7, timestamp: 1_765_000_000)
        let o = try hubOpen(body, type: "update_location")
        XCTAssertEqual(o["counter"] as? Int, 7)
        let p = o["payload"] as! [String: Any]
        XCTAssertEqual(p["lat"] as? Double, 52.37)
        XCTAssertEqual(p["accuracy_m"] as? Double, 12)
        XCTAssertEqual(p["source"] as? String, "gps")
        XCTAssertEqual(p["ts"] as? String, "2026-12-13T10:15:02.000Z")
        XCTAssertNil(p["speed"], "unset optionals are omitted")
        XCTAssertEqual((p["zone_event"] as? [String: String])?["event"], "enter")
    }

    func testRequestBoundToType() throws {
        let body = try codec.requestBody(type: .getZones, payload: EmptyPayload(), counter: 1, timestamp: 0)
        XCTAssertThrowsError(try hubOpen(body.replacing(Data("get_zones".utf8), with: Data("update_sensors".utf8)), type: "update_sensors"))
    }

    func testSensorsOnlySetKeys() throws {
        let body = try codec.requestBody(type: .updateSensors, payload: SensorPayload(battery_level: 50, battery_state: "charging"), counter: 2, timestamp: 0)
        let p = try hubOpen(body, type: "update_sensors")["payload"] as! [String: Any]
        XCTAssertEqual(Set(p.keys), ["battery_level", "battery_state"])
        XCTAssertTrue(SensorPayload().isEmpty)
    }

    func testRegisterRequestFields() throws {
        let r = RegisterRequest(pair_code: "c", device_name: "Anna", model: "iPhone17,3", os_version: "18.2", app_version: "1.0.0", app_id: "pro.alfred.app", phone_pub: "k")
        let o = try JSONSerialization.jsonObject(with: JSONEncoder().encode(r)) as! [String: Any]
        XCTAssertEqual(o["push_platform"] as? String, "none", "no push in free-account builds")
        XCTAssertNil(o["push_token"])
        XCTAssertEqual(o["os"] as? String, "iOS")
    }

    /// A reply sealed like the hub does (hub_to_phone, AAD `<id>:<type>:response`).
    func testReplyDecoding() throws {
        let hubKeys = try MobileCrypto.deriveKeys(phonePrivate: hubPriv, hubPublic: phonePriv.publicKey.rawRepresentation)
        let inner = Data(#"{"zones":[{"id":"home","name":"Home","lat":52.37,"lon":4.89,"radius":100,"priority":1}],"total":3}"#.utf8)
        let sealed = try MobileCrypto.sealBase64(inner, key: hubKeys.hubToPhone, aad: Data("W:get_zones:response".utf8))
        let body = try JSONSerialization.data(withJSONObject: ["type": "get_zones", "encrypted": true, "data": sealed])
        let r = try codec.decodeReply(ZonesReply.self, type: .getZones, status: 200, body: body)
        XCTAssertEqual(r.zones.first?.id, "home")
        XCTAssertEqual(r.total, 3)
        // Sealed for another type: refused.
        let other = try JSONSerialization.data(withJSONObject: ["type": "update_location", "encrypted": true, "data": sealed])
        XCTAssertThrowsError(try codec.decodeReply(ZonesReply.self, type: .updateLocation, status: 200, body: other))
    }

    func testErrorReplies() {
        let body = Data(#"{"error":"not_found","message":"unknown webhook"}"#.utf8)
        XCTAssertThrowsError(try codec.openReply(type: .getZones, status: 404, body: body)) { e in
            let h = e as! HubError
            XCTAssertEqual(h, .http(status: 404, code: "not_found", message: "unknown webhook"))
            XCTAssertTrue(h.needsRepair)
            XCTAssertFalse(h.isTransient)
        }
        XCTAssertTrue(HubError.http(status: 429, code: "rate_limited", message: nil).isTransient)
        XCTAssertTrue(HubError.offline.isTransient)
        XCTAssertFalse(HubError.http(status: 409, code: "replay", message: nil).needsRepair)
    }

    func testPairingPayload() throws {
        let qr = #"{"v":1,"hub_id":"Zb3","name":"Home","local_url":"http://alfred.local:8123","remote_url":"https://home.example.com","pair_code":"m1Q","hub_pub":"e06Qm75__kTEZaIgA31gjuNYl9Me-XLwf3SJLLD3PxM"}"#
        let p = try PairingPayload.parse(qr)
        XCTAssertEqual(p.name, "Home")
        XCTAssertEqual(p.localURL?.absoluteString, "http://alfred.local:8123")
        XCTAssertEqual(p.hubPublicKey.count, 32)
        // Smart quotes from a text field.
        let curly = qr.replacingOccurrences(of: "\"", with: "\u{201C}")
        XCTAssertEqual(try PairingPayload.parse(curly), p)
        XCTAssertThrowsError(try PairingPayload.parse("hello")) { XCTAssertEqual($0 as? PairingPayload.ParseError, .notPairingCode) }
        XCTAssertThrowsError(try PairingPayload.parse(qr.replacingOccurrences(of: "\"v\":1", with: "\"v\":2"))) { XCTAssertEqual($0 as? PairingPayload.ParseError, .unsupportedVersion) }
        XCTAssertThrowsError(try PairingPayload.parse(qr.replacingOccurrences(of: "e06Qm75__kTEZaIgA31gjuNYl9Me-XLwf3SJLLD3PxM", with: "abc"))) { XCTAssertEqual($0 as? PairingPayload.ParseError, .badHubKey) }
        // Remote must be https; no usable address at all → refused.
        let httpRemote = try PairingPayload.parse(#"{"v":1,"hub_id":"a","name":"H","local_url":"http://h:1","remote_url":"http://x.example","pair_code":"c","hub_pub":"e06Qm75__kTEZaIgA31gjuNYl9Me-XLwf3SJLLD3PxM"}"#)
        XCTAssertNil(httpRemote.remoteURL)
        XCTAssertThrowsError(try PairingPayload.parse(#"{"v":1,"hub_id":"a","name":"H","local_url":"ftp://h","pair_code":"c","hub_pub":"e06Qm75__kTEZaIgA31gjuNYl9Me-XLwf3SJLLD3PxM"}"#)) { XCTAssertEqual($0 as? PairingPayload.ParseError, .noAddress) }
    }

    func testRedaction() {
        let s = DebugLog.redact("token 0123456789abcdef0123456789abcdef at 52.370216,4.895168 HTTP 404")
        XCTAssertFalse(s.contains("0123456789abcdef"))
        XCTAssertFalse(s.contains("52.370216"))
        XCTAssertTrue(s.contains("HTTP 404"))
    }

    // MARK: remote address from the registration reply

    func testRemoteUpdateFromRegistration() throws {
        func parse(_ json: String) -> RemoteUpdate { RemoteUpdate.parse(Data(json.utf8)) }
        let tunnel = try XCTUnwrap(URL(string: "https://home.example.test"))
        XCTAssertEqual(parse(#"{"id":"d"}"#), .unchanged, "older hub without the field keeps the paired address")
        XCTAssertEqual(parse(#"{"id":"d","remote_url":null}"#), .cleared)
        XCTAssertEqual(parse(#"{"id":"d","remote_url":"https://home.example.test"}"#), .set(tunnel))
        XCTAssertEqual(parse(#"{"id":"d","remote_url":"http://home.example.test"}"#), .unchanged, "http is never used for remote")
        XCTAssertEqual(parse(#"{"id":"d","remote_url":"not a url"}"#), .unchanged)
        let old = try XCTUnwrap(URL(string: "https://old.example.test"))
        XCTAssertEqual(RemoteUpdate.unchanged.applied(to: old), old)
        XCTAssertNil(RemoteUpdate.cleared.applied(to: old))
        XCTAssertEqual(RemoteUpdate.set(tunnel).applied(to: nil), tunnel)
    }

    func testRegistrationInfoStillDecodesWithRemoteField() throws {
        let data = Data(#"{"id":"d","name":"Phone","remote_url":"https://home.example.test","settings":{"min_accuracy_m":150}}"#.utf8)
        let r = try JSONDecoder().decode(RegistrationInfo.self, from: data)
        XCTAssertEqual(r.id, "d")
        XCTAssertEqual(r.remote, .unchanged, "filled in by HubClient, not by Codable")
    }
}
