import CoreLocation
import Observation
import UIKit

/// App state and the reporting pipeline: location / zone / sensor events → offline queue →
/// encrypted webhook.
@MainActor
@Observable
final class AppModel {
    enum Connection: Equatable {
        case unknown, checking, local, remote, offline
    }

    private(set) var credentials: Credentials?
    private(set) var connection: Connection = .unknown
    private(set) var baseURL: URL?
    private(set) var needsRepair = false
    private(set) var authorization: CLAuthorizationStatus = .notDetermined
    private(set) var zoneCount = 0
    private(set) var queueCount = 0
    private(set) var lastSentAt: Date?
    /// Tracker state after the last delivered fix (`home`, zone name, `not_home`) or why it was dropped.
    private(set) var lastResult: String?
    private(set) var trackingPaused: Bool

    @ObservationIgnored let store: SecureStore
    @ObservationIgnored let log: DebugLog
    @ObservationIgnored private var client: HubClient?
    @ObservationIgnored let location = LocationService()
    @ObservationIgnored private let zones = ZoneMonitor()
    @ObservationIgnored private let sensors = SensorService()
    @ObservationIgnored private var queue: OfflineQueue
    @ObservationIgnored private let queueFile: QueueFile
    @ObservationIgnored private var flushing = false
    @ObservationIgnored private var zonesFetchedAt = Date.distantPast
    @ObservationIgnored private var lastQueued: LocationPayload?
    @ObservationIgnored private var zoneList: [Zone] = []
    @ObservationIgnored private let defaults = UserDefaults.standard

    /// Foreground fixes closer than this in time and distance to the previous one are skipped.
    static let throttleSeconds: TimeInterval = 30
    static let throttleMeters: Double = 100
    /// Zones are re-fetched after this long (and on every foreground after `zonesForegroundRefresh`).
    static let zonesMaxAge: TimeInterval = 6 * 3600
    static let zonesForegroundRefresh: TimeInterval = 15 * 60

    init(store: SecureStore = SecureStores.standard(), queueFile: QueueFile = .standard, log: DebugLog = .shared) {
        self.store = store
        self.log = log
        self.queueFile = queueFile
        queue = queueFile.load()
        trackingPaused = UserDefaults.standard.bool(forKey: "trackingPaused")
        lastSentAt = UserDefaults.standard.object(forKey: "lastSentAt") as? Date
        lastResult = UserDefaults.standard.string(forKey: "lastResult")
        queueCount = queue.count
        authorization = location.authorization
        location.onFix = { [weak self] in self?.handleFix($0) }
        location.onAuthorizationChange = { [weak self] in self?.authorization = $0 }
        zones.onEvent = { [weak self] id, entered, date in self?.handleZoneEvent(id, entered: entered, at: date) }
        sensors.onChange = { [weak self] s in
            guard let self else { return }
            Task { await self.sendSensors(s) }
        }
        if let c = Credentials.load(from: store) {
            activate(c, fresh: false)
        }
    }

    var isPaired: Bool { credentials != nil }

    // MARK: pairing

    static func deviceInfo(name: String) -> Registrar.DeviceInfo {
        var sys = utsname()
        uname(&sys)
        let machine = withUnsafeBytes(of: &sys.machine) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
        let model = ProcessInfo.processInfo.environment["SIMULATOR_MODEL_IDENTIFIER"] ?? machine
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "1.0.0"
        return Registrar.DeviceInfo(name: name, model: model, osVersion: UIDevice.current.systemVersion, appVersion: version, appID: Bundle.main.bundleIdentifier ?? "pro.alfred.app")
    }

    func pair(_ p: PairingPayload, deviceName: String) async throws {
        let name = deviceName.trimmingCharacters(in: .whitespacesAndNewlines)
        let c = try await Registrar.register(p, device: Self.deviceInfo(name: name.isEmpty ? UIDevice.current.name : name))
        // A new registration starts a new counter on the hub.
        try MessageCounter(store: store).reset()
        try c.save(to: store)
        log.add("paired with hub")
        activate(c, fresh: true)
    }

