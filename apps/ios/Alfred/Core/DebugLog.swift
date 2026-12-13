import Foundation
import os

/// In-app debug log (Settings › Debug log): last 200 lines, secrets and coordinates never written.
final class DebugLog: Sendable {
    struct Entry: Identifiable, Sendable {
        let id: Int
        let date: Date
        let text: String
    }

    static let shared = DebugLog()
    static let limit = 200

    private let state = OSAllocatedUnfairLock(initialState: (next: 0, entries: [Entry]()))
    private let logger = Logger(subsystem: "pro.alfred.app", category: "app")

    func add(_ message: String) {
        let text = Self.redact(message)
        logger.info("\(text, privacy: .public)")
        state.withLock { s in
            s.entries.append(Entry(id: s.next, date: Date(), text: text))
            s.next += 1
            if s.entries.count > Self.limit { s.entries.removeFirst(s.entries.count - Self.limit) }
        }
    }

    var entries: [Entry] { state.withLock { $0.entries } }

    func clear() { state.withLock { $0.entries.removeAll() } }

    /// Long token-like runs (tokens, webhook ids, keys, pair codes, ciphertext) → `‹redacted›`;
    /// decimal coordinates → `‹coord›`.
    static func redact(_ s: String) -> String {
        var out = s.replacingOccurrences(of: #"[A-Za-z0-9_\-+/=]{20,}"#, with: "‹redacted›", options: .regularExpression)
        out = out.replacingOccurrences(of: #"-?\d{1,3}\.\d{3,}"#, with: "‹coord›", options: .regularExpression)
        return out
    }
}
