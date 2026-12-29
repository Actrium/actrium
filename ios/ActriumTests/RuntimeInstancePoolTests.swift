import XCTest
import UIKit
@testable import Actrium

/// Allocation-rule tests for the in-process RN runtime pool, mirroring the
/// macOS `RendererProcessPool` semantics: canonical system normalization,
/// fingerprint reuse, per-tab binding, and scoped teardown.
final class RuntimeInstancePoolTests: XCTestCase {
    private var pool: RuntimeInstancePool!

    override func setUp() {
        super.setUp()
        pool = RuntimeInstancePool(
            observeMemoryWarnings: false,
            observeApplicationLifecycle: false,
            scheduleWatchdogs: false
        )
    }

    override func tearDown() {
        pool = nil
        super.tearDown()
    }

    // MARK: - canonicalFingerprint

    func testCanonicalFingerprintNormalizesSystemPages() {
        XCTAssertEqual(RuntimeInstancePool.canonicalFingerprint("system.history"), "system.*")
        XCTAssertEqual(RuntimeInstancePool.canonicalFingerprint("system.settings"), "system.*")
        XCTAssertEqual(RuntimeInstancePool.canonicalFingerprint("system.globalSearch"), "system.*")
    }

    func testCanonicalFingerprintKeepsNonSystemFingerprints() {
        XCTAssertEqual(RuntimeInstancePool.canonicalFingerprint("script.abc123"), "script.abc123")
        XCTAssertEqual(RuntimeInstancePool.canonicalFingerprint("contract.ask"), "contract.ask")
        XCTAssertEqual(RuntimeInstancePool.canonicalFingerprint("legacy.host"), "legacy.host")
    }

    // MARK: - Reuse

    func testSameFingerprintReusesInstance() {
        let tabA = UUID()
        let tabB = UUID()

        let first = pool.instance(for: tabA, fingerprint: "script.abc")
        let second = pool.instance(for: tabB, fingerprint: "script.abc")

        XCTAssertTrue(first === second)
        XCTAssertEqual(pool.instanceCount, 1)
        XCTAssertEqual(pool.fingerprint(for: tabA), "script.abc")
        XCTAssertEqual(pool.fingerprint(for: tabB), "script.abc")
    }

    func testSystemPagesShareOneInstance() {
        let history = pool.instance(for: UUID(), fingerprint: "system.history")
        let settings = pool.instance(for: UUID(), fingerprint: "system.settings")

        XCTAssertTrue(history === settings)
        XCTAssertEqual(pool.instanceCount, 1)
        XCTAssertTrue(pool.hasInstance(forCanonical: "system.*"))
    }

    func testDifferentScriptHashesGetDifferentInstances() {
        let first = pool.instance(for: UUID(), fingerprint: "script.aaa")
        let second = pool.instance(for: UUID(), fingerprint: "script.bbb")

        XCTAssertFalse(first === second)
        XCTAssertEqual(pool.instanceCount, 2)
    }

    // MARK: - Rebinding

    func testFingerprintChangeRebindsTabToNewInstance() {
        let tabId = UUID()
        let first = pool.instance(for: tabId, fingerprint: "script.aaa")
        let second = pool.instance(for: tabId, fingerprint: "script.bbb")

        XCTAssertFalse(first === second)
        XCTAssertEqual(pool.fingerprint(for: tabId), "script.bbb")
        XCTAssertEqual(pool.instanceCount, 2)
    }

    // MARK: - destroyTab

    func testDestroyTabOnlyClearsItsOwnBinding() {
        let tabA = UUID()
        let tabB = UUID()
        _ = pool.instance(for: tabA, fingerprint: "script.aaa")
        _ = pool.instance(for: tabB, fingerprint: "script.bbb")

        pool.destroyTab(tabId: tabA)

        XCTAssertNil(pool.fingerprint(for: tabA))
        XCTAssertNil(pool.cachedView(tabId: tabA))
        XCTAssertEqual(pool.fingerprint(for: tabB), "script.bbb")
        // Instances stay alive for their remaining tabs.
        XCTAssertEqual(pool.instanceCount, 2)
    }

