import CryptoKit
import Foundation

/// The short pairing code typed from the hub's Add phone dialog (docs/mobile-api.md › Short code).
/// 8 characters of Crockford base32 without I L O U 0 1, shown `XXXX-XXXX`.
enum ShortCode {
    static let alphabet: Set<Character> = Set("23456789ABCDEFGHJKMNPQRSTVWXYZ")
    static let length = 8

    struct Filtered: Equatable {
        /// Valid characters in order, upper case (may be longer than `length`).
        let code: String
        /// Something other than a separator was dropped (O, I, 0, …): tell the user.
        let rejected: Bool
    }

    /// Spaces and dashes are separators (dropped silently); letters are upper-cased; anything
    /// else outside the alphabet is dropped and flagged.
    static func filter(_ text: String) -> Filtered {
        var out = ""
        var rejected = false
        for ch in text {
            if ch.isWhitespace || "-‐‑–—".contains(ch) { continue }
            let up = Character(String(ch).uppercased())
            if alphabet.contains(up) { out.append(up) } else { rejected = true }
        }
        return Filtered(code: out, rejected: rejected)
    }

    /// Exactly a whole code (any case, with or without dash / spaces) → canonical form, else nil.
    static func normalize(_ text: String) -> String? {
        let f = filter(text)
        return !f.rejected && f.code.count == length ? f.code : nil
    }

    /// `K7QM2XRP` → `K7QM-2XRP`.
    static func display(_ code: String) -> String {
        guard code.count == length else { return code }
        return "\(code.prefix(4))-\(code.suffix(4))"
    }

    /// What the app sends instead of the code: hex SHA-256 of `alfred-pair-lookup-v1:` + code.
    static func lookupID(_ code: String) -> String {
        let digest = SHA256.hash(data: Data("alfred-pair-lookup-v1:\(code)".utf8))
        return digest.map { String(format: "%02x", $0) }.joined()
    }

    /// 6 digits: first 4 bytes of SHA-256(hub_pub ‖ code), big-endian, mod 1 000 000.
    static func checkCode(hubPub: Data, code: String) -> String {
        var data = hubPub
        data.append(Data(code.utf8))
        let d = Array(SHA256.hash(data: data))
        let n = (UInt32(d[0]) << 24) | (UInt32(d[1]) << 16) | (UInt32(d[2]) << 8) | UInt32(d[3])
        return String(format: "%06u", n % 1_000_000)
    }

    /// `179186` → `179 186` (easier to compare aloud).
    static func grouped(_ check: String) -> String {
        check.count == 6 ? "\(check.prefix(3)) \(check.suffix(3))" : check
    }
}

/// The hub address typed by the user: `alfred.local:8123`, `192.168.1.20`, `[fe80::1]:8123`,
/// `http(s)://…`. Without a scheme: http and, without a port, the hub's 8123.
enum HubAddress {
    static let defaultPort = 8123

    static func parse(_ text: String) -> URL? {
        var s = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !s.isEmpty, !s.contains(where: \.isWhitespace) else { return nil }
        let hasScheme = s.contains("://")
        if !hasScheme {
            // A bare IPv6 address (several colons, no brackets) gets brackets.
            if !s.contains("["), s.filter({ $0 == ":" }).count >= 2 { s = "[\(s)]" }
            s = "http://\(s)"
        }
        guard var c = URLComponents(string: s),
              let scheme = c.scheme?.lowercased(), ["http", "https"].contains(scheme),
              let host = c.host, !host.isEmpty else { return nil }
        if let p = c.port, !(1...65535).contains(p) { return nil }
        if !hasScheme, c.port == nil { c.port = defaultPort }
        c.scheme = scheme
        c.path = ""
        c.query = nil
        c.fragment = nil
        c.user = nil
        c.password = nil
        return c.url
    }

    /// `http://alfred.local:8123` → `alfred.local:8123` (for messages).
    static func label(_ url: URL) -> String {
        var s = url.absoluteString
        if s.hasPrefix("http://") { s.removeFirst(7) }
        return s
    }
}
