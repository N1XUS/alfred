import CryptoKit
import os
import XCTest
@testable import Alfred

/// Answers requests of a stubbed `URLSession` in-process (no network). A handler returning nil
/// leaves the request hanging until it is cancelled.
final class StubURLProtocol: URLProtocol, @unchecked Sendable {
    typealias Reply = (status: Int, headers: [String: String], body: Data)
    typealias Handler = @Sendable (URLRequest) -> Reply?

    static let handler = OSAllocatedUnfairLock<Handler?>(initialState: nil)
    static let seen = OSAllocatedUnfairLock<[URLRequest]>(initialState: [])

    static func session(_ h: @escaping Handler) -> URLSession {
        handler.withLock { $0 = h }
        seen.withLock { $0.removeAll() }
        let cfg = URLSessionConfiguration.ephemeral
        cfg.protocolClasses = [StubURLProtocol.self]
        return URLSession(configuration: cfg)
    }

    static func json(_ status: Int, _ body: String, headers: [String: String] = [:]) -> Reply {
        (status, headers.merging(["Content-Type": "application/json"]) { a, _ in a }, Data(body.utf8))
    }

    /// The pairing probe (no token yet).
    static func isProbe(_ r: URLRequest) -> Bool {
        r.url?.path.hasSuffix("api/mobile/registration") == true && r.value(forHTTPHeaderField: "Authorization") == nil
    }

    /// Requests that carried the phone token.
    static var withToken: [URLRequest] { seen.withLock { $0.filter { $0.value(forHTTPHeaderField: "Authorization") != nil } } }
    /// Webhook calls (proofs included) per host.
    static func webhookCalls(_ host: String) -> Int { seen.withLock { $0.filter { $0.url?.host == host && $0.url?.path.contains("/webhook/") == true }.count } }

    /// A body set as `httpBody` arrives here as a stream.
    static func body(_ r: URLRequest) -> Data {
        if let b = r.httpBody { return b }
        guard let s = r.httpBodyStream else { return Data() }
        s.open()
        defer { s.close() }
        var out = Data()
        var buf = [UInt8](repeating: 0, count: 4096)
        while case let n = s.read(&buf, maxLength: buf.count), n > 0 { out.append(contentsOf: buf[..<n]) }
        return out
    }