    func testDestroyTabOnSharedInstanceKeepsOtherTabs() {
        let tabA = UUID()
        let tabB = UUID()
        _ = pool.instance(for: tabA, fingerprint: "script.shared")
        _ = pool.instance(for: tabB, fingerprint: "script.shared")

        pool.destroyTab(tabId: tabA)

        XCTAssertNil(pool.fingerprint(for: tabA))
        XCTAssertEqual(pool.fingerprint(for: tabB), "script.shared")
        XCTAssertEqual(pool.instanceCount, 1)
    }

    func testDestroyUnknownTabIsNoOp() {
        pool.destroyTab(tabId: UUID())
        XCTAssertEqual(pool.instanceCount, 0)
    }

    func testRestoredTabHandoffKeepsIndependentWindowRootsAndOffsets() {
        let tabId = UUID()
        let windowA = UUID()
        let windowB = UUID()
        var initialConfigs: [[String: Any]] = []
        let createRoot: ([String: Any]) -> UIView = { config in
            initialConfigs.append(config)
            return UIView()
        }
        func config(y: Int) -> [String: Any] {
            ["tab": ["scrollOffsets": ["scroll:main": ["x": 0, "y": y]]]]
        }

        let firstRuntime = pool.instance(for: tabId, windowId: windowA, fingerprint: "script.shared")
        let rootA = firstRuntime.loadContent(
            tabId: tabId,
            windowId: windowA,
            config: config(y: 40),
            rootViewProvider: createRoot
        )
        let secondRuntime = pool.instance(for: tabId, windowId: windowB, fingerprint: "script.shared")
        let rootB = secondRuntime.loadContent(
            tabId: tabId,
            windowId: windowB,
            config: config(y: 360),
            rootViewProvider: createRoot
        )

        XCTAssertTrue(firstRuntime === secondRuntime)
        XCTAssertFalse(rootA === rootB)
        let handoffA = pool.instance(for: tabId, windowId: windowA, fingerprint: "script.shared")
            .loadContent(
                tabId: tabId,
                windowId: windowA,
                config: config(y: 480),
                rootViewProvider: createRoot
            )
        let handoffB = pool.instance(for: tabId, windowId: windowB, fingerprint: "script.shared")
            .loadContent(
                tabId: tabId,
                windowId: windowB,
                config: config(y: 720),
                rootViewProvider: createRoot
            )
        XCTAssertTrue(handoffA === rootA)
        XCTAssertTrue(handoffB === rootB)

        let initialYs = initialConfigs.compactMap { config -> Int? in
            let tab = config["tab"] as? [String: Any]
            let offsets = tab?["scrollOffsets"] as? [String: Any]
            let main = offsets?["scroll:main"] as? [String: Any]
            return main?["y"] as? Int
        }
        XCTAssertEqual(initialYs, [40, 360])

        pool.destroyTab(tabId: tabId, windowId: windowA)
        XCTAssertNil(pool.cachedView(tabId: tabId, windowId: windowA))
        XCTAssertTrue(pool.cachedView(tabId: tabId, windowId: windowB) === rootB)
        XCTAssertNil(pool.fingerprint(for: tabId, windowId: windowA))
        XCTAssertEqual(pool.fingerprint(for: tabId, windowId: windowB), "script.shared")
    }

