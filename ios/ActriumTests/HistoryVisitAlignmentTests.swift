import CryptoKit
import XCTest
@testable import Actrium

@MainActor
final class HistoryVisitAlignmentTests: XCTestCase {
    func testLocalACTRImportRecordsOneVisitWithFinalPackageURL() throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("history-visit-\(UUID().uuidString)", isDirectory: true)
        let packageDir = root.appendingPathComponent("HistoryGuest.actr", isDirectory: true)
        try FileManager.default.createDirectory(
            at: packageDir.appendingPathComponent("workload", isDirectory: true),
            withIntermediateDirectories: true
        )
        defer { try? FileManager.default.removeItem(at: root) }

        let guestSource = "globalThis.historyVisitFixture = true;\n"
        let guestData = Data(guestSource.utf8)
        let capabilitiesData = Data("""
            {"schemaVersion":1,"guestEntry":"workload/guest.js","keelApi":"1.0","imports":[],"hostModules":{}}
            """.utf8)
        try guestData.write(to: packageDir.appendingPathComponent("workload/guest.js"))
        try capabilitiesData.write(to: packageDir.appendingPathComponent("workload/capabilities.json"))

        let manifest = """
            format = "actr-package/2"

            [actr]
            publisher = "dev"
            name = "history-front"
            version = "1.0.0"

            [workload]
            profile = "keel.guest/1"
            entry = "workload/guest.js"

            [workload.keel]
            runtime = "js"
            guest-api = "keel.guest/1"
            capabilities = "workload/capabilities.json"

            [host]
            profile = "actr.host/1"
            api = "^1"
            required-capabilities = []

            [signature]
            algorithm = "ed25519"
            key-id = "actr-pub-0000000000000000"

            [[files]]
            path = "workload/guest.js"
            role = "workload"
            media-type = "text/javascript"
            size = \(guestData.count)
            sha256 = "\(sha256Hex(guestData))"

            [[files]]
            path = "workload/capabilities.json"
            role = "profile"
            media-type = "application/json"
            size = \(capabilitiesData.count)
            sha256 = "\(sha256Hex(capabilitiesData))"
            """
        try manifest.write(
            to: packageDir.appendingPathComponent("manifest.toml"),
            atomically: true,
            encoding: .utf8
        )

        var visits: [Tab] = []
        let visitRecorded = expectation(description: "Local directory visit recorded")
        let viewModel = BrowserViewModel(historyVisitRecorder: {
            visits.append($0)
            visitRecorded.fulfill()
        })
        XCTAssertEqual(
            viewModel.openHistoryEntry(packageDir),
            .localDirectory(packageDir.standardizedFileURL)
        )
        wait(for: [visitRecorded], timeout: 5)

