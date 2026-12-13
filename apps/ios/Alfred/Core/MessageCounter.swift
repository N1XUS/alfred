import Foundation
import os

/// The webhook `counter`: strictly increasing per phone, persisted *before* use so it never goes
/// backwards (crash, kill, reinstall — the Keychain outlives the app).
final class MessageCounter: Sendable {
    static let key = "counter"
    private let store: SecureStore
    private let lock = OSAllocatedUnfairLock()

    init(store: SecureStore) {
        self.store = store
    }

    var current: UInt64 {
        lock.withLock { (try? load()) ?? 0 }
    }

    /// Reserves and returns the next value (first one: 1). Throws when it cannot be saved: never
    /// send a counter that was not persisted.
    func next() throws -> UInt64 {
        try lock.withLock {
            let n = try load() + 1
            try store.set(withUnsafeBytes(of: n.bigEndian) { Data($0) }, for: Self.key)
            return n
        }
    }

    func reset() throws {
        try lock.withLock { try store.remove(Self.key) }
    }

    private func load() throws -> UInt64 {
        guard let d = try store.data(for: Self.key), d.count == 8 else { return 0 }
        return d.reduce(0) { $0 << 8 | UInt64($1) }
    }
}
