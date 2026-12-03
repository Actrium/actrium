nonisolated enum RealmServiceReplySelection {
    /// A reply registration and any call on its tab must use the same Service.
    /// A discovery that was already in flight must also honor a newer pin.
    static func resolve<Connection: Sendable>(
        isolation: isolated (any Actor)? = #isolation,
        pinned: () -> Connection?,
        discover: () async throws -> Connection
    ) async throws -> Connection {
        if let connection = pinned() { return connection }
        do {
            let candidate = try await discover()
            return pinned() ?? candidate
        } catch {
            if let connection = pinned() { return connection }
            throw error
        }
    }

    static func isPeerMissing<Peer: Equatable>(_ target: Peer, candidates: [Peer], limit: Int) -> Bool {
        candidates.count < limit && !candidates.contains(target)
    }

    static func waitForPeerLoss(
        isolation: isolated (any Actor)? = #isolation,
        waitForCheck: () async throws -> Void,
        isPeerMissing: () async throws -> Bool,
        onDiscoveryError: (Error) -> Void
    ) async -> Bool {
        var previousProbeMissed = false
        while !Task.isCancelled {
            do {
                try await waitForCheck()
            } catch {
                return false
            }
            guard !Task.isCancelled else { return false }
            do {
                let missing = try await isPeerMissing()
                // A transient signaling disconnect can remove an otherwise
                // healthy Service from one discovery result.
                if missing && previousProbeMissed { return !Task.isCancelled }
                previousProbeMissed = missing
            } catch {
                guard !Task.isCancelled else { return false }
                previousProbeMissed = false
                onDiscoveryError(error)
            }
        }
        return false
    }
}
