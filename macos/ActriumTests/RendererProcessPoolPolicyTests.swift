import ActriumCore
import ActriumIPC
import AppKit
import Darwin
import Foundation
import Testing
@testable import Actrium

struct RendererProcessPoolPolicyTests {
    @Test func systemApplicationsShareOneCanonicalRenderer() {
        #expect(
            RendererProcessPool.canonicalFingerprint("system.history")
                == "system.*"
        )
        #expect(
            RendererProcessPool.canShareRenderer(
                currentFingerprint: "system.*",
                requestedFingerprint: "system.bookmarks"
            )
        )
    }

    @Test func ordinaryApplicationsOnlyShareExactFingerprint() {
        #expect(
            RendererProcessPool.canShareRenderer(
                currentFingerprint: "actr.sha256:a",
                requestedFingerprint: "actr.sha256:a"
            )
        )
        #expect(
            !RendererProcessPool.canShareRenderer(
                currentFingerprint: "actr.sha256:a",
                requestedFingerprint: "actr.sha256:b"
            )
        )
        #expect(
            !RendererProcessPool.canShareRenderer(
                currentFingerprint: nil,
                requestedFingerprint: "actr.sha256:a"
            )
        )
    }

    @Test func navigationAcrossIdentityClassesRequiresAnotherRenderer() {
        #expect(
            !RendererProcessPool.canShareRenderer(
                currentFingerprint: "system.*",
                requestedFingerprint: "actr.sha256:a"
            )
        )
        #expect(
            !RendererProcessPool.canShareRenderer(
                currentFingerprint: "actr.sha256:a",
                requestedFingerprint: "system.history"
            )
        )
    }

    @Test func snapshotMapsTabsToOneSharedWorker() {
        let firstTab = UUID()
        let secondTab = UUID()
        let shared = RendererProcessSnapshot(
            id: "renderer-shared",
            pid: 42,
            fingerprint: "actr.sha256:a",
            tabIDs: [firstTab, secondTab],
            state: .ready
        )
        let snapshot = RendererProcessPoolSnapshot(processes: [shared])

        #expect(snapshot.processes.count == 1)
        #expect(snapshot.process(for: firstTab) == shared)
        #expect(snapshot.process(for: secondTab) == shared)
        #expect(snapshot.state(for: firstTab) == .ready)
        #expect(snapshot.process(for: UUID()) == nil)
        #expect(snapshot.state(for: UUID()) == nil)
    }

    @Test func snapshotPreservesStartingAndTerminatingStates() {
        let startingTab = UUID()
        let terminatingTab = UUID()
        let snapshot = RendererProcessPoolSnapshot(processes: [
            RendererProcessSnapshot(
                id: "renderer-starting",
                pid: 41,
                fingerprint: nil,
                tabIDs: [startingTab],
                state: .starting
            ),
            RendererProcessSnapshot(
                id: "renderer-terminating",
                pid: 42,
                fingerprint: "actr.sha256:a",
                tabIDs: [terminatingTab],
                state: .terminating
            ),
        ])

        #expect(snapshot.state(for: startingTab) == .starting)
        #expect(snapshot.state(for: terminatingTab) == .terminating)
        #expect(snapshot.process(for: terminatingTab)?.tabIDs == [terminatingTab])
    }

    @Test func rendererOperationReachesAFreshTabWithNoStoredEpoch() {
        // A first event subscription uses this check. A fresh tab's missing
        // entry is epoch zero, not a mismatch.
        #expect(
            RendererProcessPool.rendererEpochIsCurrent(
                capturedEpoch: 0,
                currentEpoch: nil
            )
        )
        #expect(
            RendererProcessPool.rendererEpochIsCurrent(
                capturedEpoch: 0,
                currentEpoch: 0
            )
        )
    }

    @Test func rendererOperationIsRejectedAfterReplacement() {
        #expect(
            !RendererProcessPool.rendererEpochIsCurrent(
                capturedEpoch: 0,
                currentEpoch: 1
            )
        )
        #expect(
            RendererProcessPool.rendererEpochIsCurrent(
                capturedEpoch: 2,
                currentEpoch: 2
            )
        )
        #expect(
            !RendererProcessPool.rendererEpochIsCurrent(
                capturedEpoch: 2,
                currentEpoch: 3
            )
        )
    }

    @Test func lateTitleFromReplacedContentIsRejected() {
        // Same tab, same worker still owns it, but the renderer generation
        // advanced after the content changed: the queued title must not apply.
        #expect(
            RendererProcessPool.acceptsTabRendererMessage(
                senderOwnsTab: true,
                capturedEpoch: 0,
                currentEpoch: nil
            )
        )
        #expect(
            !RendererProcessPool.acceptsTabRendererMessage(
                senderOwnsTab: true,
                capturedEpoch: 0,
                currentEpoch: 1
            )
        )
        // The worker no longer owns the tab (tab moved to another renderer).
        #expect(
            !RendererProcessPool.acceptsTabRendererMessage(
                senderOwnsTab: false,
                capturedEpoch: 0,
                currentEpoch: 0
            )
        )
        #expect(
            RendererProcessPool.acceptsTabRendererMessage(
                senderOwnsTab: true,
                capturedEpoch: 1,
                currentEpoch: 1
            )
        )
    }

    @Test @MainActor func lateTitleFromPreviousSameWorkerReloadIsRejected() {
        let tabId = UUID()
        let viewModel = BrowserViewModel(saveBrowserSession: { _, _ in })
        // Reuse the same tab and renderer ownership; only the content reloadKey
        // advances, as it does when reloadCurrentTab keeps the same worker.
        viewModel.tabs = [Tab(title: "Replacement", id: tabId, reloadNonce: 1)]

        NotificationCenter.default.post(
            name: .tabTitleChanged,
            object: nil,
            userInfo: ["tabId": tabId, "title": "Stale", "reloadKey": 0]
        )
        #expect(viewModel.tabs[0].title == "Replacement")

        NotificationCenter.default.post(
            name: .tabTitleChanged,
            object: nil,
            userInfo: ["tabId": tabId, "title": "Current", "reloadKey": 1]
        )
        #expect(viewModel.tabs[0].title == "Current")
    }

    @Test @MainActor func lateTitleFromPreviousInPlaceNavigationIsRejected() {
        let tabId = UUID()
        let viewModel = BrowserViewModel(saveBrowserSession: { _, _ in })
        viewModel.tabs = [Tab(title: "Package", id: tabId)]
        viewModel.currentTabId = tabId

        viewModel.navigateCurrentTab(to: "https://example.com")
        #expect(viewModel.tabs[0].reloadNonce == 1)

        NotificationCenter.default.post(
            name: .tabTitleChanged,
            object: nil,
            userInfo: ["tabId": tabId, "title": "Stale", "reloadKey": 0]
        )
        #expect(viewModel.tabs[0].title == "example.com")
    }

    @Test func colorSchemeMapsAquaAndDarkAquaAppearances() {
        #expect(RendererProcessPool.colorScheme(for: NSAppearance(named: .darkAqua)) == "dark")
        #expect(RendererProcessPool.colorScheme(for: NSAppearance(named: .aqua)) == "light")
        #expect(RendererProcessPool.colorScheme(for: nil) == "light")
    }

    @Test @MainActor func syncAppearanceForwardsSchemeChangesOnlyToReadyWorkers() async throws {
        var fds: [Int32] = [-1, -1]
        #expect(Darwin.socketpair(AF_UNIX, SOCK_STREAM, 0, &fds) == 0)
        let hostConnection = IPCConnection(tabId: "renderer-appearance-test", connectedSocket: fds[0])
        let helperConnection = IPCHelperConnection(tabId: "renderer-appearance-test", connectedSocket: fds[1])
        defer {
            helperConnection.disconnect()
            hostConnection.stop()
        }

        var receivedEvents: [(name: String, json: String)] = []
        helperConnection.onHostEvent = { name, json, _ in
            receivedEvents.append((name, json))
        }
        try hostConnection.start()
        try helperConnection.connect()

        let pool = RendererProcessPool(localStorage: RendererLocalStorage(database: GuestLocalStorage(path: ":memory:")))
        let worker = RendererProcessPool.Worker(
            id: "renderer-appearance-test",
            fingerprint: nil,
            connection: hostConnection,
            process: Process(),
            appliedColorScheme: "light"
        )
        pool.workers[worker.id] = worker

        // Starting worker is skipped until it becomes ready.
        #expect(!pool.syncAppearance(to: worker, scheme: "dark"))
        #expect(worker.appliedColorScheme == "light")

        worker.isReady = true
        #expect(pool.syncAppearance(to: worker, scheme: "dark"))
        #expect(worker.appliedColorScheme == "dark")
        // Duplicate sync for the same scheme is suppressed.
        #expect(!pool.syncAppearance(to: worker, scheme: "dark"))

        let deadline = Date().addingTimeInterval(2)
        while receivedEvents.isEmpty && Date() < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(receivedEvents.count == 1)
        #expect(receivedEvents.first?.name == RendererProcessPool.hostAppearanceChangedEvent)
        #expect(receivedEvents.first?.json == "dark")
    }
}
