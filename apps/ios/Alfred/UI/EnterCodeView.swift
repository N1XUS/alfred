import SwiftUI
import UIKit

/// The welcome screen's navigation path: pairing by short code (docs/mobile-api.md › Short code)
/// is 1 hub address → 2 code boxes → 3 compare the check code with the hub → confirm (phone name,
/// register); the QR / pasted text goes straight to confirm.
enum PairRoute: Hashable {
    case address
    case code(URL)
    case check(PairingPayload, String)
    case confirm(PairingPayload)
}

struct HubAddressStep: View {
    @Binding var path: [PairRoute]
    @State private var address = E2EHooks.address ?? "alfred.local:8123"
    @State private var checking = false
    @State private var error: String?
    @FocusState private var focused: Bool

    var body: some View {
        Form {
            Section {
                TextField("Hub address", text: $address, prompt: Text(verbatim: "alfred.local:8123"))
                    .keyboardType(.URL)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.next)
                    .focused($focused)
                    .onSubmit { Task { await go() } }
                    .environment(\.layoutDirection, .leftToRight)
            } header: {
                Text("Hub address")
            } footer: {
                Text("Usually alfred.local:8123. You can also type the hub's IP address, for example 192.168.1.20:8123, or its https remote address.")
            }
            if let error {
                Section {
                    Label(error, systemImage: "wifi.exclamationmark")
                        .foregroundStyle(.red)
                }
            }
            Section {
                Button {
                    Task { await go() }
                } label: {
                    HStack {
                        Text("Continue")
                        Spacer()
                        if checking { ProgressView() }
                    }
                }
                .disabled(checking || address.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .navigationTitle("Step 1 of 3")
        .navigationBarTitleDisplayMode(.inline)
        .task {
            if E2EHooks.advance, E2EHooks.address != nil, path.count == 1 { await go() }
        }
    }

    private func go() async {
        guard let url = HubAddress.parse(address) else {
            error = String(localized: "That is not an address. Example: alfred.local:8123 or 192.168.1.20:8123.")
            return
        }
        checking = true
        defer { checking = false }
        if await EndpointSelector.probe(url, kind: .remote) {
            error = nil
            path.append(.code(url))
        } else {
            error = HubError.unreachableMessage(url)
        }
    }
}

extension HubError {
    static func unreachableMessage(_ url: URL) -> String {
        String(localized: "Can't reach a hub at \(HubAddress.label(url)). Check that this iPhone is on the same Wi-Fi as the hub, then try the hub's IP address (shown on your router), for example 192.168.1.20:8123.")
    }

    /// Short-code lookup errors.
    func lookupMessage(_ base: URL) -> String {
        switch self {
        case .offline: return Self.unreachableMessage(base)
        case .http(_, "mobile.pair.short_invalid", _):
            return String(localized: "This code is not valid or has expired. Check it, or show a new code on the hub.")
        case .http(404, _, _), .http(405, _, _):
            return String(localized: "This hub does not support short codes yet. Update the hub, or scan the QR code.")
        case let .tooManyAttempts(seconds, hubWide):
            let wait = Duration.seconds(seconds).formatted(.units(allowed: [.minutes, .seconds], width: .wide))
            return hubWide
                ? String(localized: "Too many wrong codes were tried on this hub, so all short codes were cancelled. Try again in \(wait), or scan the QR code.")
                : String(localized: "Too many wrong codes. Try again in \(wait).")
        case .badReply: return String(localized: "The hub's answer could not be read. Is this address really your Alfred hub?")
        default: return String(localized: "Something went wrong. Try again.")
        }
    }
}

/// Step 2: the eight code boxes.
struct CodeEntryStep: View {
    let base: URL
    @Binding var path: [PairRoute]
    @State private var code = ShortCode.filter(E2EHooks.shortCode ?? "").code.prefix(ShortCode.length).description
    @State private var busy = false
    @State private var error: String?
    /// The code a lookup last ran for (auto-submit once per complete code).
    @State private var tried = ""

    var body: some View {
        ScrollView {
            VStack(spacing: 20) {
                Text("Type the code shown under the QR code on the hub (Settings › Phones › Add phone).")
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                OTPCodeField(code: $code)
                    .onChange(of: code) { _, c in
                        if c.count < ShortCode.length { error = nil }
                        submitIfComplete()
                    }
                if let error {
                    Text(error)
                        .font(.callout)
                        .foregroundStyle(.red)
                        .multilineTextAlignment(.center)
                        .accessibilityAddTraits(.updatesFrequently)
                }
                Button {
                    tried = ""
                    submitIfComplete()
                } label: {
                    HStack(spacing: 8) {
                        if busy { ProgressView() }
                        Text("Continue")
                    }
                    .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .disabled(busy || code.count != ShortCode.length)
                Text("Hub: \(HubAddress.label(base))")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
            }
            .padding(24)
            .frame(maxWidth: 560)
            .frame(maxWidth: .infinity)
        }
        .navigationTitle("Step 2 of 3")
        .navigationBarTitleDisplayMode(.inline)
        .task {
            if E2EHooks.advance { submitIfComplete() }
        }
    }

    private func submitIfComplete() {
        guard code.count == ShortCode.length, code != tried, !busy else { return }
        tried = code
        Task { await lookup(code) }
    }

    private func lookup(_ c: String) async {
        busy = true
        defer { busy = false }
        do {
            let p = try await Registrar.lookup(base: base, code: c)
            error = nil
            path.append(.check(p, ShortCode.checkCode(hubPub: p.hubPublicKey, code: c)))
        } catch let e as HubError {
            error = e.lookupMessage(base)
            UINotificationFeedbackGenerator().notificationOccurred(.error)
            UIAccessibility.post(notification: .announcement, argument: error)
        } catch {
            self.error = String(localized: "Something went wrong. Try again.")
        }
    }
}

/// Step 3: the person compares the check code with the hub's dialog before anything is registered.
struct CheckCodeStep: View {
    let payload: PairingPayload
    let check: String
    @Binding var path: [PairRoute]
    @State private var mismatch = false

    var body: some View {
        ScrollView {
            VStack(spacing: 20) {
                Image(systemName: "checkmark.shield")
                    .font(.system(size: 44))
                    .foregroundStyle(.tint)
                    .accessibilityHidden(true)
                Text(payload.name)
                    .font(.title2.bold())
                    .multilineTextAlignment(.center)
                VStack(spacing: 6) {
                    Text("Check code")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                    Text(ShortCode.grouped(check))
                        .font(.system(.largeTitle, design: .monospaced).weight(.semibold))
                        .monospacedDigit()
                        .environment(\.layoutDirection, .leftToRight)
                        .accessibilityLabel(Text(check.map(String.init).joined(separator: " ")))
                }
                .padding(.vertical, 16)
                .frame(maxWidth: .infinity)
                .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 16))
                Text("Does the hub show the same check code?")
                    .font(.headline)
                    .multilineTextAlignment(.center)
                Text("It is in the Add phone dialog, under the short code. If it differs, this iPhone is not talking to your hub directly.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                VStack(spacing: 12) {
                    Button {
                        path.append(.confirm(payload))
                    } label: {
                        Label("Matches", systemImage: "checkmark")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.large)
                    Button(role: .destructive) {
                        mismatch = true
                    } label: {
                        Label("Doesn't match", systemImage: "xmark")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.large)
                }
            }
            .padding(24)
            .frame(maxWidth: 560)
            .frame(maxWidth: .infinity)
        }
        .navigationTitle("Step 3 of 3")
        .navigationBarTitleDisplayMode(.inline)
        .alert("Pairing stopped", isPresented: $mismatch) {
            // Back to the welcome screen.
            Button("OK") { path.removeAll() }
        } message: {
            Text("Nothing was paired. The check codes differ, so the address may belong to another device, or someone on the network is in between. Show a new code on the hub and try again, preferably by scanning the QR code.")
        }
        .task {
            if E2EHooks.match, path.last == .check(payload, check) { path.append(.confirm(payload)) }
        }
    }
}

/// Eight code boxes (4 – 4) over one hidden text field: typing fills the next box, backspace
/// empties the last, a pasted or autofilled code fills them all. Characters outside the
/// alphabet are refused with a shake and a haptic. Always left to right.
struct OTPCodeField: View {
    @Binding var code: String
    @State private var text = ""
    @State private var shakes: CGFloat = 0
    @State private var refused = false
    @FocusState private var focused: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @ScaledMetric(relativeTo: .title2) private var boxWidth: CGFloat = 34
    @ScaledMetric(relativeTo: .title2) private var boxHeight: CGFloat = 46

