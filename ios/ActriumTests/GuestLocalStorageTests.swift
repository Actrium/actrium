import ActriumCore
import CryptoKit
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

    func testConnectionAccountSurvivesContainerPathChange() throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("guest-storage-move-\(UUID().uuidString)", isDirectory: true)
        let oldContainer = root.appendingPathComponent("OldUUID/Library/Application Support/Actrium", isDirectory: true)
        let newContainer = root.appendingPathComponent("NewUUID/Library/Application Support/Actrium", isDirectory: true)
        try FileManager.default.createDirectory(at: oldContainer, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let keychain = InMemoryKeychain()
        let origin = "dev:/tmp/example"

        do {
            let connection = GuestStorageConnection(keychain: keychain, profileAccount: "default")
            let store = try connection.open(
                at: oldContainer.appendingPathComponent("guest-storage-encrypted.sqlite"),
                publisher: GuestLocalStorage(path: oldContainer.appendingPathComponent("publisher.sqlite").path)
            )
            try store.setItem(origin: origin, key: "token", value: "survives-update")
        }

        // iOS may relocate the data container on update while keeping Application Support.
        try FileManager.default.createDirectory(
            at: newContainer.deletingLastPathComponent(), withIntermediateDirectories: true
        )
        try FileManager.default.moveItem(at: oldContainer, to: newContainer)

        let reopened = GuestStorageConnection(keychain: keychain, profileAccount: "default")
        let store = try reopened.open(
            at: newContainer.appendingPathComponent("guest-storage-encrypted.sqlite"),
            publisher: GuestLocalStorage(path: newContainer.appendingPathComponent("publisher.sqlite").path)
        )
        XCTAssertEqual(try store.getItem(origin: origin, key: "token"), "survives-update")
    }

    @MainActor
    func testDevDirectoryReloadRefreshesCapabilityManifestAndStorageMethods() async throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("guest-storage-reload-\(UUID().uuidString)", isDirectory: true)
        let packageDir = root.appendingPathComponent("package", isDirectory: true)
        try FileManager.default.createDirectory(
            at: packageDir.appendingPathComponent("workload", isDirectory: true),
            withIntermediateDirectories: true
        )
        defer { try? FileManager.default.removeItem(at: root) }

        func writePackage(marker: String, rpc: [String], requiredCapabilities: [String]) throws {
            let guestData = Data("globalThis.marker = \"\(marker)\";\n".utf8)
            let rpcJSON = rpc.map { "\"\($0)\"" }.joined(separator: ",")
            let capabilitiesJSON = """
                {"schemaVersion":1,"guestEntry":"workload/guest.js","keelApi":"1.0","imports":[],"hostModules":{"local-storage":{"rpc":[\(rpcJSON)]}}}
                """
            let capabilitiesData = Data(capabilitiesJSON.utf8)
            try guestData.write(to: packageDir.appendingPathComponent("workload/guest.js"))
            try capabilitiesData.write(to: packageDir.appendingPathComponent("workload/capabilities.json"))

            func sha256Hex(_ data: Data) -> String {
                SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
            }
            let required = requiredCapabilities.map { "\"\($0)\"" }.joined(separator: ", ")
            let manifestToml = """
                format = "actr-package/2"

                [actr]
                publisher = "dev"
                name = "reload-front"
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
                required-capabilities = [\(required)]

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
            try manifestToml.write(
                to: packageDir.appendingPathComponent("manifest.toml"),
                atomically: true,
                encoding: .utf8
            )
        }

        func rpcMethods(in manifestJSON: String?) throws -> [String] {
            let json = try XCTUnwrap(manifestJSON)
            let object = try XCTUnwrap(
                JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any]
            )
            let hostModules = try XCTUnwrap(object["hostModules"] as? [String: Any])
            let module = try XCTUnwrap(hostModules["local-storage"] as? [String: Any])
            return try XCTUnwrap(module["rpc"] as? [String])
        }

        try writePackage(
            marker: "v1",
            rpc: ["getItem"],
            requiredCapabilities: ["host:local-storage.getItem"]
        )

        let viewModel = BrowserViewModel()
        viewModel.loadFromDevDirectory(packageDir)
        // loadFromDevDirectory appends the tab on the next main-queue turn.
        await withCheckedContinuation { continuation in
            DispatchQueue.main.async { continuation.resume() }
        }

        let tabId = try XCTUnwrap(viewModel.currentTabId)
        let initialTab = try XCTUnwrap(viewModel.tabs.first { $0.id == tabId })
        XCTAssertEqual(try rpcMethods(in: initialTab.capabilityManifestJSON), ["getItem"])
        XCTAssertEqual(
            initialTab.localStorageOrigin,
            "dev:\(packageDir.resolvingSymlinksInPath().standardizedFileURL.path)"
        )

        let database = GuestStorageDatabase(
            profileDirectory: root.appendingPathComponent("storage", isDirectory: true),
            keychain: InMemoryKeychain()
        )
        let manager = GuestLocalStorageManager(database: database)

        func prepare(for tab: Tab) throws -> UUID {
            let documentId = try XCTUnwrap(manager.prepare(
                tabId: tab.id, reloadKey: tab.reloadNonce,
                origin: tab.localStorageOrigin, principal: nil, publisherIdentity: nil,
                manifest: tab.capabilityManifestJSON, permissions: tab.permissions
            ))
            return try XCTUnwrap(UUID(uuidString: documentId))
        }

        func perform(_ operation: GuestLocalStorageCall.Operation, documentId: UUID, value: String? = nil) async -> GuestLocalStorageReply {
            await manager.perform(
                GuestLocalStorageCall(id: UUID(), documentId: documentId, operation: operation, key: "theme", value: value),
                tabId: tabId
            )
        }

        let initialDocumentId = try prepare(for: initialTab)
        let denied = await perform(.setItem, documentId: initialDocumentId, value: "dark")
        XCTAssertEqual(denied.error, "Local storage access was denied.")

        // Expand the guest's storage capability and reload the development tab.
        try writePackage(
            marker: "v2",
            rpc: ["getItem", "setItem"],
            requiredCapabilities: ["host:local-storage.getItem", "host:local-storage.setItem"]
        )
        viewModel.reloadCurrentTab()

        let reloadedTab = try XCTUnwrap(viewModel.tabs.first { $0.id == tabId })
        XCTAssertEqual(reloadedTab.reloadNonce, initialTab.reloadNonce + 1)
        XCTAssertEqual(reloadedTab.unifiedScript, "globalThis.marker = \"v2\";\n")
        XCTAssertTrue(reloadedTab.permissions.contains("host:local-storage.setItem"))
        XCTAssertEqual(try rpcMethods(in: reloadedTab.capabilityManifestJSON), ["getItem", "setItem"])

        let reloadedDocumentId = try prepare(for: reloadedTab)
        XCTAssertNotEqual(reloadedDocumentId, initialDocumentId)
        let staleReply = await perform(.getItem, documentId: initialDocumentId)
        XCTAssertEqual(staleReply.error, "Local storage access was denied.")

        let write = await perform(.setItem, documentId: reloadedDocumentId, value: "dark")
        XCTAssertNil(write.error)
        let read = await perform(.getItem, documentId: reloadedDocumentId)
        XCTAssertNil(read.error)
        XCTAssertEqual(read.value, "dark")
    }
}
