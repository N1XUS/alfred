import UIKit

/// Battery level / state (`update_sensors`). Wi-Fi SSID, next alarm and activity are not sent
/// (README › Sensors).
@MainActor
final class SensorService {
    var onChange: ((SensorPayload) -> Void)?
    private var last: SensorPayload?
    private var observers: [NSObjectProtocol] = []

    init() {
        UIDevice.current.isBatteryMonitoringEnabled = true
        let nc = NotificationCenter.default
        for name in [UIDevice.batteryStateDidChangeNotification, UIDevice.batteryLevelDidChangeNotification] {
            observers.append(nc.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.check() }
            })
        }
    }

    static var batteryPercent: Int? {
        let l = UIDevice.current.batteryLevel
        return l < 0 ? nil : Int((l * 100).rounded())
    }

    static func batteryState(_ s: UIDevice.BatteryState) -> String {
        switch s {
        case .charging: return "charging"
        case .full: return "full"
        case .unplugged: return "unplugged"
        case .unknown: return "unknown"
        @unknown default: return "unknown"
        }
    }

    func snapshot() -> SensorPayload {
        SensorPayload(battery_level: Self.batteryPercent, battery_state: Self.batteryState(UIDevice.current.batteryState))
    }

    /// Sends on a state change or a level change of 5 % or more.
    func check(force: Bool = false) {
        let s = snapshot()
        guard force || Self.differs(last, s) else { return }
        last = s
        onChange?(s)
    }

    nonisolated static func differs(_ a: SensorPayload?, _ b: SensorPayload) -> Bool {
        guard let a else { return true }
        if a.battery_state != b.battery_state { return true }
        switch (a.battery_level, b.battery_level) {
        case let (x?, y?): return abs(x - y) >= 5
        case (nil, nil): return false
        default: return true
        }
    }
}