    private func activate(_ c: Credentials, fresh: Bool) {
        credentials = c
        needsRepair = false
        do {
            client = try HubClient(credentials: c, store: store, log: log)
        } catch {
            log.add("stored keys unusable: pair again")
            needsRepair = true
            return
        }
        Task {
            // Region monitor first: a background relaunch for a zone event delivers it to this monitor.
            if !trackingPaused { await zones.start() }
            await refreshConnection()
            await refreshRegistration()
            if fresh { await setTrackingPaused(false) } else { await startTracking() }
        }
    }

    /// Removes this phone on the hub (best effort) and forgets everything locally.
    func signOut() async {
        if let client {
            do { try await client.revokeSelf() } catch { log.add("could not remove the phone on the hub: \(error)") }
        }
        await forget()
    }

    /// Forgets the pairing on this phone only (the hub keeps the old entry until removed there).
    func forget() async {
        location.stop()
        await zones.clear()
        try? store.removeAll()
        queue.removeAll()
        queueFile.delete()
        for k in ["lastSentAt", "lastResult", "trackingPaused", "zoneStates"] { defaults.removeObject(forKey: k) }
        client = nil
        credentials = nil
        baseURL = nil
        connection = .unknown
        lastSentAt = nil
        lastResult = nil
        trackingPaused = false
        queueCount = 0
        zoneCount = 0
        needsRepair = false
        log.add("signed out")
    }

    // MARK: lifecycle

    func didBecomeActive() async {
        location.setForeground(true)
        authorization = location.authorization
        guard isPaired else { return }
        await refreshConnection()
        // Picks up hub-side changes, e.g. a tunnel set up after pairing (new remote address).
        await refreshRegistration()
        sensors.check()
        if Date().timeIntervalSince(zonesFetchedAt) > Self.zonesForegroundRefresh { await refreshZones() }
        await flush()
    }

    func didEnterBackground() {
        location.setForeground(false)
    }

    func refreshConnection() async {
        guard let client else { return }
        connection = .checking
        let c = await client.endpoint(force: true)
        baseURL = c?.url
        connection = switch c?.kind { case .local: .local; case .remote: .remote; case nil: .offline }
    }

    func refreshRegistration() async {
        guard let client, var c = credentials else { return }
        do {
            let r = try await client.registration()
            if let m = r.settings?.min_accuracy_m { c.minAccuracyM = m }
            if let n = r.user_name { c.userName = n }
            if let t = r.device_tracker { c.deviceTracker = t }
            if let n = r.name { c.deviceName = n }
            let remote = r.remote.applied(to: c.remoteURL)
            if remote != c.remoteURL {
                c.remoteURL = remote
                await client.updateRemoteURL(remote)
            }
            if c != credentials {
                credentials = c
                try? c.save(to: store)
            }
        } catch let e as HubError where e.needsRepair {
            needsRepair = true
        } catch {}
    }

    // MARK: tracking

    func requestLocationPermission() {
        location.requestAlways()
    }

    private func startTracking() async {
        guard isPaired, !trackingPaused else { return }
        location.start()
        await zones.start()
        await refreshZones()
        sensors.check(force: true)
        await flush()
    }

    func setTrackingPaused(_ paused: Bool) async {
        trackingPaused = paused
        defaults.set(paused, forKey: "trackingPaused")
        if paused {
            location.stop()
            await zones.clear()
            zoneCount = 0
            queue.removeAll()
            saveQueue()
        }
        await sendSensors(SensorPayload(tracking_paused: paused))
        if !paused { await startTracking() }
        log.add(paused ? "location sharing paused" : "location sharing on")
    }

    func sendLocationNow() {
        location.requestOnce()
    }

    /// Whether a fix should be queued (accuracy rule of the hub; foreground throttle).
    static func shouldQueue(_ fix: LocationPayload, previous: LocationPayload?, minAccuracy: Double) -> Bool {
        if fix.zone_event != nil { return true }
        if fix.accuracy_m > minAccuracy { return false }
        guard let prev = previous, let a = prev.date, let b = fix.date else { return true }
        let moved = CLLocation(latitude: prev.lat, longitude: prev.lon).distance(from: CLLocation(latitude: fix.lat, longitude: fix.lon))
        return b.timeIntervalSince(a) >= throttleSeconds || moved >= throttleMeters || fix.source != "gps"
    }