    func testDestroyWindowReleasesAllItsRootsAndAllowsIdleEviction() {
        let sharedTabId = UUID()
        let closedWindowOnlyTabId = UUID()
        let windowA = UUID()
        let windowB = UUID()
        let rootProvider: ([String: Any]) -> UIView = { _ in UIView() }

        let sharedRuntime = pool.instance(for: sharedTabId, windowId: windowA, fingerprint: "script.shared")
        _ = sharedRuntime.loadContent(
            tabId: sharedTabId, windowId: windowA, config: [:], rootViewProvider: rootProvider
        )
        let closedWindowRuntime = pool.instance(
            for: closedWindowOnlyTabId, windowId: windowA, fingerprint: "script.closed-window"
        )
        _ = closedWindowRuntime.loadContent(
            tabId: closedWindowOnlyTabId, windowId: windowA, config: [:], rootViewProvider: rootProvider
        )
        let secondRuntime = pool.instance(for: sharedTabId, windowId: windowB, fingerprint: "script.shared")
        let rootB = secondRuntime.loadContent(
            tabId: sharedTabId, windowId: windowB, config: [:], rootViewProvider: rootProvider
        )

        pool.destroyWindow(windowId: windowA)

        XCTAssertNil(pool.cachedView(tabId: sharedTabId, windowId: windowA))
        XCTAssertNil(pool.cachedView(tabId: closedWindowOnlyTabId, windowId: windowA))
        XCTAssertNil(pool.fingerprint(for: sharedTabId, windowId: windowA))
        XCTAssertNil(pool.fingerprint(for: closedWindowOnlyTabId, windowId: windowA))
        XCTAssertTrue(pool.cachedView(tabId: sharedTabId, windowId: windowB) === rootB)
        XCTAssertEqual(pool.fingerprint(for: sharedTabId, windowId: windowB), "script.shared")

        pool.evictAllIdleInstances(reason: "test")
        XCTAssertFalse(pool.hasInstance(forCanonical: "script.closed-window"))
        XCTAssertTrue(pool.hasInstance(forCanonical: "script.shared"))

        pool.destroyWindow(windowId: windowB)
        pool.evictAllIdleInstances(reason: "test")
        XCTAssertEqual(pool.instanceCount, 0)
    }

    // MARK: - Instance cap + LRU eviction (phase 3)

    /// Builds an isolated pool with a small cap and no memory-warning hook.
    private func makeCappedPool(_ cap: Int) -> RuntimeInstancePool {
        RuntimeInstancePool(
            maxContentInstances: cap,
            observeMemoryWarnings: false,
            observeApplicationLifecycle: false,
            scheduleWatchdogs: false
        )
    }

    func testCapEvictsLeastRecentlyUsedIdleInstance() {
        let pool = makeCappedPool(2)
        let tabA = UUID()
        let tabB = UUID()
        let tabC = UUID()
        _ = pool.instance(for: tabA, fingerprint: "script.aaa")
        usleep(1000)
        _ = pool.instance(for: tabB, fingerprint: "script.bbb")
        pool.destroyTab(tabId: tabA) // aaa becomes idle
        usleep(1000)

        _ = pool.instance(for: tabC, fingerprint: "script.ccc")

        XCTAssertFalse(pool.hasInstance(forCanonical: "script.aaa"))
        XCTAssertTrue(pool.hasInstance(forCanonical: "script.bbb"))
        XCTAssertTrue(pool.hasInstance(forCanonical: "script.ccc"))
        XCTAssertEqual(pool.instanceCount, 2)
    }

    func testCapEvictsOnlyIdleInstancesNotActiveOnes() {
        let pool = makeCappedPool(2)
        let tabA = UUID()
        let tabB = UUID()
        _ = pool.instance(for: tabA, fingerprint: "script.aaa")
        usleep(1000)
        _ = pool.instance(for: tabB, fingerprint: "script.bbb")
        pool.destroyTab(tabId: tabB) // bbb (newer) becomes idle
        usleep(1000)

        _ = pool.instance(for: UUID(), fingerprint: "script.ccc")

        // The idle instance is reclaimed even though aaa is older.
        XCTAssertTrue(pool.hasInstance(forCanonical: "script.aaa"))
        XCTAssertFalse(pool.hasInstance(forCanonical: "script.bbb"))
        XCTAssertEqual(pool.instanceCount, 2)
    }

