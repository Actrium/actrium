enum RealmServiceReplySelection {
    /// A reply registration and any call on its tab must use the same Service.
    /// A discovery that was already in flight must also honor a newer pin.
    nonisolated static func resolve<Connection: Sendable>(
        isolation: isolated (any Actor)? = #isolation,
        pinned: () -> Connection?,
        discover: () async throws -> Connection
    ) async throws -> Connection {
        if let connection = pinned() { return connection }
        let candidate = try await discover()
        return pinned() ?? candidate
    }
}
