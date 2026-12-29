import ActriumIPC
import Foundation

nonisolated struct RealmAssurance: Sendable {
    private struct Payload: Decodable {
        let application: RealmDiscoveryApplicationHealth
        let rows: [RealmDiscoveryActrHealth]
    }

    let application: RealmDiscoveryApplicationHealth
    let rows: [RealmDiscoveryActrHealth]
    let discovery: RealmServiceBinding.DiscoveryResult?
    private let endpoints: [RealmDiscoveryActrHealth]
    private let complete: Bool

    static func reachable(_ frontType: String, _ edges: [[String]]) -> Set<String> {
        let targets = Dictionary(grouping: edges, by: { $0[0] })
        var pending = [frontType.components(separatedBy: "@")[0]]
        var active = Set<String>()
        while let type = pending.popLast() {
            guard active.insert(type).inserted else { continue }
            for edge in targets[type] ?? [] { pending.append(edge[1]) }
        }
        return active
    }

    /// All confirmed instances get a verdict, even when their package is inactive.
    static func query(
        _ discovery: RealmServiceBinding.DiscoveryResult,
        fetch: (String, String, [String]) async throws -> (json: String?, unavailableCode: String?)
    ) async throws -> RealmAssurance {
        let graph = discovery.snapshot
        guard let peers = graph.connection else { throw RealmDiscoveryConnectionChanged() }
        let ids = Set(graph.instances.flatMap(\.actrIds)).subtracting([peers.frontId, peers.serviceId])
        try discovery.validate()
        let response = try await fetch(peers.frontId, peers.serviceId, ids.sorted())
        try discovery.validate()
        guard let json = response.json else {
            return RealmAssurance(unavailable: response.unavailableCode ?? "ASSURANCE_INVALID", discovery: discovery)
        }
        return try RealmAssurance(json: json, discovery: discovery)
    }

    func review(for scope: RealmDiscoveryAssuranceScope) -> RealmDiscoveryAssuranceReview {
        RealmDiscoveryAssuranceReview(
            source: scope, reviewId: scope.discoveryId, application: application,
            rows: rows, instances: discovery?.snapshot.instances
        )
    }

    /// Use the same package lookups as Discovery, including other Fronts.
    /// A shared type cannot prove which package reference an instance belongs to.
    init(json: String, discovery: RealmServiceBinding.DiscoveryResult) throws {
        let graph = discovery.snapshot
        guard let peers = graph.connection,
              let front = graph.packages.first(where: { $0.reference == graph.frontPackage })
        else { throw RealmDiscoveryConnectionChanged() }
        let reachable = graph.activeEdges.map { Self.reachable(front.actrType, $0) }
        let connected: Set = [peers.frontId, peers.serviceId]
        var active = Set<String>()
        var complete = true
        for package in graph.packages {
            let type = package.actrType
            if let reachable, !reachable.contains(type.components(separatedBy: "@")[0]) { continue }
            var ids = Set<String>()
            if package.reference == graph.frontPackage { ids.insert(peers.frontId) }
            if package.reference == graph.primaryPackage { ids.insert(peers.serviceId) }
            let lookup = graph.instances.first { $0.actrType == type }
            let candidates = Set(lookup?.actrIds ?? []).subtracting(connected)
            if !candidates.isEmpty && graph.packages.contains(where: { $0.actrType == type && $0.reference != package.reference }) {
                complete = false
            } else {
                ids.formUnion(candidates)
            }
            if ids.isEmpty || lookup?.limitReached != false || lookup?.errorMessage != nil { complete = false }
            active.formUnion(ids)
        }
        self.discovery = discovery
        let payload = try JSONDecoder().decode(Payload.self, from: Data(json.utf8))
        application = payload.application
        rows = payload.rows
        endpoints = payload.rows.filter { row in
            guard active.contains(row.actrId) else { return false }
            if connected.contains(row.actrId) { return true }
            return !row.findings.contains { $0.code == "UNVERIFIED_PACKAGE_ARTIFACT" || $0.code == "NATIVE_RUNTIME" }
        }
        self.complete = complete && !active.isEmpty && active.isSubset(of: endpoints.map(\.actrId))
    }

    init(unavailable code: String, discovery: RealmServiceBinding.DiscoveryResult? = nil) {
        self.discovery = discovery
        application = RealmDiscoveryApplicationHealth(unavailableCode: code)
        rows = []
        endpoints = []
        complete = false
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
        guard complete, statuses.count == endpoints.count, statuses.allSatisfy({ $0 == "CONTROLLED" || $0 == "PRECHECK_CONTROLLED" })
        else { return .unknown }
        return statuses.contains("PRECHECK_CONTROLLED") ? .fair : .trusted
    }
}

/// The source tab owns the graph and its most recent verified rows.
@MainActor
final class RealmAssuranceMonitor {
    private let badge: (TabSecurityState) -> Void
    private let query: (RealmServiceBinding.DiscoveryResult?) async throws -> RealmAssurance
    private let didUpdate: (RealmAssurance) -> Void
    private(set) var latest: RealmAssurance?
    private var round: Task<Void, Never>?
    private var poll: Task<Void, Never>?
    private var expiry: Task<Void, Never>?
    private var initialConnection: Task<Void, Never>?
    private var connectionEvents: Task<Void, Never>?
    private var stopped = false

    init(
        query: @escaping (RealmServiceBinding.DiscoveryResult?) async throws -> RealmAssurance,
        didUpdate: @escaping (RealmAssurance) -> Void = { _ in },
        badge: @escaping (TabSecurityState) -> Void
    ) {
        self.didUpdate = didUpdate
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

    func topologyChanged() {
        invalidate()
        refresh()
    }

    func resume() {
        if poll != nil { refresh() }
    }

    /// A reader may join startup without starting or cancelling a round.
    func current() async -> RealmAssurance? {
        if latest == nil, round == nil { await initialConnection?.value }
        if latest == nil { await round?.value }
        return latest
    }

    func refresh() {
        guard !stopped, round == nil else { return }
        poll?.cancel()
        round = Task { [weak self, query, discovery = latest?.discovery] in
            let start = ContinuousClock.now
            let result: RealmAssurance?
            do {
                try Task.checkCancellation()
                result = try await query(discovery)
            } catch is RealmDiscoveryConnectionChanged {
                result = nil
            } catch {
                guard !Task.isCancelled else { return }
                AppLogger.reactNative.warning("ACTR badge assurance query failed: \(error.localizedDescription)")
                result = discovery.map { RealmAssurance(unavailable: "ASSURANCE_INVALID", discovery: $0) }
            }
            guard !Task.isCancelled else { return }
            self?.publish(result, started: start)
        }
    }

    private func publish(_ result: RealmAssurance?, started: ContinuousClock.Instant) {
        round = nil
        latest = result
        if let result {
            updateBadge(result)
            didUpdate(result)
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
        latest = nil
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
