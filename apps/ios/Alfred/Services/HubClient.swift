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

    init(credentials: Credentials, store: SecureStore, log: DebugLog = .shared) throws {
        self.credentials = credentials
        codec = WebhookCodec(webhookID: credentials.webhookID, keys: try credentials.keys())
        counter = MessageCounter(store: store)
        let cfg = URLSessionConfiguration.ephemeral
        cfg.timeoutIntervalForRequest = 15
        cfg.waitsForConnectivity = false
        cfg.httpCookieStorage = nil
        cfg.urlCache = nil
        session = URLSession(configuration: cfg)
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
            var req = URLRequest(url: base.appending(path: "api/mobile/webhook/\(credentials.webhookID)"))
            req.httpMethod = "POST"
            req.setValue("application/json", forHTTPHeaderField: "Content-Type")
            req.httpBody = body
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
    static func lookup(base: URL, code: String, session: URLSession = .shared) async throws -> PairingPayload {
        var req = URLRequest(url: base.appending(path: "api/mobile/pair/lookup"))
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = try JSONEncoder().encode(["lookup": ShortCode.lookupID(code)])
        req.timeoutInterval = 10
        let data: Data
        let resp: URLResponse
        do { (data, resp) = try await session.data(for: req) } catch { throw HubError.offline }
        let http = resp as? HTTPURLResponse
        let status = http?.statusCode ?? 0
        guard status == 200 else {
            let e = try? JSONDecoder().decode(ErrorBody.self, from: data)
            let key = e?.i18n?.message ?? e?.error
            if status == 429 {
                let wait = http?.value(forHTTPHeaderField: "Retry-After").flatMap { Int($0) } ?? 60
                throw HubError.tooManyAttempts(retryAfter: max(1, wait), hubWide: key == "mobile.pair.short_locked")
            }
            throw HubError.http(status: status, code: key, message: e?.message ?? e?.error)
        }
        guard let text = String(data: data, encoding: .utf8), let p = try? PairingPayload.parse(text) else { throw HubError.badReply }
        return PairingPayload(v: p.v, hubID: p.hubID, name: p.name, localURL: base, remoteURL: p.remoteURL, pairCode: p.pairCode, hubPub: p.hubPub)
    }

    private struct ErrorBody: Decodable {
        struct I: Decodable { let message: String? }
        let error: String?
        let message: String?
        let i18n: I?
    }

    /// `POST /api/mobile/register` with a fresh phone key → credentials (not yet saved).
    static func register(_ p: PairingPayload, device: DeviceInfo, session: URLSession = .shared) async throws -> Credentials {
        guard let choice = await EndpointSelector.choose(local: p.localURL, remote: p.remoteURL, isReachable: { url, kind in
            await EndpointSelector.probe(url, kind: kind, session: session)
        }) else { throw HubError.offline }
        let key = Curve25519.KeyAgreement.PrivateKey()
        // Refuse a bad hub key before using up the code.
        _ = try MobileCrypto.deriveKeys(phonePrivate: key, hubPublic: p.hubPublicKey)
        let body = RegisterRequest(pair_code: p.pairCode, device_name: device.name, model: device.model, os_version: device.osVersion, app_version: device.appVersion, app_id: device.appID, phone_pub: Base64URL.encode(key.publicKey.rawRepresentation))
        var req = URLRequest(url: choice.url.appending(path: "api/mobile/register"))
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = try JSONEncoder().encode(body)
        req.timeoutInterval = 15
        let data: Data
        let resp: URLResponse
        do { (data, resp) = try await session.data(for: req) } catch { throw HubError.offline }
        let status = (resp as? HTTPURLResponse)?.statusCode ?? 0
        guard status == 200 else {
            struct E: Decodable {
                struct I: Decodable { let message: String? }
                let error: String?
                let message: String?
                let i18n: I?
            }
            let e = try? JSONDecoder().decode(E.self, from: data)
            throw HubError.http(status: status, code: e?.i18n?.message ?? e?.error, message: e?.message ?? e?.error)
        }
        guard let r = try? JSONDecoder().decode(RegisterResponse.self, from: data) else { throw HubError.badReply }
        // Pinned: the key in the reply must be the one in the QR.
        guard Base64URL.decode(r.hub_pub) == p.hubPublicKey else { throw HubError.hubKeyMismatch }
        return Credentials(hubID: p.hubID, hubName: p.name, localURL: p.localURL, remoteURL: p.remoteURL, hubPub: p.hubPub, deviceID: r.device_id, token: r.token, webhookID: r.webhook_id, phonePrivateKey: key.rawRepresentation, userName: r.user?.name, deviceTracker: r.device_tracker, deviceName: device.name)
    }
}
