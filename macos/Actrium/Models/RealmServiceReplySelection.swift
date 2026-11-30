nonisolated enum RealmServiceReplySelection {
    /// A reply registration and any call on its tab must use the same Service.
    /// A discovery that was already in flight must also honor a newer pin.
    static func resolve<Connection: Sendable>(
        isolation: isolated (any Actor)? = #isolation,
        pinned: () -> Connection?,
        discover: () async throws -> Connection
    ) async throws -> Connection {
        if let connection = pinned() { return connection }
        let candidate = try await discover()
        return pinned() ?? candidate
    }

    static func waitForPeerLoss(
        isolation: isolated (any Actor)? = #isolation,
        waitForCheck: () async throws -> Void,
        isPeerMissing: () async throws -> Bool,
        onDiscoveryError: (Error) -> Void
    ) async -> Bool {
        while !Task.isCancelled {
            do {
                try await waitForCheck()
            } catch {
                return false
            }
            guard !Task.isCancelled else { return false }
            do {
                if try await isPeerMissing() { return !Task.isCancelled }
            } catch {
                guard !Task.isCancelled else { return false }
                onDiscoveryError(error)
            }
        }
        return false
    }
}