    func testReuseRefreshesLRUClock() {
        let pool = makeCappedPool(2)
        let tabA = UUID()
        let tabB = UUID()
        _ = pool.instance(for: tabA, fingerprint: "script.aaa")
        usleep(1000)
        _ = pool.instance(for: tabB, fingerprint: "script.bbb")
        pool.destroyTab(tabId: tabA)
        pool.destroyTab(tabId: tabB)
        usleep(1000)
        // Rebind aaa: bbb is now the least recently used idle instance.
        _ = pool.instance(for: tabA, fingerprint: "script.aaa")
        pool.destroyTab(tabId: tabA)
        usleep(1000)

        _ = pool.instance(for: UUID(), fingerprint: "script.ccc")

        XCTAssertTrue(pool.hasInstance(forCanonical: "script.aaa"))
        XCTAssertFalse(pool.hasInstance(forCanonical: "script.bbb"))
    }

    func testActiveInstancesMayTemporarilyExceedCap() {
        let pool = makeCappedPool(2)
        _ = pool.instance(for: UUID(), fingerprint: "script.aaa")
        _ = pool.instance(for: UUID(), fingerprint: "script.bbb")
        _ = pool.instance(for: UUID(), fingerprint: "script.ccc")

        // Nothing idle to reclaim: active demand wins over the cap.
        XCTAssertEqual(pool.instanceCount, 3)
    }

    func testSystemInstanceIsExemptFromCapAndEviction() {
        let pool = makeCappedPool(1)
        let systemTab = UUID()
        let tabA = UUID()
        _ = pool.instance(for: systemTab, fingerprint: "system.history")
        _ = pool.instance(for: tabA, fingerprint: "script.aaa")
        pool.destroyTab(tabId: tabA)
        pool.evictAllIdleInstances(reason: "test")

        XCTAssertTrue(pool.hasInstance(forCanonical: "system.*"))
        XCTAssertFalse(pool.hasInstance(forCanonical: "script.aaa"))
        XCTAssertEqual(pool.fingerprint(for: systemTab), "system.*")
    }

    func testEvictAllIdleInstancesKeepsActiveOnes() {
        let pool = makeCappedPool(5)
        let activeTab = UUID()
        let idleTab = UUID()
        let secondIdleTab = UUID()
        _ = pool.instance(for: activeTab, fingerprint: "script.active")
        _ = pool.instance(for: idleTab, fingerprint: "script.idle")
        _ = pool.instance(for: secondIdleTab, fingerprint: "script.idle2")
        pool.destroyTab(tabId: idleTab)
        pool.destroyTab(tabId: secondIdleTab)

        pool.evictAllIdleInstances(reason: "test")

        XCTAssertTrue(pool.hasInstance(forCanonical: "script.active"))
        XCTAssertFalse(pool.hasInstance(forCanonical: "script.idle"))
        XCTAssertFalse(pool.hasInstance(forCanonical: "script.idle2"))
        XCTAssertEqual(pool.instanceCount, 1)
    }

    func testLegacyHostIsExemptFromCapAndEviction() {
        let pool = makeCappedPool(1)
        _ = pool.instance(for: RuntimeInstancePool.legacyHostFingerprint)
        let tab = UUID()
        _ = pool.instance(for: tab, fingerprint: "script.aaa")
        pool.destroyTab(tabId: tab)

        pool.evictAllIdleInstances(reason: "test")

        XCTAssertTrue(pool.hasInstance(forCanonical: RuntimeInstancePool.legacyHostFingerprint))
        XCTAssertFalse(pool.hasInstance(forCanonical: "script.aaa"))
    }

    // MARK: - Watchdog (phase 2)

    private func makeWatchdogPool(now: @escaping () -> TimeInterval) -> RuntimeInstancePool {
        RuntimeInstancePool(
            observeMemoryWarnings: false,
            observeApplicationLifecycle: false,
            scheduleWatchdogs: false,
            now: now
        )
    }

    func testWatchdogAllowsTenSecondStartupGracePeriod() {
        let uptime: TimeInterval = 0
        let pool = makeWatchdogPool(now: { uptime })
        let tab = UUID()
        let instance = pool.instance(for: tab, fingerprint: "script.startup")

        pool.checkWatchdogs(now: 9.999)
        XCTAssertTrue(pool.hasInstance(forCanonical: "script.startup"))
        XCTAssertEqual(pool.rebuildGeneration(for: "script.startup"), 0)

        pool.checkWatchdogs(now: 10)
        XCTAssertFalse(pool.hasInstance(forCanonical: "script.startup"))
        XCTAssertTrue(instance.isDestroyed)
        XCTAssertEqual(pool.fingerprint(for: tab), "script.startup")
        XCTAssertEqual(pool.rebuildGeneration(for: "script.startup"), 1)
    }

