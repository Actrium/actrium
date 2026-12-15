import ActriumIPC
import Foundation

extension RendererProcessPool {
    // MARK: - Allocation

    func allocateRenderer(for tabId: UUID, fingerprint: String) throws -> String {
        // SwiftUI may have queued this allocation for a tab that has since lost focus.
        guard !isTabUnloaded(tabId) || isTabFocused(tabId) else { throw RendererProcessPoolError.tabUnloaded }
        if let currentId = tabWorkerMap[tabId],
           let current = workers[currentId] {
            if Self.canShareRenderer(currentFingerprint: current.fingerprint, requestedFingerprint: fingerprint) {
                return currentId
            }
            releaseRenderer(for: tabId)
        }

        let canonical = Self.canonicalFingerprint(fingerprint)
        if let existingId = fingerprintWorkerMap[canonical],
           let worker = workers[existingId] {
            bind(tabId: tabId, to: worker)
            return worker.id
        }

        let worker: Worker
        if let prewarmed = workers.values.first(where: {
            $0.fingerprint == nil && $0.tabs.isEmpty && !$0.isTerminating
        }) {
            worker = prewarmed
            worker.fingerprint = canonical
        } else {
            switch admission(for: fingerprint) {
            case .reclaim(let victim): reclaim(victim)
            case .exhausted: throw RendererProcessPoolError.poolExhausted(runningApps: getRunningFingerprints())
            case .launch: break
            }
            worker = try launchWorker(fingerprint: canonical)
        }

        if fingerprint.hasPrefix(Self.systemFingerprintPrefix) { systemWorkerId = worker.id }
        fingerprintWorkerMap[canonical] = worker.id
        bind(tabId: tabId, to: worker)
        ensureOnePrewarmedRenderer()
        return worker.id
    }

    func isTabUnloaded(_ tabId: UUID) -> Bool { unloadedTabs.contains(tabId) }

    func releaseRenderer(for tabId: UUID) {
        unloadedTabs.remove(tabId)
        invalidateTabOperations(tabId)
        guard let workerId = tabWorkerMap.removeValue(forKey: tabId),
              let worker = workers[workerId] else {
            return
        }

        worker.connection.destroyTab(tabId.uuidString)
        worker.tabs.remove(tabId)
        worker.nativeActivities.removeValue(forKey: tabId)
        worker.reloadStates.removeValue(forKey: tabId)
        worker.surfaces.removeValue(forKey: tabId)
        worker.lastUsedAt = Date()
        publishSnapshot()

        // System applications deliberately keep their shared renderer. Ordinary
        // renderers retain the fingerprint for fast same-app reuse and are the
        // first eviction candidates when another fingerprint needs capacity.
        if worker.tabs.isEmpty {
            ensureOnePrewarmedRenderer()
        }
    }

    func rendererIdentifier(for tabId: UUID) -> String? {
        tabWorkerMap[tabId]
    }

    func isRendererReady(identifier: String) -> Bool {
        workers[identifier]?.isReady == true
    }

    // MARK: - Startup and diagnostics

    @discardableResult
    func verifyRendererHelper() -> Bool {
        let url = rendererExecutableURL
        var isDirectory: ObjCBool = false
        let exists = FileManager.default.fileExists(
            atPath: url.path,
            isDirectory: &isDirectory
        )
        if !exists || isDirectory.boolValue {
            NSLog("ActriumRenderer helper missing: %@", url.path)
            return false
        }
        return FileManager.default.isExecutableFile(atPath: url.path)
    }

    func prewarmInitialRenderersAsync() async {
        guard pressure == .normal, verifyRendererHelper() else { return }
        if systemWorkerId == nil {
            do {
                let worker = try launchWorker(
                    fingerprint: Self.systemFingerprintPrefix + "*"
                )
                systemWorkerId = worker.id
                fingerprintWorkerMap[Self.systemFingerprintPrefix + "*"] = worker.id
            } catch {
                NSLog("Failed to prewarm system Renderer: %@", error.localizedDescription)
            }
        }
        ensureOnePrewarmedRenderer()
    }

    func getPoolStatus() -> String {
        let entries = workers.values
            .sorted { $0.id < $1.id }
            .map {
                let fingerprint = $0.fingerprint ?? "prewarm"
                return "[\($0.id.suffix(8)): \(fingerprint.prefix(12)) tabs=\($0.tabs.count) ready=\($0.isReady)]"
            }
            .joined(separator: " ")
        return "Renderer pool \(ordinaryWorkerCount)/\(residencyPolicy.ordinaryLimit) ordinary: \(entries)"
    }

    func getRunningFingerprints() -> [String] {
        workers.values.compactMap(\.fingerprint).sorted()
    }

