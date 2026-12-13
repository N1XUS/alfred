import CoreLocation
import SwiftUI

struct SettingsView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.openURL) private var openURL
    @State private var confirmSignOut = false
    @State private var confirmRepair = false
    @State private var busy = false

    var body: some View {
        NavigationStack {
            Form {
                if model.needsRepair {
                    Section {
                        RepairNotice()
                    }
                }
                hubSection
                locationSection
                Section {
                    NavigationLink {
                        PrivacyView()
                    } label: {
                        Label("Privacy", systemImage: "hand.raised")
                    }
                    NavigationLink {
                        DebugLogView()
                    } label: {
                        Label("Debug log", systemImage: "ladybug")
                    }
                }
                Section {
                    Button("Pair again") { confirmRepair = true }
                    Button("Sign out", role: .destructive) { confirmSignOut = true }
                        .disabled(busy)
                } footer: {
                    Text("Sign out removes this phone from the hub and deletes its keys from this iPhone.")
                }
                Section {
                    LabeledContent("App version", value: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "–")
                }
            }
            .navigationTitle("Settings")
            .refreshable {
                await model.refreshConnection()
                await model.refreshRegistration()
            }
            .confirmationDialog("Sign out of \(model.credentials?.hubName ?? "Alfred")?", isPresented: $confirmSignOut, titleVisibility: .visible) {
                Button("Sign out and remove this phone", role: .destructive) {
                    busy = true
                    Task {
                        await model.signOut()
                        busy = false
                    }
                }
            } message: {
                Text("Location sharing stops. To use the app again, pair it with a new code.")
            }
            .confirmationDialog("Pair again?", isPresented: $confirmRepair, titleVisibility: .visible) {
                Button("Forget this hub on this iPhone", role: .destructive) {
                    Task { await model.forget() }
                }
            } message: {
                Text("Use this when the hub no longer knows this phone. If it still does, remove the old entry in the hub's Settings › Phones.")
            }
        }
    }

    private var hubSection: some View {
        Section("Hub") {
            LabeledContent("Name", value: model.credentials?.hubName ?? "–")
            LabeledContent("Connection") {
                HStack(spacing: 6) {
                    Image(systemName: model.connection.symbol)
                        .foregroundStyle(model.connection.tint)
                        .accessibilityHidden(true)
                    Text(model.connection.label)
                }
            }
            if let url = model.baseURL {
                LabeledContent("Address", value: url.host() ?? url.absoluteString)
            }
            if let u = model.credentials?.userName {
                LabeledContent("Signed in as", value: u)
            }
            if let n = model.credentials?.deviceName {
                LabeledContent("Phone name", value: n)
            }
            Button("Check connection") {
                Task { await model.refreshConnection() }
            }
        }
    }

    private var locationSection: some View {
        Section {
            Toggle("Share my location", isOn: Binding(
                get: { !model.trackingPaused },
                set: { on in Task { await model.setTrackingPaused(!on) } }))
            LabeledContent("Permission") {
                Text(model.authorization.displayName)
                    .foregroundStyle(model.authorization == .authorizedAlways ? Color.secondary : Color.orange)
            }
            if model.authorization == .notDetermined || model.authorization == .authorizedWhenInUse {
                Button(model.authorization == .notDetermined ? "Allow location access" : "Allow access Always") {
                    model.requestLocationPermission()
                }
            }
            if model.authorization != .authorizedAlways {
                Button("Open iOS Settings") {
                    if let u = URL(string: UIApplication.openSettingsURLString) { openURL(u) }
                }
            }
            LabeledContent("Last sent") {
                if let d = model.lastSentAt {
                    Text(d, format: .relative(presentation: .named))
                } else {
                    Text("Never")
                }
            }
            if let r = model.lastResult {
                LabeledContent("Hub says", value: r.trackerStateLabel)
            }
            LabeledContent("Zones watched", value: model.zoneCount.formatted())
            if model.queueCount > 0 {
                LabeledContent("Waiting to send", value: model.queueCount.formatted())
            }
            Button("Send location now") { model.sendLocationNow() }
                .disabled(model.trackingPaused || ![.authorizedAlways, .authorizedWhenInUse].contains(model.authorization))
        } header: {
            Text("Location")
        } footer: {
            Text("With Always access, Alfred tells your hub when you arrive or leave, using little battery (significant changes and zone alerts). Pausing tells the hub that sharing is off.")
        }
    }
}

