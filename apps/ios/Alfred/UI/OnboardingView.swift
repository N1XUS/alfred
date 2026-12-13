import SwiftUI
import VisionKit

/// Pairing: scan the QR from Settings › Phones (or paste it), confirm, register, ask for location.
struct OnboardingView: View {
    @Environment(AppModel.self) private var model
    @State private var scanning = false
    @State private var pasting = false
    @State private var path: [PairRoute] = []
    @State private var error: String?

    private var canScan: Bool { DataScannerViewController.isSupported && DataScannerViewController.isAvailable }

    var body: some View {
        NavigationStack(path: $path) {
            ScrollView {
                VStack(spacing: 24) {
                    Image("Logo") // the Alfred logo (tools/render-logo.swift from ui/public/icon.svg)
                        .resizable()
                        .frame(width: 96, height: 96)
                        .shadow(color: .black.opacity(0.12), radius: 8, y: 4)
                        .accessibilityHidden(true)
                        .padding(.top, 32)
                    Text("Welcome to Alfred")
                        .font(.largeTitle.bold())
                        .multilineTextAlignment(.center)
                    Text("Connect this iPhone to your Alfred hub. On the hub, open Settings › Phones › Add phone to show a pairing code.")
                        .font(.body)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                    VStack(spacing: 12) {
                        if canScan {
                            Button {
                                scanning = true
                            } label: {
                                Label("Scan QR code", systemImage: "qrcode.viewfinder")
                                    .frame(maxWidth: .infinity)
                            }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.large)
                            Button {
                                path = [.address]
                            } label: {
                                Label("Enter code", systemImage: "character.cursor.ibeam")
                                    .frame(maxWidth: .infinity)
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.large)
                        } else {
                            Button {
                                path = [.address]
                            } label: {
                                Label("Enter code", systemImage: "character.cursor.ibeam")
                                    .frame(maxWidth: .infinity)
                            }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.large)
                            Text("No camera here: type the short code shown under the QR code on the hub.")
                                .font(.footnote)
                                .foregroundStyle(.secondary)
                                .multilineTextAlignment(.center)
                        }
                        Button {
                            pasting = true
                        } label: {
                            Label("Paste pairing text", systemImage: "doc.on.clipboard")
                                .font(.footnote)
                        }
                        .buttonStyle(.borderless)
                        .padding(.top, 4)
                    }
                    if let error {
                        Text(error)
                            .font(.callout)
                            .foregroundStyle(.red)
                            .multilineTextAlignment(.center)
                    }
                }
                .padding(24)
                .frame(maxWidth: 560)
                .frame(maxWidth: .infinity)
            }
            .navigationDestination(for: PairRoute.self) { route in
                switch route {
                case .address: HubAddressStep(path: $path)
                case let .code(base): CodeEntryStep(base: base, path: $path)
                case let .check(p, check): CheckCodeStep(payload: p, check: check, path: $path)
                case let .confirm(p): ConfirmPairView(payload: p)
                }
            }
            .task {
                if let t = E2EHooks.pairText, path.isEmpty { accept(t) }
                if E2EHooks.enterCode, path.isEmpty { path = [.address] }
            }
            .sheet(isPresented: $scanning) {
                QRScanSheet { text in
                    scanning = false
                    accept(text)
                }
            }
            .sheet(isPresented: $pasting) {
                PasteCodeSheet { text in
                    pasting = false
                    accept(text)
                }
            }
        }
    }

    private func accept(_ text: String) {
        do {
            path = [.confirm(try PairingPayload.parse(text))]
            error = nil
        } catch let e as PairingPayload.ParseError {
            error = e.message
        } catch {
            self.error = String(localized: "This is not an Alfred pairing code.")
        }
    }
}

extension PairingPayload: Identifiable {
    var id: String { pairCode }
}

extension PairingPayload: Hashable {
    func hash(into h: inout Hasher) { h.combine(pairCode) }
}

extension PairingPayload.ParseError {
    var message: String {
        switch self {
        case .notPairingCode: return String(localized: "This is not an Alfred pairing code.")
        case .unsupportedVersion: return String(localized: "This pairing code needs a newer version of the app.")
        case .badHubKey: return String(localized: "The pairing code is damaged (hub key). Show a new code on the hub.")
        case .noAddress: return String(localized: "The pairing code has no usable hub address.")
        }
    }
}

