import CoreLocation
import UIKit

/// Location sources: significant-change service and visits (wake the app in the background),
/// standard updates while in the foreground, and zone regions via `ZoneMonitor`.
@MainActor
final class LocationService: NSObject {
    private let manager = CLLocationManager()
    private var running = false
    private var foreground = false
    /// New fixes (already in hub payload form).
    var onFix: ((LocationPayload) -> Void)?
    var onAuthorizationChange: ((CLAuthorizationStatus) -> Void)?

    override init() {
        super.init()
        manager.delegate = self
        manager.desiredAccuracy = kCLLocationAccuracyNearestTenMeters
        manager.distanceFilter = 50
        manager.pausesLocationUpdatesAutomatically = true
        manager.activityType = .other
    }

    var authorization: CLAuthorizationStatus { manager.authorizationStatus }
    var latest: CLLocation? { manager.location }

    /// iOS first shows "While Using"; "Always" is offered later by the system (or in Settings).
    func requestAlways() {
        switch manager.authorizationStatus {
        case .notDetermined: manager.requestWhenInUseAuthorization()
        case .authorizedWhenInUse: manager.requestAlwaysAuthorization()
        default: break
        }
    }

    func start() {
        running = true
        guard [.authorizedAlways, .authorizedWhenInUse].contains(manager.authorizationStatus) else { return }
        if CLLocationManager.significantLocationChangeMonitoringAvailable() {
            manager.startMonitoringSignificantLocationChanges()
        }
        manager.startMonitoringVisits()
        if foreground { manager.startUpdatingLocation() }
    }

    func stop() {
        running = false
        manager.stopMonitoringSignificantLocationChanges()
        manager.stopMonitoringVisits()
        manager.stopUpdatingLocation()
    }

    func setForeground(_ on: Bool) {
        foreground = on
        guard running else { return }
        if on { manager.startUpdatingLocation() } else { manager.stopUpdatingLocation() }
    }

    /// One fresh fix (Settings › Send now).
    func requestOnce() { manager.requestLocation() }

    static func payload(_ l: CLLocation, source: String, battery: Int?, zoneEvent: LocationPayload.ZoneEvent? = nil, at date: Date? = nil) -> LocationPayload {
        LocationPayload(
            lat: l.coordinate.latitude, lon: l.coordinate.longitude, accuracy_m: max(0, l.horizontalAccuracy),
            altitude: l.verticalAccuracy >= 0 ? l.altitude : nil,
            speed: l.speed >= 0 ? l.speed : nil,
            course: l.course >= 0 ? l.course : nil,
            vertical_accuracy: l.verticalAccuracy >= 0 ? l.verticalAccuracy : nil,
            battery: battery, source: source, ts: LocationPayload.format(date ?? l.timestamp), zone_event: zoneEvent)
    }

    fileprivate func handle(_ locations: [CLLocation]) {
        guard running, let l = locations.last, l.horizontalAccuracy >= 0 else { return }
        let source = foreground && UIApplication.shared.applicationState == .active ? "gps" : "significant_change"
        onFix?(Self.payload(l, source: source, battery: SensorService.batteryPercent))
    }

    /// A visit as a location (arrival, or departure once known).
    nonisolated static func location(of v: CLVisit) -> CLLocation? {
        guard v.horizontalAccuracy >= 0 else { return nil }
        let when = v.departureDate == .distantFuture ? v.arrivalDate : v.departureDate
        guard when != .distantPast else { return nil }
        return CLLocation(coordinate: v.coordinate, altitude: 0, horizontalAccuracy: v.horizontalAccuracy, verticalAccuracy: -1, timestamp: when)
    }

    fileprivate func handleVisit(_ l: CLLocation) {
        guard running else { return }
        onFix?(Self.payload(l, source: "visit", battery: SensorService.batteryPercent))
    }
}

extension LocationService: CLLocationManagerDelegate {
    nonisolated func locationManager(_: CLLocationManager, didUpdateLocations locations: [CLLocation]) {
        MainActor.assumeIsolated { handle(locations) }
    }

    nonisolated func locationManager(_: CLLocationManager, didVisit visit: CLVisit) {
        guard let l = Self.location(of: visit) else { return }
        MainActor.assumeIsolated { handleVisit(l) }
    }

    nonisolated func locationManager(_: CLLocationManager, didFailWithError error: Error) {
        let code = (error as? CLError)?.code.rawValue ?? -1
        DebugLog.shared.add("location error \(code)")
    }

