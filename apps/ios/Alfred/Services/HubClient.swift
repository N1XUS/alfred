import CryptoKit
import Foundation

/// Talks to the paired hub: address selection, encrypted webhook, phone-token REST calls.
actor HubClient {
    private(set) var credentials: Credentials
    private let codec: WebhookCodec
    private let counter: MessageCounter
    private let session: URLSession
    private let log: DebugLog
    private var choice: EndpointSelector.Choice?
    private var checkedAt = Date.distantPast
    /// Re-check which address to use after this long (moving between home and away).
    private let recheck: TimeInterval = 120

    /// `counter` is the app's one counter for this phone (shared with re-pairing, so a late
    /// call from an old client never races a reset). `session` defaults to `HubHTTP.ephemeral`.
    init(credentials: Credentials, counter: MessageCounter, session: URLSession = HubHTTP.ephemeral, log: DebugLog = .shared) throws {
        self.credentials = credentials
        codec = WebhookCodec(webhookID: credentials.webhookID, keys: try credentials.keys())
        self.counter = counter
        self.session = session
        self.log = log
    }

    // MARK: address

    /// The address in use (probing when stale or forced); nil = offline.
    func endpoint(force: Bool = false) async -> EndpointSelector.Choice? {
        if !force, let choice, Date().timeIntervalSince(checkedAt) < recheck { return choice }
        let s = session
        let c = await EndpointSelector.choose(local: credentials.localURL, remote: credentials.remoteURL) { url, kind in
            await EndpointSelector.probe(url, kind: kind, session: s)
        }
        if c?.kind != choice?.kind { log.add("hub address: \(c?.kind.rawValue ?? "unreachable")") }
        choice = c
        checkedAt = Date()
        return c
    }

    // MARK: webhook

    /// One encrypted webhook call. Retries once on the other address after a network error.
    func send<P: Encodable & Sendable, R: Decodable & Sendable>(_ type: WebhookType, _ payload: P, as _: R.Type) async throws -> R {
        precondition(type != .registerPush || PushSupport.enabled, "push is off in this build")
        for attempt in 0..<2 {
            guard let base = await endpoint(force: attempt > 0)?.url else { throw HubError.offline }
            let n = try counter.next()
            let body = try codec.requestBody(type: type, payload: payload, counter: n, timestamp: Int64(Date().timeIntervalSince1970))
            let req = HubHTTP.jsonRequest(base.appending(path: "api/mobile/webhook/\(credentials.webhookID)"), body: body)
            do {
                let (data, resp) = try await session.data(for: req)
                let status = (resp as? HTTPURLResponse)?.statusCode ?? 0
                do {
                    let r = try codec.decodeReply(R.self, type: type, status: status, body: data)
                    log.add("\(type.rawValue): ok")
                    return r
                } catch let e as HubError {
                    log.add("\(type.rawValue): \(Self.describe(e))")
                    throw e
                }
            } catch let e as URLError {
                if e.code == .cancelled, Task.isCancelled { throw CancellationError() }
                log.add("\(type.rawValue): network error \(e.code.rawValue)")
                checkedAt = .distantPast
                if attempt == 1 { throw HubError.offline }
            }
        }
        throw HubError.offline
    }

    // MARK: REST (phone token)

    func registration() async throws -> RegistrationInfo {
        let (data, status) = try await rest("GET", "api/mobile/registration")
        guard status == 200 else { throw HubError.http(status: status, code: nil, message: nil) }
        guard var r = try? JSONDecoder().decode(RegistrationInfo.self, from: data) else { throw HubError.badReply }
        r.remote = RemoteUpdate.parse(data)
        return r
    }

    /// The hub's remote address changed (tunnel set up, moved or removed): use it from now on.
    func updateRemoteURL(_ url: URL?) {
        guard url != credentials.remoteURL else { return }
        credentials.remoteURL = url
        choice = nil // re-probe on the next request
        log.add(url == nil ? "remote access removed on the hub" : "remote address updated")
    }

    /// Removes this phone on the hub (revokes the token and webhook).
    func revokeSelf() async throws {
        let (_, status) = try await rest("DELETE", "api/mobile/devices/\(credentials.deviceID)")
        guard status == 200 || status == 404 else { throw HubError.http(status: status, code: nil, message: nil) }
    }

    private func rest(_ method: String, _ path: String) async throws -> (Data, Int) {
        guard let base = await endpoint()?.url else { throw HubError.offline }
        var req = URLRequest(url: base.appending(path: path))
        req.httpMethod = method
        req.setValue("Bearer \(credentials.token)", forHTTPHeaderField: "Authorization")
        do {
            let (data, resp) = try await session.data(for: req)
            return (data, (resp as? HTTPURLResponse)?.statusCode ?? 0)
        } catch {
            // The caller went away: not a sign that the hub is unreachable.
            if HubHTTP.isCancellation(error) { throw CancellationError() }
            checkedAt = .distantPast
            throw HubError.offline
        }
    }

    static func describe(_ e: HubError) -> String {
        switch e {
        case .offline: return "offline"
        case .notPaired: return "not paired"
        case let .http(status, code, _): return "HTTP \(status) \(code ?? "")"
        case .badReply: return "unreadable reply"
        case .hubKeyMismatch: return "hub key mismatch"
        case let .tooManyAttempts(s, _): return "too many attempts (\(s) s)"
        }
    }
}

// MARK: - HTTP helpers

