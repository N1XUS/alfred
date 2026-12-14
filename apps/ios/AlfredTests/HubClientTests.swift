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

    static func isProbe(_ r: URLRequest) -> Bool {
        r.url?.path.hasSuffix("api/mobile/registration") == true && r.value(forHTTPHeaderField: "Authorization") == nil
    }

    static var probes: Int { seen.withLock { $0.filter(isProbe).count } }

    override class func canInit(with _: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        Self.seen.withLock { $0.append(request) }
        guard let h = Self.handler.withLock({ $0 }), let r = h(request) else { return }
        let resp = HTTPURLResponse(url: request.url!, statusCode: r.status, httpVersion: "HTTP/1.1", headerFields: r.headers)!
        client?.urlProtocol(self, didReceive: resp, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: r.body)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

final class HubClientTests: XCTestCase {
    let base = URL(string: "http://hub.test:8123")!
    let hubKey = Curve25519.KeyAgreement.PrivateKey()

    func credentials() -> Credentials {
        Credentials(hubID: "h", hubName: "Hub", localURL: base, remoteURL: nil, hubPub: Base64URL.encode(hubKey.publicKey.rawRepresentation), deviceID: "d", token: "t", webhookID: "w", phonePrivateKey: Curve25519.KeyAgreement.PrivateKey().rawRepresentation, userName: nil, deviceTracker: nil, deviceName: "Phone")
    }

    /// Probes answer 401 (hub up); everything else goes to `rest`.
    func session(_ rest: @escaping StubURLProtocol.Handler) -> URLSession {
        StubURLProtocol.session { r in StubURLProtocol.isProbe(r) ? StubURLProtocol.json(401, "{}") : rest(r) }
    }

    func waitUntil(_ cond: @Sendable () -> Bool, file: StaticString = #filePath, line: UInt = #line) async {
        for _ in 0..<200 where !cond() { try? await Task.sleep(for: .milliseconds(10)) }
        XCTAssertTrue(cond(), "condition not met in time", file: file, line: line)
    }

    // MARK: cancellation

    func testCancelledRestCallIsNotOfflineAndKeepsTheAddress() async throws {
        let s = session { _ in nil } // the authorized GET hangs
        let client = try HubClient(credentials: credentials(), counter: MessageCounter(store: MemoryStore()), session: s)
        let task = Task { try await client.registration() }
        await waitUntil { StubURLProtocol.seen.withLock { $0.contains { $0.value(forHTTPHeaderField: "Authorization") != nil } } }
        let probes = StubURLProtocol.probes
        XCTAssertEqual(probes, 1)
        task.cancel()
        do {
            _ = try await task.value
            XCTFail("expected cancellation")
        } catch is CancellationError {
        } catch {
            XCTFail("cancellation must not become \(error)")
        }
        // The address choice was not thrown away: no new probe.
        let c = await client.endpoint()
        XCTAssertEqual(c?.kind, .local)
        XCTAssertEqual(StubURLProtocol.probes, probes)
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
        let s = session { _ in StubURLProtocol.json(500, #"{"error":"internal"}"#) }
        let old = try HubClient(credentials: credentials(), counter: counter, session: s)
        let new = try HubClient(credentials: credentials(), counter: counter, session: s)
        for c in [old, new] {
            do {
                _ = try await c.send(.getZones, EmptyPayload(), as: ZonesReply.self)
                XCTFail("expected the stubbed 500")
            } catch let e as HubError {
                XCTAssertEqual(e, .http(status: 500, code: "internal", message: nil))
            }
        }
        XCTAssertEqual(counter.current, 2, "both clients used the injected counter")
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