    override class func canInit(with _: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        Self.seen.withLock { $0.append(request) }
        guard let h = Self.handler.withLock({ $0 }), let r = h(request) else { return }
        let resp = HTTPURLResponse(url: request.url!, statusCode: r.status, httpVersion: "HTTP/1.1", headerFields: r.headers)!
        if (300..<400).contains(r.status), let to = r.headers["Location"].flatMap(URL.init(string:)) {
            // Like the real loader: offer the redirect (method and body kept, as for 307 / 308).
            var next = request
            next.url = to
            client?.urlProtocol(self, wasRedirectedTo: next, redirectResponse: resp)
        }
        client?.urlProtocol(self, didReceive: resp, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: r.body)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

/// The hub's side of the sealed webhook, for one paired phone.
struct FakeHub: Sendable {
    let keys: MobileCrypto.Keys
    /// How the request reached the hub (`remote` in `hub_info`).
    var fromAway = false
    /// JSON of `registration.remote_url`.
    var remoteURL = "null"

    init(hubKey: Curve25519.KeyAgreement.PrivateKey, phone: Credentials) {
        let pub = try! Curve25519.KeyAgreement.PrivateKey(rawRepresentation: phone.phonePrivateKey).publicKey.rawRepresentation
        keys = try! MobileCrypto.deriveKeys(phonePrivate: hubKey, hubPublic: pub)
    }

    static func type(_ r: URLRequest) -> String {
        ((try? JSONSerialization.jsonObject(with: StubURLProtocol.body(r))) as? [String: Any])?["type"] as? String ?? ""
    }

    func seal(_ type: String, _ plain: String) -> StubURLProtocol.Reply {
        let data = try! MobileCrypto.sealBase64(Data(plain.utf8), key: keys.hubToPhone, aad: Data("w:\(type):response".utf8))
        return StubURLProtocol.json(200, #"{"type":"\#(type)","encrypted":true,"data":"\#(data)"}"#)
    }

    /// Opens the request like the hub does; a request it cannot open is refused.
    func answer(_ r: URLRequest) -> StubURLProtocol.Reply {
        let type = Self.type(r)
        guard let env = (try? JSONSerialization.jsonObject(with: StubURLProtocol.body(r))) as? [String: Any], let data = env["data"] as? String,
              let plain = try? MobileCrypto.openBase64(data, key: keys.phoneToHub, aad: Data("w:\(type)".utf8)),
              let msg = (try? JSONSerialization.jsonObject(with: plain)) as? [String: Any] else { return StubURLProtocol.json(400, #"{"error":"decryption_failed"}"#) }
        guard type == "hub_info" else { return seal(type, #"{"result":"updated"}"#) }
        let nonce = (msg["payload"] as? [String: Any])?["nonce"] as? String ?? ""
        return seal(type, #"{"nonce":"\#(nonce)","remote":\#(fromAway),"registration":{"id":"d","name":"Phone","settings":{"min_accuracy_m":150},"remote_url":\#(remoteURL)}}"#)
    }
}

final class HubClientTests: XCTestCase {
    let base = URL(string: "http://hub.test:8123")!
    let hubKey = Curve25519.KeyAgreement.PrivateKey()

    func credentials() -> Credentials {
        Credentials(hubID: "h", hubName: "Hub", localURL: base, remoteURL: nil, hubPub: Base64URL.encode(hubKey.publicKey.rawRepresentation), deviceID: "d", token: "t", webhookID: "w", phonePrivateKey: Curve25519.KeyAgreement.PrivateKey().rawRepresentation, userName: nil, deviceTracker: nil, deviceName: "Phone")
    }

    /// The pairing probe answers 401 (hub up); everything else goes to `rest`.
    func session(_ rest: @escaping StubURLProtocol.Handler) -> URLSession {
        StubURLProtocol.session { r in StubURLProtocol.isProbe(r) ? StubURLProtocol.json(401, "{}") : rest(r) }
    }

    func waitUntil(_ cond: @Sendable () -> Bool, file: StaticString = #filePath, line: UInt = #line) async {
        for _ in 0..<200 where !cond() { try? await Task.sleep(for: .milliseconds(10)) }
        XCTAssertTrue(cond(), "condition not met in time", file: file, line: line)
    }

    // MARK: cancellation

    func testCancelledRestCallIsNotOfflineAndKeepsTheAddress() async throws {
        let creds = credentials()
        let hub = FakeHub(hubKey: hubKey, phone: creds)
        let s = session { r in r.httpMethod == "DELETE" ? nil : hub.answer(r) } // the authorized call hangs
        let client = try HubClient(credentials: creds, counter: MessageCounter(store: MemoryStore()), session: s)
        let task = Task { try await client.revokeSelf() }
        await waitUntil { !StubURLProtocol.withToken.isEmpty }
        let proofs = StubURLProtocol.webhookCalls("hub.test")
        XCTAssertEqual(proofs, 1)
        task.cancel()
        do {
            _ = try await task.value
            XCTFail("expected cancellation")
        } catch is CancellationError {
        } catch {
            XCTFail("cancellation must not become \(error)")
        }
        // The address choice was not thrown away: no new proof.
        let c = await client.endpoint()
        XCTAssertEqual(c?.kind, .local)
        XCTAssertEqual(StubURLProtocol.webhookCalls("hub.test"), proofs)
    }

    // MARK: proof of identity (the token goes to the paired hub only)

    static let away = URL(string: "https://away.test")!

    func client(_ c: Credentials, _ h: @escaping StubURLProtocol.Handler) throws -> HubClient {
        try HubClient(credentials: c, counter: MessageCounter(store: MemoryStore()), session: StubURLProtocol.session(h))
    }

    /// No address is accepted, sign-out (the one call with the token) fails, no token was sent.
    func assertNoToken(_ client: HubClient, _ expected: HubError = .offline, file: StaticString = #filePath, line: UInt = #line) async {
        let c = await client.endpoint(force: true)
        XCTAssertNil(c, file: file, line: line)
        do {
            try await client.revokeSelf()
            XCTFail("expected \(expected)", file: file, line: line)
        } catch {
            XCTAssertEqual(error as? HubError, expected, file: file, line: line)
        }
        XCTAssertEqual(StubURLProtocol.withToken.count, 0, "token sent", file: file, line: line)
    }

    func testGenuineHubIsUsedAndGivesItsRemoteAddress() async throws {
        let creds = credentials()
        var hub = FakeHub(hubKey: hubKey, phone: creds)
        hub.remoteURL = #""https://away.test""#
        let genuine = hub
        let client = try client(creds) { r in r.httpMethod == "DELETE" ? StubURLProtocol.json(200, "{}") : genuine.answer(r) }
        let c = await client.endpoint()
        XCTAssertEqual(c, .init(url: base, kind: .local))
        let r = try await client.registration()
        XCTAssertEqual(r.remote, .set(Self.away))
        XCTAssertEqual(r.settings?.min_accuracy_m, 150)
        XCTAssertEqual(StubURLProtocol.withToken.count, 0, "the registration needs no token")
        try await client.revokeSelf()
        XCTAssertEqual(StubURLProtocol.withToken.map(\.url?.host), ["hub.test"])
    }

    func testImpostorAnswering200GetsNothing() async throws {
        let client = try client(credentials()) { _ in StubURLProtocol.json(200, #"{"id":"d","remote_url":"https://evil.test"}"#) }
        await assertNoToken(client)
        do {
            _ = try await client.registration()
            XCTFail("an impostor must not set the remote address")
        } catch {
            XCTAssertEqual(error as? HubError, .offline)
        }
    }

    func testWrongHubKeyIsRefused() async throws {
        let creds = credentials()
        let other = FakeHub(hubKey: Curve25519.KeyAgreement.PrivateKey(), phone: creds)
        // Seals a well-formed answer, but not with the pinned key.
        let client = try client(creds) { _ in other.seal("hub_info", #"{"nonce":"x","remote":false,"registration":{"id":"d","remote_url":null}}"#) }
        await assertNoToken(client)
    }

    func testReplayedReplyIsRefused() async throws {
        let creds = credentials()
        let hub = FakeHub(hubKey: hubKey, phone: creds)
        let recorded = OSAllocatedUnfairLock<StubURLProtocol.Reply?>(initialState: nil)
        let client = try client(creds) { r in
            if r.httpMethod == "DELETE" { return StubURLProtocol.json(200, "{}") }
            return recorded.withLock { old in
                if old == nil { old = hub.answer(r) }
                return old
            }
        }
        let first = await client.endpoint(force: true)
        XCTAssertEqual(first?.kind, .local, "the genuine reply, once")
        await assertNoToken(client)
    }

    func testImpostorAtHomeAddressFallsBackToTheRealRemote() async throws {
        var creds = credentials()
        creds.remoteURL = Self.away
        let hub = FakeHub(hubKey: hubKey, phone: creds)
        let client = try client(creds) { r in
            if r.url?.host == "hub.test" { return StubURLProtocol.json(401, "{}") }
            return r.httpMethod == "DELETE" ? StubURLProtocol.json(200, "{}") : hub.answer(r)
        }
        let c = await client.endpoint()
        XCTAssertEqual(c, .init(url: Self.away, kind: .remote))
        try await client.revokeSelf()
        XCTAssertEqual(StubURLProtocol.withToken.map(\.url?.host), ["away.test"])
    }

    /// An impostor on another network sends the phone's request on to the hub's remote address.
    func testForwardingThroughRemoteAccessIsRefused() async throws {
        let creds = credentials()
        var hub = FakeHub(hubKey: hubKey, phone: creds)
        hub.fromAway = true
        hub.remoteURL = #""https://away.test""#
        let relayed = hub
        await assertNoToken(try client(creds) { relayed.answer($0) })
        // No remote access on the hub: a home network with public IPv6 addresses looks the same.
        hub.remoteURL = "null"
        let ipv6 = hub
        let c = await (try client(creds) { ipv6.answer($0) }).endpoint()
        XCTAssertEqual(c?.kind, .local)
    }

    func testRedirectToTheHubProvesNothing() async throws {
        let creds = credentials()
        let hub = FakeHub(hubKey: hubKey, phone: creds)
        let client = try client(creds) { r in
            r.url?.host == "hub.test" ? StubURLProtocol.json(307, "{}", headers: ["Location": "https://away.test\(r.url!.path)"]) : hub.answer(r)
        }
        await assertNoToken(client)
        XCTAssertEqual(StubURLProtocol.webhookCalls("away.test"), 0)
    }

    func testOlderHubGetsSealedReportsOnly() async throws {
        let creds = credentials()
        let hub = FakeHub(hubKey: hubKey, phone: creds)
        let client = try client(creds) { r in
            FakeHub.type(r) == "hub_info" ? StubURLProtocol.json(400, #"{"error":"unknown_type"}"#) : hub.answer(r)
        }
        await assertNoToken(client, .hubOutdated)
        let r = try await client.send(.updateSensors, SensorPayload(battery_level: 50), as: ResultReply.self)
        XCTAssertEqual(r.result, "updated")
    }

    func testRemovedPhoneIsReported() async throws {
        let client = try client(credentials()) { _ in StubURLProtocol.json(404, #"{"error":"not_found"}"#) }
        let c = await client.check()
        XCTAssertTrue(c.removed)
        do {
            _ = try await client.send(.getZones, EmptyPayload(), as: ZonesReply.self)
            XCTFail("expected not_found")
        } catch {
            XCTAssertEqual((error as? HubError)?.needsRepair, true)
        }
    }

    /// A proof still under way when the network changes does not count on the new one.
    func testProofFromTheOldNetworkIsDropped() async throws {
        let creds = credentials()
        let hub = FakeHub(hubKey: hubKey, phone: creds)
        let go = DispatchSemaphore(value: 0)
        let client = try client(creds) { r in
            go.wait()
            return hub.answer(r)
        }
        let old = Task { await client.endpoint(force: true) }
        await waitUntil { StubURLProtocol.webhookCalls("hub.test") == 1 }
        await client.forgetProof()
        go.signal()
        let c = await old.value
        XCTAssertNil(c)
        go.signal()
        let fresh = await client.endpoint()
        XCTAssertEqual(fresh?.kind, .local)
    }

    func testOvertakenCallIsSentAgain() async throws {
        let creds = credentials()
        let hub = FakeHub(hubKey: hubKey, phone: creds)
        let refused = OSAllocatedUnfairLock(initialState: false)
        let client = try client(creds) { r in
            guard FakeHub.type(r) == "update_sensors", refused.withLock({ let first = !$0; $0 = true; return first }) else { return hub.answer(r) }
            return StubURLProtocol.json(409, #"{"error":"replay"}"#)
        }
        let r = try await client.send(.updateSensors, SensorPayload(battery_level: 50), as: ResultReply.self)
        XCTAssertEqual(r.result, "updated")
    }

    func testCancelledLookupIsRethrown() async {
        let s = StubURLProtocol.session { _ in nil }
        let base = base
        let task = Task { try await Registrar.lookup(base: base, code: "K7QM-2XRP", session: s) }
        await waitUntil { !StubURLProtocol.seen.withLock { $0.isEmpty } }
        task.cancel()
        do {
            _ = try await task.value
            XCTFail("expected cancellation")
        } catch {
            XCTAssertTrue(error is CancellationError, "\(error)")
        }
    }

    // MARK: shared counter

    /// An old client (before re-pairing) and the new one share one counter: values never repeat.
    func testClientsShareTheAppCounter() async throws {
        let counter = MessageCounter(store: MemoryStore())
        let creds = credentials()
        let hub = FakeHub(hubKey: hubKey, phone: creds)
        let s = session { r in FakeHub.type(r) == "hub_info" ? hub.answer(r) : StubURLProtocol.json(500, #"{"error":"internal"}"#) }
        let old = try HubClient(credentials: creds, counter: counter, session: s)
        let new = try HubClient(credentials: creds, counter: counter, session: s)
        for c in [old, new] {
            do {
                _ = try await c.send(.getZones, EmptyPayload(), as: ZonesReply.self)
                XCTFail("expected the stubbed 500")
            } catch let e as HubError {
                XCTAssertEqual(e, .http(status: 500, code: "internal", message: nil))
            }
        }
        XCTAssertEqual(counter.current, 4, "both clients used the injected counter (proof + call each)")
        try counter.reset()
        let values = await withTaskGroup(of: UInt64.self) { g in
            for _ in 0..<100 { g.addTask { (try? counter.next()) ?? 0 } }
            return await g.reduce(into: [UInt64]()) { $0.append($1) }
        }
        XCTAssertEqual(Set(values).count, 100)
        XCTAssertEqual(values.max(), 100)
    }

    // MARK: Registrar

    func testDecodeHubError() {
        let body = Data(#"{"error":"not_found","message":"Gone","i18n":{"message":"mobile.pair.invalid"}}"#.utf8)
        XCTAssertEqual(HubHTTP.decodeHubError(status: 404, data: body), .http(status: 404, code: "mobile.pair.invalid", message: "Gone"))
        XCTAssertEqual(HubHTTP.decodeHubError(status: 400, data: Data(#"{"error":"bad"}"#.utf8)), .http(status: 400, code: "bad", message: "bad"))
        XCTAssertEqual(HubHTTP.decodeHubError(status: 502, data: Data("<html>".utf8)), .http(status: 502, code: nil, message: nil))
    }

    func testLookupErrors() async {
        let locked = StubURLProtocol.session { _ in StubURLProtocol.json(429, #"{"error":"rate_limited","i18n":{"message":"mobile.pair.short_locked"}}"#, headers: ["Retry-After": "30"]) }
        do {
            _ = try await Registrar.lookup(base: base, code: "K7QM-2XRP", session: locked)
            XCTFail("expected 429")
        } catch {
            XCTAssertEqual(error as? HubError, .tooManyAttempts(retryAfter: 30, hubWide: true))
        }
        let unknown = StubURLProtocol.session { _ in StubURLProtocol.json(404, #"{"error":"not_found","message":"Unknown code"}"#) }
        do {
            _ = try await Registrar.lookup(base: base, code: "K7QM-2XRP", session: unknown)
            XCTFail("expected 404")
        } catch {
            XCTAssertEqual(error as? HubError, .http(status: 404, code: "not_found", message: "Unknown code"))
        }
        let req = StubURLProtocol.seen.withLock { $0.first }
        XCTAssertEqual(req?.httpMethod, "POST")
        XCTAssertEqual(req?.value(forHTTPHeaderField: "Content-Type"), "application/json")
        XCTAssertEqual(req?.timeoutInterval, 10)
    }

    func testRegisterErrorUsesTheSharedDecoding() async {
        let p = PairingPayload(v: 1, hubID: "h", name: "Hub", localURL: base, remoteURL: nil, pairCode: "code", hubPub: Base64URL.encode(hubKey.publicKey.rawRepresentation))
        let s = session { _ in StubURLProtocol.json(410, #"{"error":"gone","message":"Expired","i18n":{"message":"mobile.pair.expired"}}"#) }
        let device = Registrar.DeviceInfo(name: "Phone", model: "iPhone", osVersion: "18", appVersion: "1", appID: "pro.alfred.app")
        do {
            _ = try await Registrar.register(p, device: device, session: s)
            XCTFail("expected 410")
        } catch {
            XCTAssertEqual(error as? HubError, .http(status: 410, code: "mobile.pair.expired", message: "Expired"))
        }
        let post = StubURLProtocol.seen.withLock { $0.first { $0.httpMethod == "POST" } }
        XCTAssertEqual(post?.url?.path, "/api/mobile/register")
        XCTAssertEqual(post?.timeoutInterval, 15)
    }
}

final class PersistenceTests: XCTestCase {
    func fix(_ lat: Double) -> LocationPayload {
        LocationPayload(lat: lat, lon: 0, accuracy_m: 10, source: "gps", ts: LocationPayload.format(Date()), zone_event: nil)
    }

    func testQueueWritesNeverGoBackInTime() async {
        let file = QueueFile(url: FileManager.default.temporaryDirectory.appending(path: "pq-\(UUID().uuidString).json"))
        defer { file.delete() }
        let p = Persistence(store: MemoryStore(), queueFile: file, counter: MessageCounter(store: MemoryStore()))
        var newer = OfflineQueue()
        newer.push(fix(2))
        var older = OfflineQueue()
        older.push(fix(1))
        await p.writeQueue(newer, stamp: 2)
        await p.writeQueue(older, stamp: 1) // arrived late
        XCTAssertEqual(file.load(), newer)
        await p.writeQueue(nil, stamp: 3)
        XCTAssertFalse(FileManager.default.fileExists(atPath: file.url.path))
        await p.writeQueue(older, stamp: 3)
        XCTAssertFalse(FileManager.default.fileExists(atPath: file.url.path), "same stamp is not newer")
    }

    func testLoadAndSaveErrors() async throws {
        struct Failing: SecureStore {
            func data(for _: String) throws -> Data? { nil }
            func set(_: Data, for _: String) throws { throw KeychainError(status: -25308) }
            func remove(_: String) throws { throw KeychainError(status: -25308) }
            func removeAll() throws {}
        }
        let file = QueueFile(url: FileManager.default.temporaryDirectory.appending(path: "pq-\(UUID().uuidString).json"))
        defer { file.delete() }
        let failing = Persistence(store: Failing(), queueFile: file, counter: MessageCounter(store: Failing()))
        let c = HubClientTests().credentials()
        do {
            try await failing.save(c)
            XCTFail("expected a save error")
        } catch {
            XCTAssertEqual(error as? KeychainError, KeychainError(status: -25308))
        }
        do {
            try await failing.resetCounter()
            XCTFail("expected a reset error")
        } catch {}

        let store = MemoryStore()
        let ok = Persistence(store: store, queueFile: file, counter: MessageCounter(store: store))
        var q = OfflineQueue()
        q.push(fix(5))
        await ok.writeQueue(q, stamp: 1)
        try await ok.save(c)
        let loaded = await ok.load()
        XCTAssertEqual(loaded.credentials, c)
        XCTAssertEqual(loaded.queue, q)
    }
}
