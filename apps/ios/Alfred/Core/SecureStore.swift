import Foundation
import os
import Security

/// Small secrets (credentials, message counter).
protocol SecureStore: Sendable {
    func data(for key: String) throws -> Data?
    func set(_ data: Data, for key: String) throws
    func remove(_ key: String) throws
    func removeAll() throws
}

struct KeychainError: Error, Equatable {
    let status: OSStatus
}

/// Keychain generic passwords, readable after the first unlock (background launches by location
/// events must be able to sign) and never migrated to another device or backup.
struct KeychainStore: SecureStore {
    let service: String

    init(service: String = "pro.alfred.app.hub") {
        self.service = service
    }

    private func base(_ key: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service, kSecAttrAccount as String: key]
    }

    func data(for key: String) throws -> Data? {
        var q = base(key)
        q[kSecReturnData as String] = true
        q[kSecMatchLimit as String] = kSecMatchLimitOne
        var out: CFTypeRef?
        let status = SecItemCopyMatching(q as CFDictionary, &out)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else { throw KeychainError(status: status) }
        return out as? Data
    }

    func set(_ data: Data, for key: String) throws {
        let attrs: [String: Any] = [kSecValueData as String: data, kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly]
        var status = SecItemUpdate(base(key) as CFDictionary, attrs as CFDictionary)
        if status == errSecItemNotFound {
            var q = base(key)
            q.merge(attrs) { $1 }
            status = SecItemAdd(q as CFDictionary, nil)
        }
        guard status == errSecSuccess else { throw KeychainError(status: status) }
    }

    func remove(_ key: String) throws {
        let status = SecItemDelete(base(key) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw KeychainError(status: status) }
    }

    func removeAll() throws {
        let q: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service]
        let status = SecItemDelete(q as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw KeychainError(status: status) }
    }
}

/// In-memory store (tests, previews).
final class MemoryStore: SecureStore {
    private let items = OSAllocatedUnfairLock(initialState: [String: Data]())

    func data(for key: String) throws -> Data? { items.withLock { $0[key] } }
    func set(_ data: Data, for key: String) throws { items.withLock { $0[key] = data } }
    func remove(_ key: String) throws { _ = items.withLock { $0.removeValue(forKey: key) } }
    func removeAll() throws { items.withLock { $0.removeAll() } }
}

#if targetEnvironment(simulator)
/// Simulator only: unsigned simulator builds (`CODE_SIGNING_ALLOWED=NO`) get
/// `errSecMissingEntitlement` from the Keychain. Falls back to a file in Application Support.
/// Never compiled for devices.
final class SimulatorFileStore: SecureStore {
    private let url: URL
    private let lock = OSAllocatedUnfairLock()

    init(name: String) {
        let dir = (try? FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)) ?? FileManager.default.temporaryDirectory
        url = dir.appending(path: "\(name).simulator-secrets.json")
    }

    private func read() -> [String: Data] {
        guard let d = try? Data(contentsOf: url) else { return [:] }
        return (try? JSONDecoder().decode([String: Data].self, from: d)) ?? [:]
    }

    private func write(_ m: [String: Data]) throws {
        try JSONEncoder().encode(m).write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }

    func data(for key: String) throws -> Data? { lock.withLock { read()[key] } }
    func set(_ data: Data, for key: String) throws {
        try lock.withLock {
            var m = read()
            m[key] = data
            try write(m)
        }
    }

    func remove(_ key: String) throws {
        try lock.withLock {
            var m = read()
            m.removeValue(forKey: key)
            try write(m)
        }
    }

    func removeAll() throws { lock.withLock { try? FileManager.default.removeItem(at: url) } }
}
#endif

enum SecureStores {
    /// The Keychain; on an unsigned simulator build, a file (see `SimulatorFileStore`).
    static func standard() -> SecureStore {
        let keychain = KeychainStore()
        #if targetEnvironment(simulator)
        do {
            try keychain.set(Data([1]), for: "probe")
            try? keychain.remove("probe")
        } catch let e as KeychainError where e.status == errSecMissingEntitlement {
            DebugLog.shared.add("simulator without Keychain: using a file store")
            return SimulatorFileStore(name: keychain.service)
        } catch {}
        #endif
        return keychain
    }
}