/// Shows the hub, lets the user name the phone, registers.
struct ConfirmPairView: View {
    @Environment(AppModel.self) private var model
    let payload: PairingPayload
    @State private var deviceName = UIDevice.current.name
    @State private var busy = false
    @State private var error: String?

    var body: some View {
        Form {
            Section("Hub") {
                LabeledContent("Name", value: payload.name)
                if let l = payload.localURL {
                    LabeledContent("Home address", value: l.absoluteString)
                }
                if let r = payload.remoteURL {
                    LabeledContent("Remote address", value: r.absoluteString)
                }
            }
            Section {
                TextField("Phone name", text: $deviceName)
                    .textInputAutocapitalization(.words)
                    .autocorrectionDisabled()
            } header: {
                Text("This phone")
            } footer: {
                Text("Shown on the hub. Your location is shared with this hub only, end-to-end encrypted.")
            }
            if let error {
                Section {
                    Text(error).foregroundStyle(.red)
                }
            }
            Section {
                Button {
                    Task { await pair() }
                } label: {
                    HStack {
                        Text("Pair with \(payload.name)")
                        Spacer()
                        if busy { ProgressView() }
                    }
                }
                .disabled(busy || deviceName.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .navigationTitle("Pair")
        .navigationBarTitleDisplayMode(.inline)
        .task {
            if E2EHooks.autoPair { await pair() }
        }
    }

    private func pair() async {
        busy = true
        defer { busy = false }
        do {
            try await model.pair(payload, deviceName: deviceName)
        } catch let e as HubError {
            error = e.pairingMessage
        } catch {
            self.error = String(localized: "Pairing failed. Try again with a new code.")
        }
    }
}

extension HubError {
    var pairingMessage: String {
        switch self {
        case .offline: return String(localized: "Can't reach the hub. Make sure this iPhone is on your home network (or remote access is on).")
        case .http(_, "mobile.pair.expired", _): return String(localized: "This pairing code has expired. Show a new one on the hub.")
        case .http(_, "mobile.pair.invalid", _): return String(localized: "This pairing code was already used or is unknown. Show a new one on the hub.")
        case .http(429, _, _): return String(localized: "Too many attempts. Wait a minute and try again.")
        case .hubKeyMismatch: return String(localized: "The hub answered with a different key than the pairing code. Pairing stopped for your safety.")
        default: return String(localized: "Pairing failed. Try again with a new code.")
        }
    }
}

/// Paste / type the pairing code text (simulator, or a camera-less setup).
struct PasteCodeSheet: View {
    let onDone: (String) -> Void
    @State private var text = ""
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextEditor(text: $text)
                        .font(.body.monospaced())
                        .frame(minHeight: 160)
                        .autocorrectionDisabled()
                        .textInputAutocapitalization(.never)
                        .accessibilityLabel(Text("Pairing code"))
                    PasteButton(payloadType: String.self) { items in
                        if let s = items.first { text = s }
                    }
                } footer: {
                    Text("On the hub, Settings › Phones › Add phone › Copy code.")
                }
            }
            .navigationTitle("Pairing code")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Continue") { onDone(text) }
                        .disabled(text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
        }
    }
}

/// Camera QR scanner (VisionKit).
struct QRScanSheet: View {
    let onCode: (String) -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            QRScannerView(onCode: onCode)
                .ignoresSafeArea()
                .navigationTitle("Scan pairing code")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel") { dismiss() }
                    }
                }
        }
    }
}

struct QRScannerView: UIViewControllerRepresentable {
    let onCode: (String) -> Void

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let vc = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])], qualityLevel: .balanced, isHighlightingEnabled: true)
        vc.delegate = context.coordinator
        try? vc.startScanning()
        return vc
    }

    func updateUIViewController(_: DataScannerViewController, context _: Context) {}

    func makeCoordinator() -> Coordinator { Coordinator(onCode: onCode) }

    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let onCode: (String) -> Void
        private var done = false

        init(onCode: @escaping (String) -> Void) {
            self.onCode = onCode
        }

        func dataScanner(_ scanner: DataScannerViewController, didAdd items: [RecognizedItem], allItems _: [RecognizedItem]) {
            for case let .barcode(b) in items {
                if let s = b.payloadStringValue, !done {
                    done = true
                    scanner.stopScanning()
                    onCode(s)
                    return
                }
            }
        }
    }
}
