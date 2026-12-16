import ActrBindings
import Foundation
import os

/// iOS port of the macOS Realm Service upload pin table
/// (`macos/Actrium/Models/RealmServiceUploadPins.swift`). The iOS binding runs
/// in-process, so a single scope protects every upload transaction for the
/// binding's lifetime instead of one scope per renderer reload.

nonisolated final class RealmServiceUploadScope: Sendable {
    let reloadKey: Int
    private struct State {
        var current = true
        var deadlines: [ObjectIdentifier: ContinuousClock.Instant] = [:]
    }
    private let state = OSAllocatedUnfairLock(initialState: State())

    init(reloadKey: Int = 0) { self.reloadKey = reloadKey }

    var isCurrent: Bool { state.withLock { $0.current } }

    var hasActiveUploads: Bool {
        state.withLock { $0.current && $0.deadlines.values.contains { $0 > .now } }
    }

    func invalidate() { state.withLock { $0.current = false } }

    /// The binding owns this pin across individual RPCs. Removing it through any
    /// close, failure or disconnect path also releases its residency protection.
    fileprivate final class Pin: Sendable {
        let scope: RealmServiceUploadScope
        let expires: ContinuousClock.Instant

        init(scope: RealmServiceUploadScope, expires: ContinuousClock.Instant) {
            self.scope = scope
            self.expires = expires
            scope.state.withLock { $0.deadlines[ObjectIdentifier(self)] = expires }
        }

        deinit { scope.state.withLock { $0.deadlines[ObjectIdentifier(self)] = nil } }
    }
}

/// Upload transactions are scoped to one Service binding.
nonisolated struct RealmServiceUploadPins<Peer: Sendable> {
    private struct Entry {
        let route: String
        let pin: RealmServiceUploadScope.Pin
        var peer: Peer?
        var busy = true
        var submitted = false
    }

    private var entries: [UUID: Entry] = [:]

    mutating func reserve(
        _ id: UUID, route: String, scope: RealmServiceUploadScope, now: ContinuousClock.Instant = .now
    ) throws {
        guard scope.isCurrent else { throw unavailable() }
        entries = entries.filter { $0.value.pin.scope.isCurrent && ($0.value.busy || $0.value.pin.expires > now) }
        guard entries[id] == nil, entries.count < 8 else {
            throw RealmServiceError(message: "Too many active Service uploads.")
        }
        entries[id] = Entry(route: route, pin: .init(scope: scope, expires: now + .seconds(300)))
    }

    mutating func pin(_ id: UUID, peer: Peer) throws {
        guard isActive(id) else { throw unavailable() }
        entries[id]?.peer = peer
    }

    mutating func acquire(_ id: UUID, scope: RealmServiceUploadScope, sending: Bool) throws -> (peer: Peer, route: String) {
        guard let entry = entries[id], entry.pin.scope === scope, isActive(id), !entry.busy, let peer = entry.peer else {
            throw unavailable()
        }
        guard !sending || !entry.submitted else {
            throw RealmServiceError(message: "A file send was already attempted. Start a new upload.")
        }
        entries[id]?.busy = true
        // A partial send can have delivered some chunks. Reusing the same stream
        // would restart at sequence one. A failed send requires a new upload.
        if sending { entries[id]?.submitted = true }
        return (peer, entry.route)
    }

    mutating func release(_ id: UUID) {
        entries[id]?.busy = false
    }

    func isActive(_ id: UUID) -> Bool {
        entries[id].map { $0.pin.scope.isCurrent && $0.pin.expires > .now } ?? false
    }

    mutating func close(_ id: UUID, scope: RealmServiceUploadScope) {
        guard entries[id]?.pin.scope === scope else { return }
        entries.removeValue(forKey: id)
    }

    mutating func invalidate(where matches: (Peer) -> Bool) {
        entries = entries.filter { entry in
            guard let peer = entry.value.peer else { return true }
            return !matches(peer)
        }
    }

    mutating func removeAll() {
        entries.removeAll()
    }

    private func unavailable() -> RealmServiceError {
        RealmServiceError(message: "The Service upload is no longer available or is busy.")
    }
}

nonisolated struct RealmServiceUploadChunks: Sequence {
    let file: Data
    let chunkSize: Int

    static func ranges(start: Int = 0, end: Int, chunkSize: Int) -> some Sequence<(UInt64, Range<Int>)> {
        stride(from: start, to: end, by: chunkSize).lazy.enumerated().map { sequence, offset in
            (UInt64(sequence) + 1, offset..<offset + Swift.min(chunkSize, end - offset))
        }
    }

    func makeIterator() -> AnyIterator<(sequence: UInt64, payload: Data)> {
        var ranges = Self.ranges(start: file.startIndex, end: file.endIndex, chunkSize: chunkSize).makeIterator()
        return AnyIterator { ranges.next().map { ($0.0, file.subdata(in: $0.1)) } }
    }
}

nonisolated enum RealmServiceUploadDeadline {
    static func run(for timeout: Duration, send: @escaping @Sendable () async throws -> Void) async throws {
        try await withThrowingTaskGroup(of: Void.self) { tasks in
            tasks.addTask { try await send() }
            tasks.addTask {
                try await Task.sleep(for: timeout)
                throw ActrBindings.ActrError.TimedOut
            }
            defer { tasks.cancelAll() }
            _ = try await tasks.next()
        }
    }
}
