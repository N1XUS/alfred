import Foundation

/// Location fixes not yet delivered, oldest first, bounded. Zone events are kept in preference to
/// plain fixes when full; fixes the hub would refuse as too old (12 h) are dropped.
struct OfflineQueue: Codable, Equatable, Sendable {
    static let defaultCapacity = 50
    static let maxAge: TimeInterval = 12 * 3600

    private(set) var items: [LocationPayload] = []
    var capacity: Int = defaultCapacity

    var isEmpty: Bool { items.isEmpty }
    var count: Int { items.count }
    var first: LocationPayload? { items.first }

    mutating func push(_ fix: LocationPayload) {
        items.append(fix)
        while items.count > capacity {
            if let i = items.firstIndex(where: { $0.zone_event == nil }) {
                items.remove(at: i)
            } else {
                items.removeFirst()
            }
        }
    }

    mutating func removeFirst() {
        if !items.isEmpty { items.removeFirst() }
    }

    mutating func dropExpired(now: Date = Date()) {
        items.removeAll { ($0.date.map { now.timeIntervalSince($0) > Self.maxAge }) ?? true }
    }

    mutating func removeAll() { items.removeAll() }
}

/// Persists the queue as a file readable after the first unlock (background launches).
struct QueueFile: Sendable {
    let url: URL

    static var standard: QueueFile {
        let dir = (try? FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)) ?? FileManager.default.temporaryDirectory
        return QueueFile(url: dir.appending(path: "location-queue.json"))
    }

    func load() -> OfflineQueue {
        guard let d = try? Data(contentsOf: url), let q = try? JSONDecoder().decode(OfflineQueue.self, from: d) else { return OfflineQueue() }
        return q
    }

    func save(_ q: OfflineQueue) {
        guard let d = try? JSONEncoder().encode(q) else { return }
        try? d.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }

    func delete() { try? FileManager.default.removeItem(at: url) }
}
