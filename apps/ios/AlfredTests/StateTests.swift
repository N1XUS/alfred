import WebKit
import XCTest
@testable import Alfred

final class StateTests: XCTestCase {
    // MARK: counter

    func testCounterStartsAtOneAndPersists() throws {
        let store = MemoryStore()
        let c = MessageCounter(store: store)
        XCTAssertEqual(try c.next(), 1)
        XCTAssertEqual(try c.next(), 2)
        // A new instance (app relaunch) continues; never goes backwards.
        let again = MessageCounter(store: store)
        XCTAssertEqual(again.current, 2)
        XCTAssertEqual(try again.next(), 3)
        try again.reset()
        XCTAssertEqual(try again.next(), 1)
    }

    func testCounterIsNotUsedWhenItCannotBeSaved() {
        struct Failing: SecureStore {
            func data(for _: String) throws -> Data? { nil }
            func set(_: Data, for _: String) throws { throw KeychainError(status: -1) }
            func remove(_: String) throws {}
            func removeAll() throws {}
        }
        XCTAssertThrowsError(try MessageCounter(store: Failing()).next())
    }

    func testCounterConcurrentUseIsStrictlyIncreasing() async throws {
        let c = MessageCounter(store: MemoryStore())
        let values = await withTaskGroup(of: UInt64.self) { g in
            for _ in 0..<200 { g.addTask { (try? c.next()) ?? 0 } }
            var out: [UInt64] = []
            for await v in g { out.append(v) }
            return out
        }
        XCTAssertEqual(Set(values).count, 200)
        XCTAssertEqual(values.max(), 200)
    }

    /// The real Keychain round trip (simulator).
    func testKeychainStore() throws {
        let k = KeychainStore(service: "pro.alfred.app.tests.\(UUID().uuidString)")
        defer { try? k.removeAll() }
        do {
            try k.set(Data([1, 2]), for: "a")
        } catch let e as KeychainError where e.status == errSecMissingEntitlement {
            throw XCTSkip("Keychain needs a signed test host (\(e.status))")
        }
        XCTAssertEqual(try k.data(for: "a"), Data([1, 2]))
        try k.set(Data([3]), for: "a")
        XCTAssertEqual(try k.data(for: "a"), Data([3]))
        try k.remove("a")
        XCTAssertNil(try k.data(for: "a"))
    }

    // MARK: address selection

    func testPrefersLocalWhenReachable() async {
        let l = URL(string: "http://alfred.local:8123")!, r = URL(string: "https://home.example.com")!
        let both = await EndpointSelector.choose(local: l, remote: r) { _, _ in true }
        XCTAssertEqual(both, .init(url: l, kind: .local))
        let away = await EndpointSelector.choose(local: l, remote: r) { _, kind in kind == .remote }
        XCTAssertEqual(away, .init(url: r, kind: .remote))
        let none = await EndpointSelector.choose(local: l, remote: r) { _, _ in false }
        XCTAssertNil(none)
        let remoteOnly = await EndpointSelector.choose(local: nil, remote: r) { _, _ in true }
        XCTAssertEqual(remoteOnly?.kind, .remote)
        XCTAssertLessThan(EndpointSelector.timeout(for: .local), EndpointSelector.timeout(for: .remote))
    }

    // MARK: offline queue

    func fix(_ i: Int, zone: Bool = false, at date: Date = Date()) -> LocationPayload {
        LocationPayload(lat: Double(i), lon: 0, accuracy_m: 10, source: zone ? "region" : "gps", ts: LocationPayload.format(date.addingTimeInterval(Double(i))), zone_event: zone ? .init(zone_id: "z\(i)", event: "enter") : nil)
    }

    func testQueueIsBoundedAndOrdered() {
        var q = OfflineQueue()
        q.capacity = 5
        for i in 0..<12 { q.push(fix(i)) }
        XCTAssertEqual(q.count, 5)
        XCTAssertEqual(q.items.map(\.lat), [7, 8, 9, 10, 11], "latest kept, oldest first")
    }

    func testQueuePrefersZoneEvents() {
        var q = OfflineQueue()
        q.capacity = 3
        q.push(fix(0, zone: true))
        for i in 1..<10 { q.push(fix(i)) }
        XCTAssertEqual(q.items.first?.zone_event?.zone_id, "z0", "zone event survives")
        XCTAssertEqual(q.count, 3)
        var z = OfflineQueue()
        z.capacity = 2
        for i in 0..<4 { z.push(fix(i, zone: true)) }
        XCTAssertEqual(z.items.map(\.lat), [2, 3])
    }

    func testQueueDropsExpiredAndPersists() throws {
        var q = OfflineQueue()
        q.push(fix(0, at: Date().addingTimeInterval(-13 * 3600)))
        q.push(fix(1))
        q.dropExpired()
        XCTAssertEqual(q.items.map(\.lat), [1])
        let file = QueueFile(url: FileManager.default.temporaryDirectory.appending(path: "q-\(UUID().uuidString).json"))
        defer { file.delete() }
        file.save(q)
        XCTAssertEqual(file.load(), q)
    }

