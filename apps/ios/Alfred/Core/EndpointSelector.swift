import Foundation

/// Picks the hub address for pairing: `local_url` when it answers (home network), else
/// `remote_url`. A paired phone asks for proof instead (`HubClient.check`).
enum EndpointSelector {
    enum Kind: String, Sendable {
        case local, remote
    }

    struct Choice: Equatable, Sendable {
        let url: URL
        let kind: Kind
    }

    /// `isReachable` gets a short timeout from the caller (local: ~2 s, remote: ~6 s).
    static func choose(local: URL?, remote: URL?, isReachable: @Sendable (URL, Kind) async -> Bool) async -> Choice? {
        if let local, await isReachable(local, .local) { return Choice(url: local, kind: .local) }
        if let remote, remote != local, await isReachable(remote, .remote) { return Choice(url: remote, kind: .remote) }
        return nil
    }

    static func timeout(for kind: Kind) -> TimeInterval { kind == .local ? 2 : 6 }

    /// Any HTTP answer from the hub's API counts (401 without a token is fine): the host is up.
    /// Says nothing about who answers, so only for pairing (no token or hub key yet).
    static func probe(_ base: URL, kind: Kind, session: URLSession = .shared) async -> Bool {
        var req = URLRequest(url: base.appending(path: "api/mobile/registration"))
        req.timeoutInterval = timeout(for: kind)
        req.cachePolicy = .reloadIgnoringLocalCacheData
        guard let (_, resp) = try? await session.data(for: req) else { return false }
        return resp is HTTPURLResponse
    }
}
