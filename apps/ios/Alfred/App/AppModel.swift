import CoreLocation
import Network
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
    /// The address the web UI (and its token) may use: proved to be the paired hub on this network.
    private(set) var baseURL: URL? {
        didSet {
            guard baseURL != oldValue else { return }
            // Right away: SwiftUI removes views late or not at all in the background.
            webPage.close()
            webPageID += 1
        }
    }
    /// A new web view per accepted address.
    private(set) var webPageID = 0
    private(set) var needsRepair = false
    /// The hub answers but is too old to prove itself: the web UI stays off until it is updated.
    private(set) var hubOutdated = false
    private(set) var authorization: CLAuthorizationStatus = .notDetermined
    private(set) var zoneCount = 0
    private(set) var queueCount = 0
    private(set) var lastSentAt: Date?
    /// Tracker state after the last delivered fix (`home`, zone name, `not_home`) or why it was dropped.
    private(set) var lastResult: String?
    private(set) var trackingPaused: Bool
    /// False until the saved pairing and queue were read (off the main actor) at launch.
    private(set) var isLoaded = false

    @ObservationIgnored let log: DebugLog
    /// The open web view, if any (closed whenever `baseURL` changes).
    @ObservationIgnored let webPage = HubWebView.Page()
    /// Keychain / file I/O, off the main actor.
    @ObservationIgnored private let persistence: Persistence
    /// One counter for the app's lifetime: every `HubClient` (old and new across re-pairing) and
    /// the reset in `pair` share its lock.
    @ObservationIgnored private let counter: MessageCounter
    /// Order stamp of queue writes (`Persistence.writeQueue`).
    @ObservationIgnored private var queueStamp = 0
    /// Hub settings changed but could not be saved: retried on the next registration refresh.
    @ObservationIgnored private var credentialsUnsaved = false
    @ObservationIgnored private var client: HubClient?
    @ObservationIgnored let location = LocationService()
    @ObservationIgnored private let zones = ZoneMonitor()
    @ObservationIgnored private let sensors = SensorService()
    @ObservationIgnored private var queue = OfflineQueue()
    @ObservationIgnored private var flushing = false
    @ObservationIgnored private var zonesFetchedAt = Date.distantPast
    @ObservationIgnored private var lastQueued: LocationPayload?
    @ObservationIgnored private var zoneList: [Zone] = []
    @ObservationIgnored private let defaults = UserDefaults.standard
    @ObservationIgnored private let network = NWPathMonitor()
    /// The network the phone was last seen on (`networkChanged`).
    @ObservationIgnored private var networkID: String?
    /// Counts network changes: a proof from before the last one does not count.
    @ObservationIgnored private var networkEpoch = 0

    /// Foreground fixes closer than this in time and distance to the previous one are skipped.
    static let throttleSeconds: TimeInterval = 30
    static let throttleMeters: Double = 100
    /// Zones are re-fetched after this long (and on every foreground after `zonesForegroundRefresh`).
    static let zonesMaxAge: TimeInterval = 6 * 3600
    static let zonesForegroundRefresh: TimeInterval = 15 * 60

    init(store: SecureStore = SecureStores.standard(), queueFile: QueueFile = .standard, log: DebugLog = .shared) {
        self.log = log
        counter = MessageCounter(store: store)
        persistence = Persistence(store: store, queueFile: queueFile, counter: counter)
        trackingPaused = UserDefaults.standard.bool(forKey: "trackingPaused")
        lastSentAt = UserDefaults.standard.object(forKey: "lastSentAt") as? Date
        lastResult = UserDefaults.standard.string(forKey: "lastResult")
        authorization = location.authorization
        location.onFix = { [weak self] in self?.handleFix($0) }
        location.onAuthorizationChange = { [weak self] in self?.authorization = $0 }
        zones.onEvent = { [weak self] id, entered, date in self?.handleZoneEvent(id, entered: entered, at: date) }
        sensors.onChange = { [weak self] s in
            guard let self else { return }
            Task { await self.sendSensors(s) }
        }
        network.pathUpdateHandler = { [weak self] path in
            let id = Self.networkID(path)
            Task { @MainActor in await self?.networkChanged(to: id) }
        }
        network.start(queue: .main)
        // UIKit's notice, not the scene phase: it arrives before the app is suspended.
        NotificationCenter.default.addObserver(forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.closePlainWebUI() }
        }
        Task { await restore() }
    }

    nonisolated static func networkID(_ path: NWPath) -> String {
        "\(path.status) \(path.availableInterfaces.map(\.name)) \(path.gateways.map { "\($0)" })"
    }

    /// Another network: the same http address may be someone else's device there. The web UI goes
    /// at once (its page would reconnect with the token), and comes back after a new proof.
    private func networkChanged(to id: String) async {
        let old = networkID
        networkID = id
        guard let old, old != id else { return }
        networkEpoch += 1
        guard isPaired else { return }
        closePlainWebUI()
        await client?.forgetProof()
        if UIApplication.shared.applicationState != .background { await refreshConnection() }
    }

    /// Plain http proves nothing by itself, so its web UI lives only as long as the proof is good
    /// (same network, app in front). https keeps checking the server's certificate: it stays.
    private func closePlainWebUI() {
        guard let u = baseURL, u.scheme?.lowercased() != "https" else { return }
        baseURL = nil
        connection = .unknown
    }

    /// Reads the saved pairing and queue off the main actor, then starts as before.
    private func restore() async {
        let saved = await persistence.load()
        // Nothing is queued before this (not paired yet), but keep anything that was.
        var q = saved.queue
        for fix in queue.items { q.push(fix) }
        queue = q
        queueCount = queue.count
        isLoaded = true
        if credentials == nil, let c = saved.credentials {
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
        // A new registration starts a new counter on the hub. The counter is shared with any old
        // client still sending, so its `next()` never interleaves with the reset.
        try await persistence.resetCounter()
        try await persistence.save(c)
        log.add("paired with hub")
        activate(c, fresh: true)
    }

    private func activate(_ c: Credentials, fresh: Bool) {
        credentials = c
        needsRepair = false
        do {
            client = try HubClient(credentials: c, counter: counter, log: log)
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
        do { try await persistence.removeAll() } catch { log.add("could not delete the saved keys: \(error)") }
        queue.removeAll()
        writeQueue(nil)
        for k in ["lastSentAt", "lastResult", "trackingPaused", "zoneStates"] { defaults.removeObject(forKey: k) }
        client = nil
        credentials = nil
        baseURL = nil
        hubOutdated = false
        connection = .unknown
        lastSentAt = nil
        lastResult = nil
        trackingPaused = false
        queueCount = 0
        zoneCount = 0
        needsRepair = false
        credentialsUnsaved = false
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
        let epoch = networkEpoch
        let c = await client.check(force: true)
        // The network changed meanwhile: `networkChanged` asks again.
        guard epoch == networkEpoch else { return }
        // Signed out or re-paired meanwhile.
        guard self.client === client else { return }
        baseURL = c.choice?.url
        connection = switch c.choice?.kind { case .local: .local; case .remote: .remote; case nil: .offline }
        hubOutdated = c.choice == nil && c.outdated != nil
        // Only the paired hub can clear this; anyone can claim it, so it is asked again each time.
        needsRepair = c.choice == nil && c.outdated == nil && c.removed
        if UIApplication.shared.applicationState == .background { closePlainWebUI() }
    }

    func refreshRegistration() async {
        guard let client, var c = credentials else { return }
        do {
            let r = try await client.registration()
            // Signed out or re-paired meanwhile: these settings belong to the old pairing.
            guard self.client === client else { return }
            if let m = r.settings?.min_accuracy_m { c.minAccuracyM = m }
            if let n = r.user_name { c.userName = n }
            if let t = r.device_tracker { c.deviceTracker = t }
            if let n = r.name { c.deviceName = n }
            let remote = r.remote.applied(to: c.remoteURL)
            if remote != c.remoteURL {
                c.remoteURL = remote
                await client.updateRemoteURL(remote)
            }
            if c != credentials || credentialsUnsaved {
                credentials = c
                do {
                    try await persistence.save(c)
                    credentialsUnsaved = false
                } catch {
                    // Kept in memory; saved again on the next refresh (foreground, relaunch).
                    credentialsUnsaved = true
                    log.add("could not save hub settings (will retry): \(error)")
                }
            }
        } catch let e as HubError where e.needsRepair {
            needsRepair = true
        } catch is CancellationError {
        } catch let e as HubError {
            log.add("registration refresh failed: \(HubClient.describe(e))")
        } catch {
            log.add("registration refresh failed: \(error)")
        }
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
        writeQueue(queue)
        queueCount = queue.count
    }

    /// Hands a snapshot to `Persistence` (stamped, so writes land in call order).
    private func writeQueue(_ q: OfflineQueue?) {
        queueStamp += 1
        let stamp = queueStamp
        Task { await persistence.writeQueue(q, stamp: stamp) }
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
            // Re-paired or signed out meanwhile: the rest goes with the new client's flush.
            guard self.client === client else { break }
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
