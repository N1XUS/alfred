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
    /// Open the Enter code flow on launch (`ALFRED_E2E_ENTER=1`).
    static var enterCode: Bool { env["ALFRED_E2E_ENTER"] == "1" }
    /// Prefill the hub address (`ALFRED_E2E_ADDRESS=127.0.0.1:18123`).
    static var address: String? { env["ALFRED_E2E_ADDRESS"] }
    /// Prefill the short code boxes (`ALFRED_E2E_CODE=K7QM-2XRP`; a partial code just fills some boxes).
    static var shortCode: String? { env["ALFRED_E2E_CODE"] }
    /// Continue past prefilled steps (address → code → lookup) (`ALFRED_E2E_ADVANCE=1`).
    static var advance: Bool { env["ALFRED_E2E_ADVANCE"] == "1" }
    /// Answer "Matches" on the check code step (`ALFRED_E2E_MATCH=1`).
    static var match: Bool { env["ALFRED_E2E_MATCH"] == "1" }
    #else
    static let pairText: String? = nil
    static let autoPair = false
    static let tab: String? = nil
    static let enterCode = false
    static let address: String? = nil
    static let shortCode: String? = nil
    static let advance = false
    static let match = false
    #endif
}