    var body: some View {
        VStack(spacing: 10) {
            ZStack {
                TextField(text: $text, prompt: Text(verbatim: "")) { Text("Pairing code") }
                    .textContentType(.oneTimeCode)
                    .keyboardType(.asciiCapable)
                    .textInputAutocapitalization(.characters)
                    .autocorrectionDisabled()
                    .focused($focused)
                    .foregroundStyle(.clear)
                    .tint(.clear)
                    .accessibilityLabel(Text("Pairing code"))
                    .accessibilityValue(Text(code.map(String.init).joined(separator: " ")))
                    .accessibilityHint(Text("8 characters, letters and digits"))
                boxes
                    .allowsHitTesting(false)
            }
            .contentShape(Rectangle())
            .onTapGesture { focused = true }
            .modifier(Shake(amount: shakes))
            if refused {
                Text("Codes use the digits 2–9 and the letters A–Z without I, L, O and U.")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
            }
        }
        .environment(\.layoutDirection, .leftToRight)
        .onAppear {
            text = code
            focused = true
        }
        .onChange(of: text) { old, new in accept(old: old, new: new) }
        .onChange(of: code) { _, c in
            // Set from outside (prefill): show it.
            if c != current(text) { text = c }
        }
    }

    private var boxes: some View {
        HStack(spacing: 6) {
            ForEach(0..<ShortCode.length, id: \.self) { i in
                if i == 4 {
                    Text(verbatim: "–")
                        .font(.title2.monospaced())
                        .foregroundStyle(.secondary)
                        .accessibilityHidden(true)
                }
                box(i)
            }
        }
    }

