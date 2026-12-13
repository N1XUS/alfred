// Push notifications — OFF in this build.
//
// A free Apple ID (Personal Team) cannot use the Push Notifications capability (`aps-environment`):
// adding it breaks provisioning. Everything push-related lives in this file behind the
// `ALFRED_PUSH` compile-time flag, and the app registers with `push_platform: "none"`.
//
// To switch on with a paid account (apps/ios/README.md › Push later):
// 1. Signing.local.xcconfig: `ALFRED_FLAGS = ALFRED_PUSH`.
// 2. Target › Signing & Capabilities: add Push Notifications (Xcode writes `aps-environment`).
// 3. Hub: Settings › Phones › APNs key (.p8, Key ID, Team ID, bundle id, sandbox for Xcode builds).
// 4. Optional: a Notification Service Extension target that calls `MobileCrypto.openPush` to show
//    the end-to-end encrypted text (docs/mobile-api.md › Push notifications); keys must then move to
//    a shared Keychain access group.

import Foundation

enum PushSupport {
    #if ALFRED_PUSH
    static let enabled = true
    #else
    static let enabled = false
    #endif
}

#if ALFRED_PUSH
import UIKit
import UserNotifications

/// App delegate pieces for push: APNs token → `register_push`; action taps → `notification_action`.
@MainActor
final class PushCoordinator: NSObject, UNUserNotificationCenterDelegate {
    static let category = "ALFRED_ACTIONS"
    var client: () -> HubClient?

    init(client: @escaping () -> HubClient?) {
        self.client = client
        super.init()
        UNUserNotificationCenter.current().delegate = self
    }

    func requestAuthorization() async {
        let granted = (try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge])) ?? false
        if granted { UIApplication.shared.registerForRemoteNotifications() }
    }

    struct PushRegistration: Encodable, Sendable {
        let push_platform = "apns"
        let push_token: String
        let push_e2e = true
    }

    func didRegister(deviceToken: Data) {
        let hex = deviceToken.hexString
        Task {
            _ = try? await client()?.send(.registerPush, PushRegistration(push_token: hex), as: ResultReply.self)
        }
    }

    struct ActionPayload: Encodable, Sendable {
        let action: String
        let tag: String?
        let reply_text: String?
    }

    nonisolated func userNotificationCenter(_: UNUserNotificationCenter, didReceive response: UNNotificationResponse) async {
        let action = response.actionIdentifier
        guard action != UNNotificationDefaultActionIdentifier, action != UNNotificationDismissActionIdentifier else { return }
        let info = response.notification.request.content.userInfo
        let tag = (info["alfred"] as? [String: Any])?["tag"] as? String
        let text = (response as? UNTextInputNotificationResponse)?.userText
        let payload = ActionPayload(action: action, tag: tag, reply_text: text)
        let c = await MainActor.run { client() }
        _ = try? await c?.send(.notificationAction, payload, as: ResultReply.self)
    }
}
#endif