    func ensureOnePrewarmedRenderer() {
        guard pressure == .normal, ordinaryWorkerCount < RendererResidencyPolicy.baseline,
              !workers.values.contains(where: {
                  $0.fingerprint == nil && $0.tabs.isEmpty && !$0.isTerminating
              }) else {
            return
        }

        do {
            _ = try launchWorker(fingerprint: nil)
        } catch {
            NSLog("Failed to prewarm Renderer: %@", error.localizedDescription)
            schedulePrewarmRetry()
        }
    }

    /// A broken Helper must not turn into a tight spawn/exit loop. Successful
    /// renderer_ready handshakes reset this backoff.
    func schedulePrewarmRetry() {
        guard pressure == .normal else { return }
        prewarmRetryWorkItem?.cancel()
        consecutivePrewarmFailures += 1
        let exponent = min(consecutivePrewarmFailures - 1, 5)
        let delay = min(30.0, pow(2.0, Double(exponent)))

        let workItem = DispatchWorkItem { [weak self] in
            guard let self else { return }
            self.prewarmRetryWorkItem = nil
            self.ensureOnePrewarmedRenderer()
        }
        prewarmRetryWorkItem = workItem
        DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: workItem)
        NSLog(
            "Renderer prewarm retry scheduled in %.0f seconds (failure %d)",
            delay,
            consecutivePrewarmFailures
        )
    }

    private var ordinaryWorkerCount: Int {
        workers.count - (systemWorkerId == nil ? 0 : 1)
    }

    private enum Admission {
        case launch
        case reclaim(Worker)
        case exhausted
    }

    func canAllocate(fingerprint: String) -> Bool {
        if fingerprintWorkerMap[Self.canonicalFingerprint(fingerprint)] != nil { return true }
        if case .exhausted = admission(for: fingerprint) { return false }
        return true
    }

    private func admission(for fingerprint: String) -> Admission {
        guard !fingerprint.hasPrefix(Self.systemFingerprintPrefix) else { return .launch }
        let ordinary = workers.values.filter { !$0.isTerminating && $0.id != systemWorkerId }
        if let idle = ordinary.filter({ $0.tabs.isEmpty }).min(by: { $0.lastUsedAt < $1.lastUsedAt }) {
            return .reclaim(idle)
        }
        if residencyPolicy.canGrow(ordinaryCount: ordinaryWorkerCount, pressure: pressure) { return .launch }
        let ranked = ordinary.compactMap { worker -> (Worker, Date)? in
            guard let lastUse = RendererResidencyPolicy.lastUse(of: worker.tabs, lookup: { tabId in
                guard worker.reloadStates[tabId] == .finished, !hasOutstandingWork(for: tabId, in: worker) else { return nil }
                return reloadableBackgroundTabLastUse?(tabId)
            }) else { return nil }
            return (worker, lastUse)
        }
        guard let (victim, _) = ranked.min(by: { $0.1 < $1.1 }) else {
            return .exhausted
        }
        return .reclaim(victim)
    }

    private func reclaim(_ worker: Worker) {
        let affected = worker.tabs
        unloadedTabs.formUnion(affected)
        for tab in affected {
            tabWorkerMap.removeValue(forKey: tab)
            invalidateTabOperations(tab)
        }
        if let fingerprint = worker.fingerprint { fingerprintWorkerMap.removeValue(forKey: fingerprint) }
        workers.removeValue(forKey: worker.id)
        runningProcessCount = workers.count
        terminate(worker, reason: "Reclaimed Renderer capacity")
        worker.connection.stop()
        for tab in affected {
            NotificationCenter.default.post(name: .rendererProcessUnloaded, object: nil, userInfo: ["tabId": tab])
        }
    }

    func setupMemoryPressureHandling() {
        let source = DispatchSource.makeMemoryPressureSource(eventMask: [.normal, .warning, .critical], queue: .main)
        source.setEventHandler { [weak self, weak source] in
            guard let self, let source else { return }
            // Dispatch can coalesce transitions. Prefer the current system level.
            guard let level = RendererResidencyPolicy.Pressure.current()
                    ?? RendererResidencyPolicy.Pressure(events: source.data) else { return }
            pressure = level
            if pressure == .normal {
                ensureOnePrewarmedRenderer()
            } else {
                prewarmRetryWorkItem?.cancel()
                for idle in workers.values.filter({ $0.id != self.systemWorkerId && $0.tabs.isEmpty }) {
                    reclaim(idle)
                }
            }
        }
        source.resume()
        memoryPressureSource = source
        pressure = RendererResidencyPolicy.Pressure.current() ?? .warning
    }
}