    private func box(_ i: Int) -> some View {
        let chars = Array(code)
        let ch = i < chars.count ? String(chars[i]) : ""
        let active = focused && (i == chars.count || (i == ShortCode.length - 1 && chars.count == ShortCode.length))
        return Text(ch)
            .font(.title2.monospaced().weight(.semibold))
            .frame(minWidth: boxWidth, minHeight: boxHeight)
            .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
            .overlay {
                RoundedRectangle(cornerRadius: 10)
                    .strokeBorder(active ? Color.accentColor : Color(.separator), lineWidth: active ? 2 : 1)
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(Text("Character \(i + 1) of 8"))
            .accessibilityValue(ch.isEmpty ? Text("empty") : Text(ch))
            .accessibilityAction { focused = true }
    }

    /// The code the field's text stands for.
    private func current(_ t: String) -> String {
        String(ShortCode.filter(t).code.prefix(ShortCode.length))
    }

    /// The hidden field keeps what was typed (lower case and dashes are fine: the boxes show the
    /// filtered code). It is rewritten only after a refused character, overflow, a paste or a
    /// backspace that removed nothing visible, so fast typing never races a rewrite.
    private func accept(old: String, new: String) {
        // Our own rewrite (code is always set first).
        guard new != code else { return }
        let before = ShortCode.filter(old).code
        let all = ShortCode.filter(new)
        if new.count < old.count {
            // Backspace: always empties a box (a deleted dash takes the character before it too).
            var next = String(all.code.prefix(ShortCode.length))
            if next == String(before.prefix(ShortCode.length)), !next.isEmpty { next.removeLast() }
            if code != next { code = next }
            if all.code != next || all.rejected { text = next }
            return
        }
        // What was added (typing, paste, autofill); a whole pasted code replaces the boxes.
        let inserted = new.hasPrefix(old) ? String(new.dropFirst(old.count)) : new
        let pasted = ShortCode.filter(inserted)
        let next = String((pasted.code.count >= ShortCode.length ? pasted.code : all.code).prefix(ShortCode.length))
        if pasted.rejected { refuse() } else if !inserted.isEmpty { refused = false }
        let clean = !all.rejected && all.code.count <= ShortCode.length && inserted.count <= 1
        if code != next { code = next }
        if !clean, text != next { text = next }
    }

    private func refuse() {
        refused = true
        UINotificationFeedbackGenerator().notificationOccurred(.error)
        if !reduceMotion {
            withAnimation(.linear(duration: 0.35)) { shakes += 1 }
        }
    }
}

/// Horizontal shake; `amount` counts shakes (animate +1 for one).
private struct Shake: GeometryEffect {
    var amount: CGFloat
    var animatableData: CGFloat {
        get { amount }
        set { amount = newValue }
    }

    func effectValue(size _: CGSize) -> ProjectionTransform {
        ProjectionTransform(CGAffineTransform(translationX: 8 * sin(amount * .pi * 6), y: 0))
    }
}
