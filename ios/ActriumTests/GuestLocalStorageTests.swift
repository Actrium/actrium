import ActriumCore
import XCTest
@testable import Actrium

final class GuestLocalStorageTests: XCTestCase {
    private final class InMemoryKeychain: GuestStorageKeychain, @unchecked Sendable {
        private var keys: [String: Data] = [:]

        func key(for account: String) throws -> Data? { keys[account] }
        func add(_ key: Data, for account: String) throws -> Bool {
            if keys[account] != nil { return false }
            keys[account] = key
            return true
        }
    }

    private let manifestJSON = """
        {"hostModules":{"local-storage":{"rpc":["getItem","setItem","removeItem"]}}}
        """

    func testEncryptedSplitStorePersistsAndHidesPlaintext() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("guest-storage-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }

        let path = directory.appendingPathComponent("guest-storage-encrypted.sqlite").path
        let publisher = GuestLocalStorage(path: directory.appendingPathComponent("publisher.sqlite").path)
        let key = Data((0..<32).map { UInt8($0) })
        let marker = "ios-plaintext-marker-\(UUID().uuidString)"

        do {
            let store = try GuestLocalStorage.newEncryptedSplit(path: path, publisher: publisher, key: key)
            try store.setItem(origin: "dev:/tmp/example", key: "token", value: marker)
            XCTAssertEqual(try store.getItem(origin: "dev:/tmp/example", key: "token"), marker)
        }

        let bytes = try Data(contentsOf: URL(fileURLWithPath: path))
        XCTAssertGreaterThan(bytes.count, 4096)
        XCTAssertNil(bytes.range(of: Data(marker.utf8)), "Guest storage file must not contain plaintext values")
        XCTAssertThrowsError(
            try GuestLocalStorage.newEncryptedSplit(path: path, publisher: publisher, key: Data(repeating: 7, count: 32))
        ) { error in
            guard case GuestLocalStorageError.DatabaseUnlockFailed = error else {
                return XCTFail("Expected DatabaseUnlockFailed, got \(error)")
            }
        }
    }

    @MainActor
    func testManagerGatesMethodsAndReadsBackFromEncryptedDatabase() async throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("guest-storage-db-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }

        let database = GuestStorageDatabase(profileDirectory: directory, keychain: InMemoryKeychain())
        let manager = GuestLocalStorageManager(database: database)
        let tabId = UUID()

        let documentId = try XCTUnwrap(manager.prepare(
            tabId: tabId, reloadKey: 0,
            origin: "dev:/tmp/example", principal: nil, publisherIdentity: nil,
            manifest: manifestJSON, permissions: ["host:local-storage"]
        ))

        func perform(_ operation: GuestLocalStorageCall.Operation, key: String, value: String? = nil) async -> GuestLocalStorageReply {
            await manager.perform(
                GuestLocalStorageCall(id: UUID(), documentId: UUID(uuidString: documentId)!, operation: operation, key: key, value: value),
                tabId: tabId
            )
        }

        let write = await perform(.setItem, key: "theme", value: "dark-mode-plaintext-marker")
        XCTAssertNil(write.error)
        let read = await perform(.getItem, key: "theme")
        XCTAssertNil(read.error)
        XCTAssertEqual(read.value, "dark-mode-plaintext-marker")

        let databaseBytes = try Data(contentsOf: directory.appendingPathComponent("guest-storage-encrypted.sqlite"))
        XCTAssertNil(databaseBytes.range(of: Data("dark-mode-plaintext-marker".utf8)))

        let deniedTab = UUID()
        XCTAssertNil(manager.prepare(
            tabId: deniedTab, reloadKey: 0,
            origin: "dev:/tmp/example", principal: nil, publisherIdentity: nil,
            manifest: manifestJSON, permissions: []
        ))
        let denied = await manager.perform(
            GuestLocalStorageCall(id: UUID(), documentId: UUID(uuidString: documentId)!, operation: .getItem, key: "theme", value: nil),
            tabId: deniedTab
        )
        XCTAssertEqual(denied.error, "Local storage access was denied.")
    }
}
