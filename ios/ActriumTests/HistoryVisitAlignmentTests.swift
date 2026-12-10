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
        let viewModel = BrowserViewModel(historyVisitRecorder: { visits.append($0) })
        viewModel.importACTRPackage(from: packageDir)

        XCTAssertEqual(visits.count, 1)
        let visit = try XCTUnwrap(visits.first)
        XCTAssertEqual(visit.title, "history-front")
        XCTAssertEqual(visit.unifiedScript, guestSource)
        XCTAssertEqual(
            visit.url?.absoluteString,
            packageDir.standardizedFileURL.absoluteString
        )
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
