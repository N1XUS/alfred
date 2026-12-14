import Foundation

/// Keychain and file I/O of `AppModel`, off the main actor.
actor Persistence {
    let store: SecureStore
    let queueFile: QueueFile
    /// The app's one message counter (also handed to every `HubClient`).
    let counter: MessageCounter
    /// Stamp of the newest queue write applied (see `writeQueue`).
    private var queueStamp = 0

    init(store: SecureStore, queueFile: QueueFile, counter: MessageCounter) {
        self.store = store
        self.queueFile = queueFile
        self.counter = counter
    }

    /// Saved pairing (nil: not paired or unreadable) and the offline queue.
    func load() -> (credentials: Credentials?, queue: OfflineQueue) {
        (Credentials.load(from: store), queueFile.load())
    }

    func save(_ c: Credentials) throws {
        try c.save(to: store)
    }

    func resetCounter() throws {
        try counter.reset()
    }

    func removeAll() throws {
        try store.removeAll()
    }

    /// Writes the queue (`nil`: deletes the file). Callers stamp writes in the order they make
    /// them; one that arrives after a newer one is dropped, so the file never goes back in time.
    func writeQueue(_ q: OfflineQueue?, stamp: Int) {
        guard stamp > queueStamp else { return }
        queueStamp = stamp
        if let q { queueFile.save(q) } else { queueFile.delete() }
    }
}
