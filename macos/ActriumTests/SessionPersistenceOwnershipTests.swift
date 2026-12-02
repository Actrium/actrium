import XCTest
@testable import Actrium

/// Two-window coverage for the restart snapshot (15-B B7): exactly one
/// window owns the shared session at a time. A fresh window (⌘N) must not
/// overwrite the owner's snapshot with its own tabs, and ownership moves to
/// a surviving window when the owner closes.
@MainActor
final class SessionPersistenceOwnershipTests: XCTestCase {

    /// Records every snapshot written to the shared session store.
    private final class SessionRecorder {
        private(set) var snapshots: [[String]] = []
        func save(_ tabs: [Tab], _ currentTabId: UUID?) {
            snapshots.append(tabs.compactMap { $0.url?.absoluteString })
        }
    }

    func testFreshWindowCannotEraseOwnerSession() throws {
        let recorder = SessionRecorder()

        // Window A is the launch-restore window (session owner).
        let windowA = BrowserViewModel(saveBrowserSession: recorder.save)
        defer { windowA.invalidateRealmNavigationForWindowClose() }
        let pageAddress = "https://page.example/"
        windowA.restoreSessionIfNeeded {
            BrowserDataRepository.RestoredSession(
                tabs: [.init(id: UUID(), title: "Page", address: pageAddress)],
                activeTabIndex: 0
            )
        }
        _ = windowA.addNewTab(focusAddressBar: false)
        XCTAssertEqual(recorder.snapshots.last ?? [], [pageAddress])

        // Window B (⌘N): AppDelegate marks it a non-owner.
        let windowB = BrowserViewModel(saveBrowserSession: recorder.save)
        defer { windowB.invalidateRealmNavigationForWindowClose() }
        windowB.ownsSessionPersistence = false

        // Review sequence: ⌘Y History in B must not touch the snapshot.
        _ = windowB.openSystemTab(.history)
        XCTAssertEqual(
            recorder.snapshots.last ?? [], [pageAddress],
            "Non-owner window overwrote the shared restart session"
        )

        // Owner closes: the surviving window adopts ownership and persists
        // its own tabs, so the snapshot reflects a live window again.
        windowB.adoptSessionPersistence()
        XCTAssertTrue(windowB.ownsSessionPersistence)
        XCTAssertEqual(
            recorder.snapshots.last ?? [],
            windowB.tabs.compactMap { $0.url?.absoluteString }
        )
    }
}