        XCTAssertEqual(visits.count, 1)
        let visit = try XCTUnwrap(visits.first)
        XCTAssertEqual(visit.title, "history-front")
        XCTAssertEqual(visit.unifiedScript, guestSource)
        XCTAssertEqual(
            visit.url?.absoluteString,
            packageDir.standardizedFileURL.absoluteString
        )
    }

    func testFailedACTRImportDoesNotRecordHistory() throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("history-import-failure-\(UUID().uuidString)", isDirectory: true)
        let packageDir = root.appendingPathComponent("BrokenHistoryGuest.actr", isDirectory: true)
        try FileManager.default.createDirectory(at: packageDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        try "format = [".write(
            to: packageDir.appendingPathComponent("manifest.toml"),
            atomically: true,
            encoding: .utf8
        )

        var visits: [Tab] = []
        let viewModel = BrowserViewModel(historyVisitRecorder: { visits.append($0) })
        viewModel.tabs = []
        viewModel.currentTabId = nil

        viewModel.importACTRPackage(from: packageDir)

        XCTAssertTrue(visits.isEmpty, "A failed import must not create a history visit")
        XCTAssertEqual(viewModel.tabs.count, 1)
        XCTAssertTrue(
            viewModel.tabs.first?.htmlContent?.contains("Loading failed") == true,
            "The import failure should still render its error fallback"
        )
    }

    func testOpenHistoryEntryRoutesWebEntries() {
        let firstURL = URL(string: "https://history-\(UUID().uuidString.lowercased()).example/first")!
        let secondURL = URL(string: "https://history-\(UUID().uuidString.lowercased()).example/second")!
        let existing = Tab(title: "Start", htmlContent: "start", unifiedScript: "/* start */")
        let viewModel = BrowserViewModel()
        viewModel.tabs = [existing]
        viewModel.currentTabId = existing.id
        viewModel.tabSlotPositions[existing.id] = 0

        XCTAssertEqual(viewModel.openHistoryEntry(firstURL), .web(firstURL))
        XCTAssertEqual(viewModel.tabs.count, 1)
        XCTAssertEqual(viewModel.currentTabId, existing.id)
        XCTAssertEqual(viewModel.tabs.first?.url, firstURL)
        XCTAssertTrue(viewModel.tabs.first?.isWebPage == true)

        XCTAssertEqual(viewModel.openHistoryEntry(secondURL, inNewTab: true), .web(secondURL))
        XCTAssertEqual(viewModel.tabs.count, 2)
        XCTAssertNotEqual(viewModel.currentTabId, existing.id)
        XCTAssertEqual(viewModel.currentTab?.url, secondURL)
    }

    func testExternalRealmLinkPreservesInviteAndExistingTab() throws {
        let viewModel = HistoryRoutingBrowserViewModel()
        let source = viewModel.addNewTab()
        viewModel.submitAddress("about:history")
        let address = "ACTR://realm.example/demo?args=%7B%22invite%22%3A%22ri_test%22%7D"
        let link = try XCTUnwrap(URL(string: address))

        XCTAssertTrue(viewModel.openExternalRealmLink(link))
        XCTAssertEqual(viewModel.openedRealmRoutes, [.address(address)])
        XCTAssertNotEqual(viewModel.currentTabId, source.id)
        XCTAssertTrue(viewModel.tabs.contains { $0.id == source.id })

        // A pending discovery still looks like a blank start page.
        let first = viewModel.currentTabId
        let second = try XCTUnwrap(URL(string: "actr://realm.example/next"))
        XCTAssertTrue(viewModel.openExternalRealmLink(second))
        XCTAssertNotEqual(viewModel.currentTabId, first)
        XCTAssertEqual(viewModel.openedRealmRoutes.last, .address(second.absoluteString))
    }

    func testExternalRealmLinkIgnoresOtherSchemesAndMissingHosts() throws {
        let viewModel = HistoryRoutingBrowserViewModel()
        let original = viewModel.currentTabId
        for address in ["https://go.actrium.example/?appId=demo", "wx123://callback", "actr:///tmp/demo.actr"] {
            let url = try XCTUnwrap(URL(string: address))
            XCTAssertFalse(viewModel.openExternalRealmLink(url))
        }
        XCTAssertTrue(viewModel.openedRealmRoutes.isEmpty)
        XCTAssertEqual(viewModel.currentTabId, original)
    }

    func testOpenHistoryEntryRoutesRealmToRealmLoader() throws {
        let address = "actr://history-\(UUID().uuidString.lowercased()).example/realm"
        let url = try XCTUnwrap(URL(string: address))
        let viewModel = HistoryRoutingBrowserViewModel()
        viewModel.tabs = []
        viewModel.currentTabId = nil

        XCTAssertEqual(
            viewModel.openHistoryEntry(url, inNewTab: true),
            .realm(.address(address))
        )

        XCTAssertEqual(viewModel.openedRealmRoutes, [.address(address)])
        XCTAssertEqual(viewModel.tabs.count, 1, "The desktop history entry must retain its new-tab behavior")
        XCTAssertNil(viewModel.tabs.first?.url, "Realm routing must not convert the tab into a web page")
    }

    func testOpenHistoryEntryRoutesLocalPackageToPackageLoader() throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("history-route-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let packageFile = root.appendingPathComponent("HistoryGuest.actr")
        try Data("package".utf8).write(to: packageFile)
        let viewModel = HistoryRoutingBrowserViewModel()

        let group = viewModel.createGroup(name: "Packages")

        XCTAssertEqual(
            viewModel.openHistoryEntry(packageFile, inNewTab: true, groupId: group.id),
            .localPackage(packageFile.standardizedFileURL)
        )

        XCTAssertEqual(viewModel.importedPackageURLs, [packageFile.standardizedFileURL])
        XCTAssertEqual(viewModel.importedPackageGroupIds, [group.id])
        XCTAssertTrue(viewModel.openedRealmRoutes.isEmpty)
    }

    func testRecordingVisitRefreshesOpenHistoryPage() throws {
        let historyVM = HistoryViewModel()
        let viewModel = BrowserViewModel(historyVM: historyVM)
        let historyTab = Tab(
            title: SystemTabType.history.title,
            url: SystemTabType.history.aboutURL,
            systemTabType: .history
        )
        viewModel.tabs = [historyTab]
        viewModel.currentTabId = historyTab.id

        let url = URL(string: "https://history-refresh-\(UUID().uuidString.lowercased()).example/page")!
        defer {
            if let item = historyVM.allItems.first(where: { $0.appURL?.host == url.host }) {
                historyVM.deleteItem(item)
            }
        }
        let reloadNonceBefore = try XCTUnwrap(viewModel.tabs.first).reloadNonce

        historyVM.recordVisit(tab: Tab(title: "Refresh", url: url))

        // The visit lands in the merged list the History page renders…
        XCTAssertEqual(historyVM.allItems.filter { $0.appURL?.host == url.host }.count, 1)
        // …and the open page is told to re-read its props instead of showing
        // the snapshot captured before the (asynchronous Realm) visit.
        XCTAssertGreaterThan(try XCTUnwrap(viewModel.tabs.first).reloadNonce, reloadNonceBefore)
    }

    func testReopeningHistoryItemUsesCurrentSharedVisitTime() throws {
        let url = URL(string: "https://history-\(UUID().uuidString.lowercased()).example/reopen")!
        let staleDate = Date(timeIntervalSince1970: 1_000_000)
        let item = HistoryItem(
            title: "Reopened history",
            appURL: url,
            visitTime: staleDate
        )
        let repository = BrowserDataRepository.shared
        defer { _ = repository.deleteHistory(address: url.absoluteString) }

        repository.recordVisit(item: item)

        let stored = try XCTUnwrap(
            repository.loadRecentHistory().first {
                $0.appURL?.absoluteString == url.absoluteString
            }
        )
        XCTAssertGreaterThan(stored.visitTime, staleDate)
        XCTAssertEqual(
            stored.visitTime.timeIntervalSince1970,
            Date().timeIntervalSince1970,
            accuracy: 5
        )
    }

    private func sha256Hex(_ data: Data) -> String {
        SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
    }
}

@MainActor
private final class HistoryRoutingBrowserViewModel: BrowserViewModel {
    private(set) var openedRealmRoutes: [RealmRoute] = []
    private(set) var importedPackageURLs: [URL] = []
    private(set) var importedPackageGroupIds: [UUID?] = []

    override func openRealmRoute(_ route: RealmRoute) {
        openedRealmRoutes.append(route)
    }

    override func importACTRPackage(from fileURL: URL, groupId: UUID? = nil) {
        importedPackageURLs.append(fileURL.standardizedFileURL)
        importedPackageGroupIds.append(groupId)
    }
}
