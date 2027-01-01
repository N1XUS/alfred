import CryptoKit
import Foundation

/// Talks to the paired hub: address selection, encrypted webhook, phone-token REST calls.
///
/// An address is used for the token (here, and by the web UI) only after it proved to be the
/// paired hub: whoever answers at `alfred.local` on another network must not get it.
actor HubClient {
    private(set) var credentials: Credentials
    private let codec: WebhookCodec
    private let counter: MessageCounter
    private let session: URLSession
    private let log: DebugLog
    private var last = Check()
    private var checking: Task<Check, Never>?
    /// Changes when the running round must not count any more (`forgetProof`).
    private var round = 0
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

    /// What the known addresses answered when asked for proof.
    struct Check: Sendable {
        /// The address that proved to be the paired hub; nil = none did.
        var choice: EndpointSelector.Choice?
        /// This phone's record, from the sealed proof.
        var registration: RegistrationInfo?
        /// No proof, but an address answers like a hub too old for `hub_info`. Good for sealed
        /// webhook calls only, never for the token or the web UI.
        var outdated: URL?
        /// No proof, but an address says this phone is unknown.
        var removed = false

        fileprivate var error: HubError {
            if outdated != nil { return .hubOutdated }
            return removed ? .http(status: 404, code: "not_found", message: nil) : .offline
        }
    }

    private enum Proof {
        case proved(RegistrationInfo), outdated, removed, refused
    }

    /// The proved address in use (asking again when stale or forced); nil = none.
    func endpoint(force: Bool = false) async -> EndpointSelector.Choice? {
        await check(force: force).choice
    }

    /// Asks the home address, then the remote one, for proof. Concurrent callers share one round.
    func check(force: Bool = false) async -> Check {
        if !force, last.choice != nil || last.outdated != nil, Date().timeIntervalSince(checkedAt) < recheck { return last }
        if let checking { return await checking.value }
        let mine = round
        let t = Task {
            let c = await askAll()
            guard mine == round else { return Check() }
            if c.choice?.kind != last.choice?.kind { log.add("hub address: \(c.choice?.kind.rawValue ?? "unreachable")") }
            last = c
            checkedAt = Date()
            checking = nil
            return c
        }
        checking = t
        return await t.value
    }

    /// Another network: nothing proved so far counts, also not a round still running.
    func forgetProof() {
        checking = nil
        round += 1
        last = Check()
        checkedAt = .distantPast
    }

    private func askAll() async -> Check {
        var c = Check()
        var addresses: [EndpointSelector.Choice] = []
        if let u = credentials.localURL { addresses.append(.init(url: u, kind: .local)) }
        if let u = credentials.remoteURL, u != credentials.localURL { addresses.append(.init(url: u, kind: .remote)) }
        for a in addresses {
            switch await prove(a) {
            case let .proved(r): return Check(choice: a, registration: r)
            case .outdated: c.outdated = c.outdated ?? a.url
            case .removed: c.removed = true
            case .refused: break
            }
        }
        return c
    }

    /// Proof = a `hub_info` reply that opens with the key pinned at pairing and echoes this
    /// request's random nonce (so a recorded reply fails). Redirects are not followed: the address
    /// itself must be the hub.
    private func prove(_ a: EndpointSelector.Choice) async -> Proof {
        for attempt in 0..<2 {
            let ask = HubInfoRequest.fresh()
            guard let n = try? counter.next(),
                  let body = try? codec.requestBody(type: .hubInfo, payload: ask, counter: n, timestamp: Int64(Date().timeIntervalSince1970)) else { return .refused }
            let req = HubHTTP.jsonRequest(webhookURL(a.url), body: body, timeout: EndpointSelector.timeout(for: a.kind))
            guard let (data, resp) = try? await session.data(for: req, delegate: NoRedirects()) else { return .refused }
            do {
                let plain = try codec.openReply(type: .hubInfo, status: (resp as? HTTPURLResponse)?.statusCode ?? 0, body: data)
                guard let info = HubInfo.parse(plain), info.nonce == ask.nonce else {
                    log.add("\(a.kind.rawValue) address: reply is not for this request")
                    return .refused
                }
                // Plain http, yet the hub was reached from away: someone here forwards to its remote
                // address. Use that address directly (https).
                if a.url.scheme?.lowercased() != "https", info.remote, info.registration.remote != .cleared {
                    log.add("\(a.kind.rawValue) address: forwarded through remote access, not used")
                    return .refused
                }
                return .proved(info.registration)
            } catch HubError.http(409, "replay", _) where attempt == 0 {
                continue // another call with a higher counter got there first
            } catch HubError.http(400, "unknown_type", _) {
                log.add("\(a.kind.rawValue) address: hub too old to prove itself")
                return .outdated
            } catch HubError.http(404, "not_found", _) {
                return .removed
            } catch {
                log.add("\(a.kind.rawValue) address: no proof (\((error as? HubError).map(Self.describe) ?? "error"))")
                return .refused
            }
        }
        return .refused
    }

    private func webhookURL(_ base: URL) -> URL { base.appending(path: "api/mobile/webhook/\(credentials.webhookID)") }

    // MARK: webhook

    /// One encrypted webhook call. Retries once on the other address after a network error.
    func send<P: Encodable & Sendable, R: Decodable & Sendable>(_ type: WebhookType, _ payload: P, as _: R.Type) async throws -> R {
        precondition(type != .registerPush || PushSupport.enabled, "push is off in this build")
        for attempt in 0..<2 {
            let c = await check(force: attempt > 0)
            guard let base = c.choice?.url ?? c.outdated else { throw c.error }
            let n = try counter.next()
            let body = try codec.requestBody(type: type, payload: payload, counter: n, timestamp: Int64(Date().timeIntervalSince1970))
            let req = HubHTTP.jsonRequest(webhookURL(base), body: body)
            do {
                let (data, resp) = try await session.data(for: req, delegate: NoRedirects())
                let status = (resp as? HTTPURLResponse)?.statusCode ?? 0
                do {
                    let r = try codec.decodeReply(R.self, type: type, status: status, body: data)
                    log.add("\(type.rawValue): ok")
                    return r
                } catch let e as HubError {
                    log.add("\(type.rawValue): \(Self.describe(e))")
                    // Overtaken by a call with a higher counter: not processed, send it again.
                    if attempt == 0, case .http(409, "replay", _) = e { continue }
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

    /// This phone's record (settings, remote address). Comes with the sealed proof, so only the
    /// paired hub can change the remote address; no token is sent for it.
    func registration() async throws -> RegistrationInfo {
        let c = await check()
        guard let r = c.registration else { throw c.error }
        return r
    }

    /// The hub's remote address changed (tunnel set up, moved or removed): use it from now on.
    func updateRemoteURL(_ url: URL?) {
        guard url != credentials.remoteURL else { return }
        credentials.remoteURL = url
        checkedAt = .distantPast // ask again on the next request
        log.add(url == nil ? "remote access removed on the hub" : "remote address updated")
    }

    /// Removes this phone on the hub (revokes the token and webhook).
    func revokeSelf() async throws {
        let (_, status) = try await rest("DELETE", "api/mobile/devices/\(credentials.deviceID)")
        guard status == 200 || status == 404 else { throw HubError.http(status: status, code: nil, message: nil) }
    }

    private func rest(_ method: String, _ path: String) async throws -> (Data, Int) {
        // The token goes out: proof right before, never a remembered one.
        let c = await check(force: true)
        guard let base = c.choice?.url else { throw c.error }
        var req = URLRequest(url: base.appending(path: path))
        req.httpMethod = method
        req.setValue("Bearer \(credentials.token)", forHTTPHeaderField: "Authorization")
        do {
            let (data, resp) = try await session.data(for: req, delegate: NoRedirects())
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
        case .hubOutdated: return "hub too old, update it"
        case let .tooManyAttempts(s, _): return "too many attempts (\(s) s)"
        }
    }
}

/// A redirect answer stays an answer: the next hop has proved nothing.
private final class NoRedirects: NSObject, URLSessionTaskDelegate {
    func urlSession(_: URLSession, task _: URLSessionTask, willPerformHTTPRedirection _: HTTPURLResponse, newRequest _: URLRequest) async -> URLRequest? { nil }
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