    private func handleFix(_ fix: LocationPayload) {
        guard isPaired, !trackingPaused else { return }
        guard Self.shouldQueue(fix, previous: lastQueued, minAccuracy: credentials?.minAccuracyM ?? 200) else {
            if fix.accuracy_m > (credentials?.minAccuracyM ?? 200) { log.add("fix dropped: accuracy \(Int(fix.accuracy_m)) m") }
            return
        }
        enqueue(fix)
    }

    private func handleZoneEvent(_ id: String, entered: Bool, at date: Date) {
        guard isPaired, !trackingPaused else { return }
        let event = LocationPayload.ZoneEvent(zone_id: id, event: entered ? "enter" : "exit")
        let fix: LocationPayload
        if let l = location.latest, Date().timeIntervalSince(l.timestamp) < 600 {
            fix = LocationService.payload(l, source: "region", battery: SensorService.batteryPercent, zoneEvent: event, at: date)
        } else if let z = zoneList.first(where: { $0.id == id }) {
            // No recent fix: the zone's centre, as accurate as its radius.
            fix = LocationPayload(lat: z.lat, lon: z.lon, accuracy_m: z.radius, battery: SensorService.batteryPercent, source: "region", ts: LocationPayload.format(date), zone_event: event)
        } else {
            return
        }
        log.add("zone \(entered ? "enter" : "exit")")
        enqueue(fix)
    }

    private func enqueue(_ fix: LocationPayload) {
        lastQueued = fix
        queue.push(fix)
        saveQueue()
        Task { await flush() }
    }

    private func saveQueue() {
        queueFile.save(queue)
        queueCount = queue.count
    }

    /// Sends queued fixes oldest first; stops at the first transient failure (kept for later).
    func flush() async {
        guard let client, !flushing, !needsRepair else { return }
        flushing = true
        let bg = UIApplication.shared.beginBackgroundTask(withName: "alfred.flush")
        defer {
            flushing = false
            if bg != .invalid { UIApplication.shared.endBackgroundTask(bg) }
        }
        queue.dropExpired()
        var movedFar = false
        while let fix = queue.first {
            do {
                let r = try await client.send(.updateLocation, fix, as: ResultReply.self)
                lastSentAt = Date()
                defaults.set(lastSentAt, forKey: "lastSentAt")
                lastResult = r.result == "updated" ? r.state : r.reason
                defaults.set(lastResult, forKey: "lastResult")
                if fix.source == "significant_change" || fix.source == "visit" { movedFar = true }
                queue.removeFirst()
            } catch let e as HubError {
                if e.needsRepair {
                    needsRepair = true
                    break
                }
                if e.isTransient {
                    if e == .offline { connection = .offline }
                    break
                }
                queue.removeFirst()
            } catch {
                // Counter could not be saved: keep the fix, try later.
                break
            }
        }
        saveQueue()
        if movedFar, Date().timeIntervalSince(zonesFetchedAt) > 3600 { await refreshZones() }
    }

    func sendSensors(_ s: SensorPayload) async {
        guard let client, !s.isEmpty, !needsRepair else { return }
        do {
            _ = try await client.send(.updateSensors, s, as: ResultReply.self)
        } catch let e as HubError where e.needsRepair {
            needsRepair = true
        } catch {}
    }

    func refreshZones() async {
        guard let client, !trackingPaused else { return }
        do {
            let r = try await client.send(.getZones, EmptyPayload(), as: ZonesReply.self)
            zoneList = r.zones
            zonesFetchedAt = Date()
            await zones.set(r.zones)
            zoneCount = await zones.count
        } catch let e as HubError where e.needsRepair {
            needsRepair = true
        } catch {}
    }

    // MARK: debug

    var queueSnapshotCount: Int { queue.count }
}