    func testFirstHeartbeatStartsFiveSecondDeadline() {
        let uptime: TimeInterval = 0
        let pool = makeWatchdogPool(now: { uptime })
        let tab = UUID()
        let instance = pool.instance(for: tab, fingerprint: "script.heartbeat")

        pool.recordHeartbeat(for: "script.heartbeat", instance: instance, at: 1)
        XCTAssertEqual(instance.firstHeartbeatUptime, 1)
        XCTAssertEqual(instance.lastHeartbeatUptime, 1)
        XCTAssertEqual(instance.watchdogDeadlineUptime, 6)

        pool.checkWatchdogs(now: 5.999)
        XCTAssertTrue(pool.hasInstance(forCanonical: "script.heartbeat"))
        pool.checkWatchdogs(now: 6)
        XCTAssertFalse(pool.hasInstance(forCanonical: "script.heartbeat"))
    }

    func testWatchdogKeepsSharedTabMappingsAndIsolatesOtherFingerprints() {
        let uptime: TimeInterval = 0
        let pool = makeWatchdogPool(now: { uptime })
        let sharedA = UUID()
        let sharedB = UUID()
        let otherTab = UUID()
        let shared = pool.instance(for: sharedA, fingerprint: "script.shared")
        XCTAssertTrue(shared === pool.instance(for: sharedB, fingerprint: "script.shared"))
        let other = pool.instance(for: otherTab, fingerprint: "script.other")
        pool.recordHeartbeat(for: "script.other", instance: other, at: 8)

        pool.checkWatchdogs(now: 10)

        XCTAssertFalse(pool.hasInstance(forCanonical: "script.shared"))
        XCTAssertTrue(pool.hasInstance(forCanonical: "script.other"))
        XCTAssertEqual(pool.fingerprint(for: sharedA), "script.shared")
        XCTAssertEqual(pool.fingerprint(for: sharedB), "script.shared")
        XCTAssertEqual(pool.fingerprint(for: otherTab), "script.other")
        XCTAssertEqual(pool.rebuildGeneration(for: "script.shared"), 1)
        XCTAssertEqual(pool.rebuildGeneration(for: "script.other"), 0)
    }

    func testLateHeartbeatFromDestroyedInstanceCannotFeedReplacement() {
        var uptime: TimeInterval = 0
        let pool = makeWatchdogPool(now: { uptime })
        let tab = UUID()
        let old = pool.instance(for: tab, fingerprint: "script.stale")
        pool.recordHeartbeat(for: "script.stale", instance: old, at: 1)
        pool.checkWatchdogs(now: 6)

        uptime = 6
        let replacement = pool.instance(for: tab, fingerprint: "script.stale")
        pool.recordHeartbeat(for: "script.stale", instance: replacement, at: 7)
        pool.recordHeartbeat(for: "script.stale", instance: old, at: 8)

        // The replacement's deadline is 12. If the old callback were accepted,
        // it would instead remain alive until 13.
        pool.checkWatchdogs(now: 12.001)
        XCTAssertFalse(pool.hasInstance(forCanonical: "script.stale"))
        XCTAssertEqual(pool.rebuildGeneration(for: "script.stale"), 2)
    }

    func testTimedOutIdleInstanceIsReclaimedWithoutRebuildGeneration() {
        let uptime: TimeInterval = 0
        let pool = makeWatchdogPool(now: { uptime })
        let tab = UUID()
        _ = pool.instance(for: tab, fingerprint: "script.idle-timeout")
        pool.destroyTab(tabId: tab)

        pool.checkWatchdogs(now: 10)

        XCTAssertFalse(pool.hasInstance(forCanonical: "script.idle-timeout"))
        XCTAssertEqual(pool.rebuildGeneration(for: "script.idle-timeout"), 0)
        XCTAssertNil(pool.fingerprint(for: tab))
    }