/// Request building, error bodies and the URL session shared by `HubClient` and `Registrar`.
enum HubHTTP {
    /// No cookies, no cache, no waiting for connectivity (the caller decides when to retry).
    static func makeSession() -> URLSession {
        let cfg = URLSessionConfiguration.ephemeral
        cfg.timeoutIntervalForRequest = 15
        cfg.waitsForConnectivity = false
        cfg.httpCookieStorage = nil
        cfg.urlCache = nil
        return URLSession(configuration: cfg)
    }

    static let ephemeral = makeSession()

    static func jsonRequest(_ url: URL, body: Data, timeout: TimeInterval? = nil) -> URLRequest {
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = body
        if let timeout { req.timeoutInterval = timeout }
        return req
    }

    /// POST a JSON body → (body, HTTP response). Network errors become `HubError.offline`;
    /// cancellation is rethrown as `CancellationError`.
    static func postJSON(_ url: URL, _ body: some Encodable, timeout: TimeInterval, session: URLSession) async throws -> (Data, HTTPURLResponse?) {
        let req = jsonRequest(url, body: try JSONEncoder().encode(body), timeout: timeout)
        do {
            let (data, resp) = try await session.data(for: req)
            return (data, resp as? HTTPURLResponse)
        } catch {
            if isCancellation(error) { throw CancellationError() }
            throw HubError.offline
        }
    }

    private struct ErrorBody: Decodable {
        struct I: Decodable { let message: String? }
        let error: String?
        let message: String?
        let i18n: I?
    }

    /// The hub's error body (`{error, message, i18n: {message}}`) → `HubError.http`; the code is
    /// the i18n key when there is one, else `error`.
    static func decodeHubError(status: Int, data: Data) -> HubError {
        let e = try? JSONDecoder().decode(ErrorBody.self, from: data)
        return .http(status: status, code: e?.i18n?.message ?? e?.error, message: e?.message ?? e?.error)
    }

    static func isCancellation(_ error: Error) -> Bool {
        if error is CancellationError { return true }
        if let e = error as? URLError, e.code == .cancelled { return true }
        return false
    }
}

// MARK: - registration

enum Registrar {
    struct DeviceInfo: Sendable {
        var name: String
        var model: String
        var osVersion: String
        var appVersion: String
        var appID: String
    }

    /// Short code → the pairing payload (what the QR holds), via `POST /api/mobile/pair/lookup` at
    /// the typed address. Sends only the code's hash. The typed address becomes the home address.
    static func lookup(base: URL, code: String, session: URLSession = HubHTTP.ephemeral) async throws -> PairingPayload {
        let (data, http) = try await HubHTTP.postJSON(base.appending(path: "api/mobile/pair/lookup"), ["lookup": ShortCode.lookupID(code)], timeout: 10, session: session)
        let status = http?.statusCode ?? 0
        guard status == 200 else {
            let e = HubHTTP.decodeHubError(status: status, data: data)
            if status == 429, case let .http(_, key, _) = e {
                let wait = http?.value(forHTTPHeaderField: "Retry-After").flatMap { Int($0) } ?? 60
                throw HubError.tooManyAttempts(retryAfter: max(1, wait), hubWide: key == "mobile.pair.short_locked")
            }
            throw e
        }
        guard let text = String(data: data, encoding: .utf8), let p = try? PairingPayload.parse(text) else { throw HubError.badReply }
        return PairingPayload(v: p.v, hubID: p.hubID, name: p.name, localURL: base, remoteURL: p.remoteURL, pairCode: p.pairCode, hubPub: p.hubPub)
    }

    /// `POST /api/mobile/register` with a fresh phone key → credentials (not yet saved).
    static func register(_ p: PairingPayload, device: DeviceInfo, session: URLSession = HubHTTP.ephemeral) async throws -> Credentials {
        guard let choice = await EndpointSelector.choose(local: p.localURL, remote: p.remoteURL, isReachable: { url, kind in
            await EndpointSelector.probe(url, kind: kind, session: session)
        }) else { throw HubError.offline }
        let key = Curve25519.KeyAgreement.PrivateKey()
        // Refuse a bad hub key before using up the code.
        _ = try MobileCrypto.deriveKeys(phonePrivate: key, hubPublic: p.hubPublicKey)
        let body = RegisterRequest(pair_code: p.pairCode, device_name: device.name, model: device.model, os_version: device.osVersion, app_version: device.appVersion, app_id: device.appID, phone_pub: Base64URL.encode(key.publicKey.rawRepresentation))
        let (data, http) = try await HubHTTP.postJSON(choice.url.appending(path: "api/mobile/register"), body, timeout: 15, session: session)
        let status = http?.statusCode ?? 0
        guard status == 200 else { throw HubHTTP.decodeHubError(status: status, data: data) }
        guard let r = try? JSONDecoder().decode(RegisterResponse.self, from: data) else { throw HubError.badReply }
        // Pinned: the key in the reply must be the one in the QR.
        guard Base64URL.decode(r.hub_pub) == p.hubPublicKey else { throw HubError.hubKeyMismatch }
        return Credentials(hubID: p.hubID, hubName: p.name, localURL: p.localURL, remoteURL: p.remoteURL, hubPub: p.hubPub, deviceID: r.device_id, token: r.token, webhookID: r.webhook_id, phonePrivateKey: key.rawRepresentation, userName: r.user?.name, deviceTracker: r.device_tracker, deviceName: device.name)
    }
}