extension AppModel.Connection {
    var label: LocalizedStringKey {
        switch self {
        case .unknown, .checking: return "Checking…"
        case .local: return "Home network"
        case .remote: return "Remote access"
        case .offline: return "Unreachable"
        }
    }

    var symbol: String {
        switch self {
        case .unknown, .checking: return "ellipsis.circle"
        case .local: return "house.fill"
        case .remote: return "globe"
        case .offline: return "wifi.exclamationmark"
        }
    }

    var tint: Color {
        switch self {
        case .local, .remote: return .green
        case .offline: return .red
        default: return .secondary
        }
    }
}

extension CLAuthorizationStatus {
    var displayName: LocalizedStringKey {
        switch self {
        case .authorizedAlways: return "Always"
        case .authorizedWhenInUse: return "While using the app"
        case .denied: return "Denied"
        case .restricted: return "Restricted"
        case .notDetermined: return "Not asked yet"
        @unknown default: return "Unknown"
        }
    }
}

extension String {
    /// Tracker states / drop reasons from the hub, shown to the user.
    var trackerStateLabel: String {
        switch self {
        case "home": return String(localized: "Home")
        case "not_home": return String(localized: "Away")
        case "inaccurate": return String(localized: "Ignored (inaccurate)")
        case "out_of_order": return String(localized: "Ignored (older than the last one)")
        case "too_old", "future": return String(localized: "Rejected (check the clock)")
        default: return self
        }
    }
}

struct PrivacyView: View {
    var body: some View {
        List {
            Section {
                Text("Your location goes only to your own hub, never to Alfred's makers or any cloud service.")
                Text("Every message is end-to-end encrypted with keys made on this iPhone when you paired (X25519, ChaCha20-Poly1305). Remote access through a tunnel cannot read it.")
                Text("The app sends: location (with accuracy, speed, heading), zone arrivals and departures, battery level and charging state, and whether sharing is paused.")
                Text("It does not send Wi-Fi names, contacts, photos or anything else.")
                Text("Who on your hub can see your coordinates is set in the hub's Settings › Phones › Who can see where you are. Others still see home or away.")
                Text("The hub deletes old location history after the retention period set by its admin.")
            }
        }
        .navigationTitle("Privacy")
    }
}

struct DebugLogView: View {
    @State private var entries = DebugLog.shared.entries

    var body: some View {
        List(entries.reversed()) { e in
            VStack(alignment: .leading, spacing: 2) {
                Text(e.date, format: .dateTime.hour().minute().second())
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Text(verbatim: e.text)
                    .font(.footnote.monospaced())
            }
        }
        .overlay {
            if entries.isEmpty {
                ContentUnavailableView("No entries", systemImage: "text.alignleft")
            }
        }
        .navigationTitle("Debug log")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                ShareLink(item: entries.map { "\($0.date.ISO8601Format()) \($0.text)" }.joined(separator: "\n")) {
                    Label("Share", systemImage: "square.and.arrow.up")
                }
            }
        }
        .refreshable { entries = DebugLog.shared.entries }
        .footer
    }
}

private extension View {
    var footer: some View {
        safeAreaInset(edge: .bottom) {
            Text("Tokens, keys and coordinates are never written to this log.")
                .font(.caption)
                .foregroundStyle(.secondary)
                .padding(8)
                .frame(maxWidth: .infinity)
                .background(.bar)
        }
    }
}

/// Asked right after pairing.
struct LocationPermissionView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(spacing: 20) {
            Image(systemName: "location.circle.fill")
                .font(.system(size: 64))
                .foregroundStyle(.tint)
                .accessibilityHidden(true)
            Text("Let your home know where you are")
                .font(.title2.bold())
                .multilineTextAlignment(.center)
            Text("Alfred uses your location to switch your home to away when everyone has left and to welcome you back. Choose \"Allow While Using App\" now; iOS later asks to allow it Always so it works when the app is closed.")
                .multilineTextAlignment(.center)
                .foregroundStyle(.secondary)
            Button {
                model.requestLocationPermission()
                dismiss()
            } label: {
                Text("Continue").frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.large)
            Button("Not now") { dismiss() }
        }
        .padding(28)
        .presentationDetents([.medium, .large])
    }
}