    func testSuspendedWatchdogsDoNotExpireInstancesInBackground() {
        var uptime: TimeInterval = 0
        let pool = makeWatchdogPool(now: { uptime })
        let systemTab = UUID()
        let guestTab = UUID()
        let systemInstance = pool.instance(for: systemTab, fingerprint: "system.history")
        let guestInstance = pool.instance(for: guestTab, fingerprint: "script.guest")
        pool.recordHeartbeat(for: "system.*", instance: systemInstance, at: 1)
        pool.recordHeartbeat(for: "script.guest", instance: guestInstance, at: 1)

        pool.suspendWatchdogs()
        XCTAssertTrue(pool.isWatchdogSuspended)

        // Simulate >8.5 minutes in background (Role: Non UI) while RCTTiming pauses JS timers.
        uptime = 520
        pool.checkWatchdogs(now: uptime)

        XCTAssertFalse(systemInstance.isDestroyed)
        XCTAssertFalse(guestInstance.isDestroyed)
        XCTAssertTrue(pool.hasInstance(forCanonical: "system.*"))
        XCTAssertTrue(pool.hasInstance(forCanonical: "script.guest"))
        XCTAssertEqual(pool.rebuildGeneration(for: "system.history"), 0)
        XCTAssertEqual(pool.rebuildGeneration(for: "script.guest"), 0)
    }

    func testResumingWatchdogsRefreshesDeadlinesForStartedAndStartingInstances() {
        var uptime: TimeInterval = 0
        let pool = makeWatchdogPool(now: { uptime })
        let startedTab = UUID()
        let startingTab = UUID()
        let started = pool.instance(for: startedTab, fingerprint: "script.started")
        let starting = pool.instance(for: startingTab, fingerprint: "script.starting")
        pool.recordHeartbeat(for: "script.started", instance: started, at: 2)

        pool.suspendWatchdogs()
        uptime = 500
        pool.resumeWatchdogs(at: uptime)
        XCTAssertFalse(pool.isWatchdogSuspended)
        XCTAssertEqual(started.watchdogDeadlineUptime, 505)
        XCTAssertEqual(starting.watchdogDeadlineUptime, 510)

        pool.checkWatchdogs(now: 504.999)
        XCTAssertTrue(pool.hasInstance(forCanonical: "script.started"))
        XCTAssertTrue(pool.hasInstance(forCanonical: "script.starting"))

        pool.checkWatchdogs(now: 505)
        XCTAssertFalse(pool.hasInstance(forCanonical: "script.started"))
        XCTAssertTrue(pool.hasInstance(forCanonical: "script.starting"))

        pool.checkWatchdogs(now: 510)
        XCTAssertFalse(pool.hasInstance(forCanonical: "script.starting"))
    }

    func testApplicationLifecycleNotificationsSuspendAndResumeWatchdogs() {
        var uptime: TimeInterval = 10
        let pool = RuntimeInstancePool(
            observeMemoryWarnings: false,
            observeApplicationLifecycle: true,
            initiallySuspended: false,
            scheduleWatchdogs: false,
            now: { uptime }
        )
        let tab = UUID()
        let instance = pool.instance(for: tab, fingerprint: "script.lifecycle")
        pool.recordHeartbeat(for: "script.lifecycle", instance: instance, at: 11)

        NotificationCenter.default.post(name: UIApplication.willResignActiveNotification, object: nil)
        XCTAssertTrue(pool.isWatchdogSuspended)

        uptime = 100
        pool.checkWatchdogs(now: uptime)
        XCTAssertFalse(instance.isDestroyed)

        NotificationCenter.default.post(name: UIApplication.didBecomeActiveNotification, object: nil)
        XCTAssertFalse(pool.isWatchdogSuspended)
        XCTAssertEqual(instance.watchdogDeadlineUptime, 105)
    }
}