    nonisolated func locationManagerDidChangeAuthorization(_ m: CLLocationManager) {
        let s = m.authorizationStatus
        MainActor.assumeIsolated {
            DebugLog.shared.add("location permission: \(s.label)")
            if running { start() }
            onAuthorizationChange?(s)
        }
    }
}

extension CLAuthorizationStatus {
    var label: String {
        switch self {
        case .notDetermined: return "not determined"
        case .restricted: return "restricted"
        case .denied: return "denied"
        case .authorizedAlways: return "always"
        case .authorizedWhenInUse: return "when in use"
        @unknown default: return "unknown"
        }
    }
}

/// Region monitoring for the hub's zones (CLMonitor, iOS 17). iOS allows 20 regions per app.
@MainActor
final class ZoneMonitor {
    /// Alphanumeric only (CLMonitor asserts otherwise).
    static let name = "AlfredZones"
    /// Monitor name (tests use their own: one CLMonitor per name and process).
    let name: String

    init(name: String = ZoneMonitor.name) {
        precondition(name.allSatisfy { $0.isLetter || $0.isNumber }, "CLMonitor names must be alphanumeric")
        self.name = name
    }
    static let limit = 20
    private var monitor: CLMonitor?
    private var events: Task<Void, Never>?
    /// zone id, entered?, event time
    var onEvent: ((String, Bool, Date) -> Void)?
    /// Last state reported per zone (no duplicate enter/exit after relaunch).
    private var statesKey: String { name == Self.name ? "zoneStates" : "zoneStates.\(name)" }
    private var reported: [String: Bool] {
        get { (UserDefaults.standard.dictionary(forKey: statesKey) as? [String: Bool]) ?? [:] }
        set { UserDefaults.standard.set(newValue, forKey: statesKey) }
    }

    /// Must run early on every launch: iOS relaunches the app for region events and delivers them
    /// to a monitor with the same name.
    func start() async {
        _ = await obtain()
    }

    /// One monitor per name and process: CLMonitor asserts on a second instance, so concurrent
    /// callers share one creation task.
    private var creating: Task<CLMonitor, Never>?

    private func obtain() async -> CLMonitor {
        if let monitor { return monitor }
        if let creating { return await creating.value }
        let name = name
        let t = Task { await CLMonitor(name) }
        creating = t
        let m = await t.value
        if monitor == nil {
            monitor = m
            events = Task { [weak self] in
                do {
                    for try await e in await m.events {
                        let entered: Bool
                        switch e.state {
                        case .satisfied: entered = true
                        case .unsatisfied: entered = false
                        default: continue
                        }
                        self?.deliver(e.identifier, entered: entered, at: e.date)
                    }
                } catch {
                    DebugLog.shared.add("zone monitor stopped")
                }
            }
        }
        return m
    }

    private func deliver(_ id: String, entered: Bool, at date: Date) {
        var r = reported
        // First state of a zone: only an "inside" is news.
        if r[id] == entered || (r[id] == nil && !entered) {
            r[id] = entered
            reported = r
            return
        }
        r[id] = entered
        reported = r
        onEvent?(id, entered, date)
    }

    /// Monitors exactly these zones (first 20 by the hub's priority); unchanged ones keep their state.
    func set(_ zones: [Zone]) async {
        let m = await obtain()
        let wanted = Array(zones.sorted { ($0.priority ?? .max) < ($1.priority ?? .max) }.prefix(Self.limit))
        let ids = Set(wanted.map(\.id))
        for id in await m.identifiers where !ids.contains(id) {
            await m.remove(id)
        }
        var r = reported
        r = r.filter { ids.contains($0.key) }
        for z in wanted {
            let center = CLLocationCoordinate2D(latitude: z.lat, longitude: z.lon)
            let radius = max(z.radius, 100)
            if let c = await m.record(for: z.id)?.condition as? CLMonitor.CircularGeographicCondition,
               abs(c.center.latitude - center.latitude) < 1e-6, abs(c.center.longitude - center.longitude) < 1e-6, abs(c.radius - radius) < 0.5 {
                continue
            }
            r[z.id] = nil
            await m.add(CLMonitor.CircularGeographicCondition(center: center, radius: radius), identifier: z.id, assuming: .unsatisfied)
        }
        reported = r
    }

    func clear() async {
        if let m = monitor {
            for id in await m.identifiers { await m.remove(id) }
        }
        reported = [:]
    }

    var count: Int {
        get async { await monitor?.identifiers.count ?? 0 }
    }
}
