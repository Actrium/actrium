import ActriumIPC
import Foundation

nonisolated struct RealmAssurance: Sendable {
    private struct Payload: Decodable {
        let application: RealmDiscoveryApplicationHealth
        let rows: [RealmDiscoveryActrHealth]
    }

    let application: RealmDiscoveryApplicationHealth
    private let endpoints: [RealmDiscoveryActrHealth]

    init(json: String, front: String, service: String) throws {
        let payload = try JSONDecoder().decode(Payload.self, from: Data(json.utf8))
        application = payload.application
        endpoints = payload.rows.filter { $0.actrId == front || $0.actrId == service }
    }

    init(unavailable code: String) {
        application = RealmDiscoveryApplicationHealth(unavailableCode: code)
        endpoints = []
    }

    func nextExpiry(after now: UInt64) -> UInt64? {
        endpoints.compactMap(\.validUntilMs).filter { $0 > now }.min()
    }

    func state(at now: UInt64) -> TabSecurityState {
        let statuses = endpoints.compactMap { row -> String? in
            guard row.stateDigestHex?.isEmpty == false, let expiry = row.validUntilMs, expiry > now else { return nil }
            return row.status
        }
        if statuses.contains("UNCONTROLLED") { return .danger }
        guard statuses.count == 2, statuses.allSatisfy({ $0 == "CONTROLLED" || $0 == "PRECHECK_CONTROLLED" })
        else { return .unknown }
        return statuses.contains("PRECHECK_CONTROLLED") ? .fair : .trusted
    }
}

/// Poll only the active Front and Service for the tab badge.
@MainActor
final class RealmAssuranceMonitor {
    private let badge: (TabSecurityState) -> Void
    private let query: () async throws -> RealmAssurance
    private var round: Task<Void, Never>?
    private var poll: Task<Void, Never>?
    private var expiry: Task<Void, Never>?
    private var initialConnection: Task<Void, Never>?
    private var connectionEvents: Task<Void, Never>?
    private var stopped = false

    init(
        query: @escaping () async throws -> RealmAssurance,
        badge: @escaping (TabSecurityState) -> Void
    ) {
        self.badge = badge
        self.query = query
    }

    /// Only bootstrap the first connection. The binding owns subsequent recovery and handoffs.
    func startConnection(
        retryDelay: Duration = .seconds(10), connect: @escaping () async throws -> Void
    ) {
        guard !stopped, initialConnection == nil else { return }
        initialConnection = Task {
            while !Task.isCancelled {
                do {
                    try await connect()
                    return
                } catch is CancellationError {
                    return
                } catch {
                    guard !Task.isCancelled else { return }
                    AppLogger.reactNative.warning("Service startup for ACTR assurance failed: \(error.localizedDescription)")
                    do { try await Task.sleep(for: retryDelay) } catch { return }
                }
            }
        }
    }

    func observe(_ changes: AsyncStream<Bool>) {
        connectionEvents = Task { [weak self] in
            for await connected in changes {
                guard let self, !Task.isCancelled else { return }
                self.initialConnection?.cancel()
                self.invalidate()
                if connected { self.refresh() }
            }
        }
    }

    func resume() {
        if poll != nil { refresh() }
    }

    func refresh() {
        guard !stopped, round == nil else { return }
        poll?.cancel()
        round = Task { [weak self, query] in
            let start = ContinuousClock.now
            let result: RealmAssurance?
            do {
                try Task.checkCancellation()
                result = try await query()
            } catch {
                guard !Task.isCancelled else { return }
                AppLogger.reactNative.warning("ACTR badge assurance query failed: \(error.localizedDescription)")
                result = nil
            }
            guard !Task.isCancelled else { return }
            self?.publish(result, started: start)
        }
    }

    private func publish(_ result: RealmAssurance?, started: ContinuousClock.Instant) {
        round = nil
        if let result {
            updateBadge(result)
            guard result.application.unavailableCode != "VERIFIER_NOT_CONFIGURED" else { return }
        } else {
            expiry?.cancel()
            badge(.unknown)
        }
        poll = Task { [weak self] in
            do { try await Task.sleep(until: started + .seconds(10), clock: .continuous) } catch { return }
            self?.refresh()
        }
    }

    private func updateBadge(_ result: RealmAssurance) {
        expiry?.cancel()
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        badge(result.state(at: now))
        guard let next = result.nextExpiry(after: now) else { return }
        expiry = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(next - now)) } catch { return }
            self?.updateBadge(result)
        }
    }

    private func invalidate() {
        round?.cancel()
        round = nil
        poll?.cancel()
        poll = nil
        expiry?.cancel()
        badge(.unknown)
    }

    func stop() {
        stopped = true
        initialConnection?.cancel()
        connectionEvents?.cancel()
        invalidate()
    }
}
