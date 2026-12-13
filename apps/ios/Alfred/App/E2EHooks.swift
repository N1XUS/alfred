import Foundation

/// Test hooks for driving the app from `xcrun simctl launch` (no UI automation needed).
/// Compiled into DEBUG simulator builds only; release and device builds have none of this.
enum E2EHooks {
    #if DEBUG && targetEnvironment(simulator)
    private static var env: [String: String] { ProcessInfo.processInfo.environment }
    /// Pairing code text to open the confirm screen with (`SIMCTL_CHILD_ALFRED_E2E_PAIR`).
    static var pairText: String? { env["ALFRED_E2E_PAIR"] }
    /// Tap "Pair" automatically (`SIMCTL_CHILD_ALFRED_E2E_AUTOPAIR=1`).
    static var autoPair: Bool { env["ALFRED_E2E_AUTOPAIR"] == "1" }
    /// Start on this tab: `home` | `settings`.
    static var tab: String? { env["ALFRED_E2E_TAB"] }
    #else
    static let pairText: String? = nil
    static let autoPair = false
    static let tab: String? = nil
    #endif
}
