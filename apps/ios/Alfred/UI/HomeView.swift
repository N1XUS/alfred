import SwiftUI
import WebKit

/// The hub's own web UI, signed in with this phone's token.
struct HomeView: View {
    @Environment(AppModel.self) private var model
    @State private var reloadToken = 0
    @State private var showLogoutHint = false

    var body: some View {
        NavigationStack {
            Group {
                if model.needsRepair {
                    RepairNotice()
                } else if let url = model.baseURL, let c = model.credentials {
                    HubWebView(base: url, token: c.token, reload: reloadToken) {
                        showLogoutHint = true
                    }
                    .ignoresSafeArea(edges: .bottom)
                } else if model.connection == .checking || model.connection == .unknown {
                    ProgressView("Connecting to your hub…")
                } else {
                    ContentUnavailableView {
                        Label("Hub unreachable", systemImage: "wifi.exclamationmark")
                    } description: {
                        Text("Neither the home address nor remote access answers. Location updates are kept and sent later.")
                    } actions: {
                        Button("Try again") { Task { await model.refreshConnection() } }
                            .buttonStyle(.borderedProminent)
                    }
                }
            }
            .navigationTitle(model.credentials?.hubName ?? "Alfred")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        reloadToken += 1
                    } label: {
                        Label("Reload", systemImage: "arrow.clockwise")
                    }
                    .disabled(model.baseURL == nil)
                }
            }
            .alert("Signing out of the phone app", isPresented: $showLogoutHint) {
                Button("OK", role: .cancel) { reloadToken += 1 }
            } message: {
                Text("To sign this phone out, use Settings › Sign out in the app. It removes the phone from the hub.")
            }
        }
    }
}

struct RepairNotice: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        ContentUnavailableView {
            Label("Phone removed from the hub", systemImage: "iphone.slash")
        } description: {
            Text("This phone is no longer paired with the hub. Pair it again to keep sharing your location.")
        } actions: {
            Button("Pair again") { Task { await model.forget() } }
                .buttonStyle(.borderedProminent)
        }
    }
}

/// WKWebView with the phone token injected into the hub UI's storage (non-persistent data store:
/// nothing is written to disk). Only the hub's origin is shown; other links open in Safari.
/// The UI's own "sign out" is intercepted: it would revoke the phone token.
struct HubWebView: UIViewRepresentable {
    let base: URL
    let token: String
    let reload: Int
    let onLogout: () -> Void

    static func origin(of url: URL) -> String {
        var s = "\(url.scheme ?? "http")://\(url.host ?? "")"
        if let p = url.port { s += ":\(p)" }
        return s
    }

    static func bootstrapScript(origin: String, token: String) -> String {
        func js(_ s: String) -> String {
            let d = (try? JSONSerialization.data(withJSONObject: [s])) ?? Data("[\"\"]".utf8)
            return String(decoding: d, as: UTF8.self).dropFirst().dropLast().description
        }
        return """
        (function () {
          var ORIGIN = \(js(origin));
          if (location.origin !== ORIGIN) return;
          try { localStorage.setItem('alfred.token', \(js(token))); } catch (e) {}
          var f = window.fetch;
          window.fetch = function (input, init) {
            try {
              var u = new URL(typeof input === 'string' ? input : (input && input.url) || String(input), location.href);
              var m = ((init && init.method) || (input && input.method) || 'GET').toUpperCase();
              if (u.origin === ORIGIN && u.pathname === '/api/auth/logout' && m === 'POST') {
                window.webkit.messageHandlers.alfred.postMessage('logout');
                return Promise.resolve(new Response('{}', { status: 200, headers: { 'Content-Type': 'application/json' } }));
              }
            } catch (e) {}
            return f.apply(this, arguments);
          };
        })();
        """
    }

    func makeCoordinator() -> Coordinator { Coordinator(origin: Self.origin(of: base), onLogout: onLogout) }

    func makeUIView(context: Context) -> WKWebView {
        let cfg = WKWebViewConfiguration()
        cfg.websiteDataStore = .nonPersistent()
        let ucc = WKUserContentController()
        ucc.addUserScript(WKUserScript(source: Self.bootstrapScript(origin: Self.origin(of: base), token: token), injectionTime: .atDocumentStart, forMainFrameOnly: true))
        ucc.add(WeakHandler(context.coordinator), name: "alfred")
        cfg.userContentController = ucc
        let v = WKWebView(frame: .zero, configuration: cfg)
        v.navigationDelegate = context.coordinator
        v.allowsBackForwardNavigationGestures = true
        v.isInspectable = false
        context.coordinator.loaded = (base, reload)
        v.load(URLRequest(url: base))
        return v
    }

    func updateUIView(_ v: WKWebView, context: Context) {
        context.coordinator.onLogout = onLogout
        if context.coordinator.loaded?.0 != base {
            context.coordinator.loaded = (base, reload)
            v.load(URLRequest(url: base))
        } else if context.coordinator.loaded?.1 != reload {
            context.coordinator.loaded = (base, reload)
            v.reload()
        }
    }

    static func dismantleUIView(_ v: WKWebView, coordinator _: Coordinator) {
        v.configuration.userContentController.removeScriptMessageHandler(forName: "alfred")
    }

    @MainActor
    final class Coordinator: NSObject, WKNavigationDelegate, WKScriptMessageHandler {
        let origin: String
        var onLogout: () -> Void
        var loaded: (URL, Int)?

        init(origin: String, onLogout: @escaping () -> Void) {
            self.origin = origin
            self.onLogout = onLogout
        }

        func webView(_: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
            guard let url = action.request.url else { return .cancel }
            if url.scheme == "about" || url.scheme == "blob" || url.scheme == "data" || HubWebView.origin(of: url) == origin { return .allow }
            if action.targetFrame?.isMainFrame ?? true, ["http", "https"].contains(url.scheme?.lowercased() ?? "") {
                await UIApplication.shared.open(url)
            }
            return .cancel
        }

        func userContentController(_: WKUserContentController, didReceive message: WKScriptMessage) {
            if message.body as? String == "logout" { onLogout() }
        }
    }

    /// The content controller retains its handlers; this breaks the cycle.
    final class WeakHandler: NSObject, WKScriptMessageHandler {
        weak var target: Coordinator?

        init(_ t: Coordinator) {
            target = t
        }

        func userContentController(_ c: WKUserContentController, didReceive message: WKScriptMessage) {
            MainActor.assumeIsolated { target?.userContentController(c, didReceive: message) }
        }
    }
}