    // MARK: fix filtering

    @MainActor
    func testAccuracyRuleAndThrottle() {
        let now = Date()
        var a = fix(0, at: now)
        a.lat = 52
        var coarse = a
        coarse.accuracy_m = 500
        coarse.ts = LocationPayload.format(now.addingTimeInterval(120))
        XCTAssertFalse(AppModel.shouldQueue(coarse, previous: a, minAccuracy: 200), "dropped like the hub would")
        coarse.zone_event = .init(zone_id: "home", event: "exit")
        XCTAssertTrue(AppModel.shouldQueue(coarse, previous: a, minAccuracy: 200), "zone events always go")
        var soon = a
        soon.ts = LocationPayload.format(now.addingTimeInterval(5))
        XCTAssertFalse(AppModel.shouldQueue(soon, previous: a, minAccuracy: 200), "throttled")
        soon.lat = 52.01
        XCTAssertTrue(AppModel.shouldQueue(soon, previous: a, minAccuracy: 200), "moved > 100 m")
        XCTAssertTrue(AppModel.shouldQueue(a, previous: nil, minAccuracy: 200))
    }

    func testSensorChangeDetection() {
        let a = SensorPayload(battery_level: 80, battery_state: "unplugged")
        XCTAssertTrue(SensorService.differs(nil, a))
        XCTAssertFalse(SensorService.differs(a, SensorPayload(battery_level: 78, battery_state: "unplugged")))
        XCTAssertTrue(SensorService.differs(a, SensorPayload(battery_level: 75, battery_state: "unplugged")))
        XCTAssertTrue(SensorService.differs(a, SensorPayload(battery_level: 80, battery_state: "charging")))
    }

    @MainActor
    func testWebBootstrapScriptEscapes() {
        let s = HubWebView.bootstrapScript(base: URL(string: "http://h:1")!, token: "ab'\"</script>")
        XCTAssertTrue(s.contains(#""ab'\"<\/script>""#) || s.contains(#""ab'\"</script>""#))
        XCTAssertEqual(HubWebView.origin(of: URL(string: "http://alfred.local:8123/x")!), "http://alfred.local:8123")
    }

    func testWebViewStaysOnTheHub() {
        func hub(_ url: String, _ base: String) -> Bool { HubWebView.isHub(URL(string: url)!, base: URL(string: base)!) }
        XCTAssertTrue(hub("http://alfred.local:8123/#/rooms", "http://alfred.local:8123"))
        XCTAssertFalse(hub("http://alfred.local:8124/", "http://alfred.local:8123"), "other port")
        XCTAssertFalse(hub("https://alfred.local:8123/", "http://alfred.local:8123"), "other scheme")
        XCTAssertFalse(hub("http://alfred.local:8123@evil.test/", "http://alfred.local:8123"), "user info is not the host")
        // Path-mode relay: every hub behind it shares the origin.
        XCTAssertTrue(hub("https://relay.test/h/ab12/#/", "https://relay.test/h/ab12"))
        XCTAssertFalse(hub("https://relay.test/h/ab123/", "https://relay.test/h/ab12"))
        XCTAssertFalse(hub("https://relay.test/", "https://relay.test/h/ab12/"))
    }

    func testWebViewComesBackToItsPage() {
        let base = URL(string: "http://alfred.local:8123")!
        XCTAssertEqual(HubWebView.start(base: base, route: "/rooms").absoluteString, "http://alfred.local:8123#/rooms")
        XCTAssertEqual(HubWebView.start(base: base, route: nil), base)
        XCTAssertEqual(HubWebView.start(base: base, route: "access=1"), base, "only UI routes")
    }
}

/// CLMonitor asserts (uncaught ObjC exception) on a second instance with the same name or on a
/// non-alphanumeric name. Concurrent starts must share one monitor.
final class ZoneMonitorTests: XCTestCase {
    @MainActor
    func testConcurrentStartsCreateOneMonitor() async {
        XCTAssertTrue(ZoneMonitor.name.allSatisfy { $0.isLetter || $0.isNumber }, "CLMonitor names must be alphanumeric")
        let z = ZoneMonitor(name: "AlfredZonesTest")
        async let a: Void = z.start()
        async let b: Void = z.start()
        async let c: Void = z.set([])
        _ = await (a, b, c)
        let n = await z.count
        XCTAssertEqual(n, 0)
    }
}

/// The web view holds the token and reconnects by itself: closing must end it.
@MainActor
final class WebPageTests: XCTestCase {
    func testClosingFreesTheWebView() async {
        weak var web: WKWebView?
        let holder: HubWebView.Holder = autoreleasepool {
            let v = WKWebView()
            web = v
            return HubWebView.Holder(v)
        }
        XCTAssertNotNil(web)
        autoreleasepool { holder.close() }
        XCTAssertTrue(holder.subviews.isEmpty)
        for _ in 0..<200 where web != nil { try? await Task.sleep(for: .milliseconds(10)) }
        XCTAssertNil(web, "nothing else keeps the page alive")
    }
}
