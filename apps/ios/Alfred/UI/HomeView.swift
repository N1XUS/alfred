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
                    HubWebView(base: url, token: c.token, reload: reloadToken, page: model.webPage) {
                        showLogoutHint = true
                    }
                    // One web view per accepted address: its script and navigation rules are for that origin.
                    .id(model.webPageID)
                    .ignoresSafeArea(edges: .bottom)
                } else if model.connection == .checking || model.connection == .unknown {
                    ProgressView("Connecting to your hub…")
                } else if model.hubOutdated {
                    ContentUnavailableView {
                        Label("Update your hub", systemImage: "arrow.down.circle")
                    } description: {
                        Text("This version of the app needs a newer Alfred on your hub to open it safely. Location updates are still sent.")
                    } actions: {
                        Button("Try again") { Task { await model.refreshConnection() } }
                            .buttonStyle(.borderedProminent)
                    }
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
/// nothing is written to disk). `base` must have proved to be the hub (`AppModel.baseURL`).
/// Only the hub's pages are shown; other links open in Safari.
/// The UI's own "sign out" is intercepted: it would revoke the phone token.
struct HubWebView: UIViewRepresentable {
    let base: URL
    let token: String
    let reload: Int
    let page: Page
    let onLogout: () -> Void

    /// The open web view, and the UI route (`#/…`) last shown so that the next one comes back to it.
    @MainActor
    final class Page {
        fileprivate(set) var route: String?
        fileprivate weak var holder: Holder?

        /// Ends the page at once. It holds the token and reconnects by itself, so it must not
        /// outlive the proof of its address.
        func close() {
            guard let v = holder?.web else { return }
            route = v.url?.fragment(percentEncoded: true)
            holder?.close()
        }
    }

    /// Owns the web view: letting go of it closes the page and its connections.
    final class Holder: UIView {
        fileprivate private(set) var web: WKWebView?

        init(_ v: WKWebView) {
            web = v
            super.init(frame: .zero)
            v.autoresizingMask = [.flexibleWidth, .flexibleHeight]
            addSubview(v)
        }

        @available(*, unavailable)
        required init?(coder _: NSCoder) { fatalError("not used") }

        func close() {
            guard let v = web else { return }
            v.stopLoading()
            v.configuration.userContentController.removeScriptMessageHandler(forName: "alfred")
            v.configuration.userContentController.removeAllUserScripts()
            // Off the page now; WebKit may keep the view itself a moment longer.
            v.navigationDelegate = nil
            v.loadHTMLString("", baseURL: nil)
            v.removeFromSuperview()
            web = nil
        }
    }

    nonisolated static func start(base: URL, route: String?) -> URL {
        guard let route, route.hasPrefix("/"), var c = URLComponents(url: base, resolvingAgainstBaseURL: false) else { return base }
        c.percentEncodedFragment = route
        return c.url ?? base
    }

    /// Same origin and, behind a relay's shared origin (`/h/<hub id>`), the same hub.
    nonisolated static func isHub(_ url: URL, base: URL) -> Bool {
        guard origin(of: url) == origin(of: base) else { return false }
        let prefix = path(of: base)
        return prefix.isEmpty || url.path() == prefix || url.path().hasPrefix(prefix + "/")
    }

    /// Path without the trailing `/` (`""` for a hub at the root).
    nonisolated static func path(of url: URL) -> String {
        let p = url.path()
        return p.hasSuffix("/") ? String(p.dropLast()) : p
    }

    nonisolated static func origin(of url: URL) -> String {
        var s = "\(url.scheme ?? "http")://\(url.host ?? "")"
        if let p = url.port { s += ":\(p)" }
        return s
    }

    static func bootstrapScript(base: URL, token: String) -> String {
        func js(_ s: String) -> String {
            let d = (try? JSONSerialization.data(withJSONObject: [s])) ?? Data("[\"\"]".utf8)
            return String(decoding: d, as: UTF8.self).dropFirst().dropLast().description
        }
        return """
        (function () {
          var ORIGIN = \(js(origin(of: base))), BASE = \(js(path(of: base)));
          if (location.origin !== ORIGIN || (location.pathname + '/').indexOf(BASE + '/') !== 0) return;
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

    func makeCoordinator() -> Coordinator { Coordinator(base: base, page: page, onLogout: onLogout) }

    func makeUIView(context: Context) -> Holder {
        let cfg = WKWebViewConfiguration()
        cfg.websiteDataStore = .nonPersistent()
        let ucc = WKUserContentController()
        ucc.addUserScript(WKUserScript(source: Self.bootstrapScript(base: base, token: token), injectionTime: .atDocumentStart, forMainFrameOnly: true))
        ucc.add(WeakHandler(context.coordinator), name: "alfred")
        cfg.userContentController = ucc
        let v = WKWebView(frame: .zero, configuration: cfg)
        v.navigationDelegate = context.coordinator
        v.allowsBackForwardNavigationGestures = true
        v.isInspectable = false
        context.coordinator.loaded = reload
        v.load(URLRequest(url: Self.start(base: base, route: page.route)))
        let h = Holder(v)
        page.holder = h
        return h
    }

    func updateUIView(_ h: Holder, context: Context) {
        context.coordinator.onLogout = onLogout
        if context.coordinator.loaded != reload {
            context.coordinator.loaded = reload
            h.web?.reload()
        }
    }

    static func dismantleUIView(_ h: Holder, coordinator: Coordinator) {
        if coordinator.page.holder === h { coordinator.page.close() } else { h.close() }
    }

    @MainActor
    final class Coordinator: NSObject, WKNavigationDelegate, WKScriptMessageHandler {
        let base: URL
        let page: Page
        var onLogout: () -> Void
        var loaded: Int?

        init(base: URL, page: Page, onLogout: @escaping () -> Void) {
            self.base = base
            self.page = page
            self.onLogout = onLogout
        }

        func webView(_: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
            guard let url = action.request.url else { return .cancel }
            if url.scheme == "about" || url.scheme == "blob" || url.scheme == "data" || HubWebView.isHub(url, base: base) { return .allow }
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
