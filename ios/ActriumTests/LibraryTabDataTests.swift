import XCTest
import ActriumCore
@testable import Actrium

@MainActor
final class LibraryTabDataTests: XCTestCase {

    private func makeHistoryItems(count: Int) -> [HistoryItem] {
        (0..<count).map { index in
            HistoryItem(
                id: UUID(),
                title: "Item \(index)",
                appURL: URL(string: "https://history-\(index).example/path"),
                visitTime: Date(timeIntervalSince1970: 1_700_000_000 + TimeInterval(index))
            )
        }
    }

    func testHistoryPageCountBoundaries() {
        XCTAssertEqual(LibraryTabData.historyPageSize, 200)
        XCTAssertEqual(LibraryTabData.historyPageCount(itemCount: 0), 1)
        XCTAssertEqual(LibraryTabData.historyPageCount(itemCount: 1), 1)
        XCTAssertEqual(LibraryTabData.historyPageCount(itemCount: 199), 1)
        XCTAssertEqual(LibraryTabData.historyPageCount(itemCount: 200), 1)
        XCTAssertEqual(LibraryTabData.historyPageCount(itemCount: 201), 2)
        XCTAssertEqual(LibraryTabData.historyPageCount(itemCount: 400), 2)
        XCTAssertEqual(LibraryTabData.historyPageCount(itemCount: 401), 3)
    }

    func testHistoryPaginationAndOutOfBoundsClamping() {
        let items = makeHistoryItems(count: 201)

        let first = LibraryTabData.configuration(
            for: .history,
            history: items,
            bookmarks: [],
            historyPage: 0
        )
        let firstPage = first["historyPage"] as? [String: Int]
        let firstItems = first["historyItems"] as? [[String: Any]]
        XCTAssertEqual(firstPage?["index"], 0)
        XCTAssertEqual(firstPage?["count"], 2)
        XCTAssertEqual(firstItems?.count, 200)

        let second = LibraryTabData.configuration(
            for: .history,
            history: items,
            bookmarks: [],
            historyPage: 1
        )
        let secondPage = second["historyPage"] as? [String: Int]
        let secondItems = second["historyItems"] as? [[String: Any]]
        XCTAssertEqual(secondPage?["index"], 1)
        XCTAssertEqual(secondPage?["count"], 2)
        XCTAssertEqual(secondItems?.count, 1)
        XCTAssertEqual(secondItems?.first?["id"] as? String, items[200].id.uuidString)

        let negative = LibraryTabData.configuration(
            for: .history,
            history: items,
            bookmarks: [],
            historyPage: -5
        )
        XCTAssertEqual((negative["historyPage"] as? [String: Int])?["index"], 0)
        XCTAssertEqual((negative["historyItems"] as? [[String: Any]])?.count, 200)

        let overflow = LibraryTabData.configuration(
            for: .history,
            history: items,
            bookmarks: [],
            historyPage: 99
        )
        XCTAssertEqual((overflow["historyPage"] as? [String: Int])?["index"], 1)
        XCTAssertEqual((overflow["historyPage"] as? [String: Int])?["count"], 2)
        XCTAssertEqual((overflow["historyItems"] as? [[String: Any]])?.count, 1)

        let empty = LibraryTabData.configuration(
            for: .history,
            history: [],
            bookmarks: [],
            historyPage: 4
        )
        XCTAssertEqual((empty["historyPage"] as? [String: Int])?["index"], 0)
        XCTAssertEqual((empty["historyPage"] as? [String: Int])?["count"], 1)
        XCTAssertEqual((empty["historyItems"] as? [[String: Any]])?.isEmpty, true)
    }

    func testHistoryItemFieldContract() {
        let id = UUID()
        let item = HistoryItem(
            id: id,
            title: "Docs",
            appURL: URL(string: "https://example.com/docs"),
            visitTime: Date(timeIntervalSince1970: 1_700_000_123.456)
        )

        let config = LibraryTabData.configuration(
            for: .history,
            history: [item],
            bookmarks: [],
            historyPage: 0
        )
        let payload = (config["historyItems"] as? [[String: Any]])?.first

        XCTAssertEqual(payload?["id"] as? String, id.uuidString)
        XCTAssertEqual(payload?["title"] as? String, "Docs")
        XCTAssertEqual(payload?["appURL"] as? String, "https://example.com/docs")
        XCTAssertEqual(payload?["visitTime"] as? Int, 1_700_000_123_456)
    }

    func testBookmarkFieldContract() {
        let bookmark = AppleBrowserBookmarkItem(
            id: "bookmark-id-123",
            title: "Example",
            address: "https://example.com/",
            createdAtUnixSeconds: 1_700_000_000,
            updatedAtUnixSeconds: 1_700_000_500
        )

        let config = LibraryTabData.configuration(
            for: .bookmarks,
            history: [],
            bookmarks: [bookmark]
        )
        let payload = (config["bookmarks"] as? [[String: Any]])?.first

        XCTAssertEqual(payload?["id"] as? String, "bookmark-id-123")
        XCTAssertEqual(payload?["title"] as? String, "Example")
        XCTAssertEqual(payload?["appURL"] as? String, "https://example.com/")
        XCTAssertEqual(payload?["createdAt"] as? Int, 1_700_000_000_000)
        XCTAssertEqual(payload?["lastUsed"] as? Int, 1_700_000_500_000)
    }

    func testNonLibraryTypesReturnEmptyConfiguration() {
        for type in [SystemTabType.login, .settings, .globalSearch, nil] {
            let config = LibraryTabData.configuration(
                for: type,
                history: makeHistoryItems(count: 1),
                bookmarks: []
            )
            XCTAssertTrue(config.isEmpty, "\(String(describing: type)) should not receive library payloads")
        }
    }
}
