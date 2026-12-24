import ActriumCore
import Foundation

/// iOS port of the macOS `RendererLocalStorage` broker, without the IPC layer:
/// the React Native module calls `perform` directly in this process.
/// Binds storage to the Host's current document, before sending the renderer props.
@MainActor
final class GuestLocalStorageManager {
    private struct Manifest: Decodable {
        struct Module: Decodable { let rpc: [String]? }
        let hostModules: [String: Module]
    }

    private struct Document {
        let id = UUID()
        let origin: String
        let principal: String
        let publisherIdentity: String?
        let reloadKey: Int
        let methods: Set<GuestLocalStorageCall.Operation>
    }

    static let shared = GuestLocalStorageManager()

    private var documents: [UUID: Document] = [:]
    private let databaseAccess: GuestStorageDatabase
    var pendingOperationCount: Int { databaseAccess.pendingOperationCount }

    init(database: GuestStorageDatabase? = nil) {
        databaseAccess = database ?? .shared
    }

    /// Resolves the stored origin for a verified signed origin. There is no
    /// migration consent on iOS: `MigrationRequired` and friends propagate so
    /// the caller can degrade to no storage for this document.
    func resolveOrigin(origin: String, publisherIdentity: String) async throws -> String {
        try await databaseAccess.resolveSignedOrigin(origin, publisherIdentity: publisherIdentity)
    }

    /// Prepares storage before a Realm front is activated. Returns nil when the
    /// front cannot use publisher storage (unsigned/dev origins need no
    /// preparation; their principal is the origin itself).
    func prepareForActivation(
        origin: String?,
        publisherIdentity: String?,
        manifest: String?,
        permissions: [String]
    ) async throws -> PreparedLocalStorage? {
        guard let origin, let publisherIdentity, let manifest,
              let methods = Self.allowedMethods(manifest: manifest, permissions: permissions),
              !methods.isEmpty else { return nil }
        let resolved = try await resolveOrigin(origin: origin, publisherIdentity: publisherIdentity)
        return PreparedLocalStorage(principal: origin, publisherIdentity: publisherIdentity, origin: resolved)
    }

    /// Mints (or reuses) the storage document for the tab's current props and
    /// returns the document id to hand to the guest. Nil when the front has no
    /// usable storage, in which case any previous document is dropped.
    func prepare(
        tabId: UUID, reloadKey: Int,
        origin: String?, principal: String?, publisherIdentity: String?,
        manifest: String?, permissions: [String]
    ) -> String? {
        guard let origin, let manifest,
              let methods = Self.allowedMethods(manifest: manifest, permissions: permissions),
              !methods.isEmpty else {
            remove(tabId)
            return nil
        }

        let principal = principal ?? origin
        let current = documents[tabId]
        if current?.origin != origin || current?.principal != principal || current?.publisherIdentity != publisherIdentity || current?.reloadKey != reloadKey || current?.methods != methods {
            documents[tabId] = Document(origin: origin, principal: principal, publisherIdentity: publisherIdentity, reloadKey: reloadKey, methods: methods)
        }
        return documents[tabId]?.id.uuidString
    }

    func remove(_ tabId: UUID) {
        documents.removeValue(forKey: tabId)
    }

    func perform(_ call: GuestLocalStorageCall, tabId: UUID) async -> GuestLocalStorageReply {
        guard call.hasValidArguments else {
            return GuestLocalStorageReply(id: call.id, error: "Invalid local storage arguments.")
        }
        guard let document = documents[tabId], document.id == call.documentId,
              document.methods.contains(call.operation) else {
            return GuestLocalStorageReply(id: call.id, error: "Local storage access was denied.")
        }
        let now = DispatchTime.now()
        let deadline = min(call.deadlineUptimeNanoseconds, (now + .seconds(GuestLocalStorageCall.timeoutSeconds)).uptimeNanoseconds)
        guard now.uptimeNanoseconds < deadline else { return .expiredBeforeStart(id: call.id) }
        do {
            if call.operation == .fileGet, let input = call.value,
               let request = try JSONSerialization.jsonObject(with: Data(input.utf8)) as? [String: String],
               request["action"] == "open", let id = request["fileId"] {
                let alias = try await openFile(id, document: document, tab: tabId, window: call.key, deadline: deadline)
                let result = try JSONEncoder().encode(alias)
                return GuestLocalStorageReply(id: call.id, value: String(decoding: result, as: UTF8.self))
            }
            // Accepted database operations may finish after revocation.
            // Reject subsequent calls and prevent replies from reaching a replaced document.
            let value = try await execute(call, origin: document.origin, principal: document.principal, publisherIdentity: document.publisherIdentity, deadline: deadline)
            guard documents[tabId]?.id == document.id else {
                return GuestLocalStorageReply(id: call.id, error: "The local storage document changed.", errorCode: call.operation == .getItem ? nil : .outcomeUnknown)
            }
            return GuestLocalStorageReply(id: call.id, value: value)
        } catch GuestStorageDatabaseError.expiredBeforeStart, GuestLocalStorageError.ExpiredBeforeStart {
            return .expiredBeforeStart(id: call.id)
        } catch GuestStorageDatabaseError.busy {
            return GuestLocalStorageReply(id: call.id, error: "Too many pending local storage operations.")
        } catch GuestLocalStorageError.InvalidPublisher, GuestLocalStorageError.IdentityChanged {
            return GuestLocalStorageReply(id: call.id, error: "Local storage access was denied.")
        } catch GuestLocalStorageError.QuotaExceeded(let message) {
            return GuestLocalStorageReply(id: call.id, error: message, errorCode: .quotaExceeded)
        } catch GuestLocalStorageError.Conflict(let message) {
            return GuestLocalStorageReply(id: call.id, error: message, errorCode: .conflict)
        } catch GuestLocalStorageError.InvalidKey(let message),
                GuestLocalStorageError.InvalidValue(let message),
                GuestLocalStorageError.EncryptionUnavailable(let message),
                GuestLocalStorageError.DatabaseUnlockFailed(let message) {
            return GuestLocalStorageReply(id: call.id, error: message)
        } catch let error as GuestStorageKeyError {
            return GuestLocalStorageReply(id: call.id, error: error.localizedDescription)
        } catch {
            AppLogger.database.error("Guest local storage database failure (code \((error as NSError).code)).")
            return GuestLocalStorageReply(id: call.id, error: "The local storage database operation failed.")
        }
    }

    private func openFile(_ id: String, document: Document, tab: UUID, window: String, deadline: UInt64) async throws -> String {
        let path = try await databaseAccess.run(deadline: deadline) { store in
            guard try store.authorizedSignedOrigin(origin: document.principal, publisherIdentity: document.publisherIdentity) == document.origin else {
                throw GuestLocalStorageError.InvalidPublisher(message: "The file storage identity changed.")
            }
            return try store.stageFile(origin: document.origin, fileId: id, directory: FileManager.default.temporaryDirectory.path)
        }
        let url = URL(fileURLWithPath: path)
        let data = try await Task.detached {
            do {
                let bytes = try Data(contentsOf: url, options: .alwaysMapped)
                try FileManager.default.removeItem(at: url)
                return bytes
            } catch {
                if FileManager.default.fileExists(atPath: path) { try FileManager.default.removeItem(at: url) }
                throw error
            }
        }.value
        guard documents[tab]?.id == document.id else {
            throw GuestLocalStorageError.InvalidValue(message: "The storage document changed.")
        }
        let item = GuestImportedFile(name: url.lastPathComponent, data: data, thumbnail: nil, canPreview: true)
        let files = try GuestFileImportModule.cache([item], tabId: tab.uuidString, reloadKey: document.reloadKey,
                                                    windowId: window.isEmpty ? nil : window)
        guard let alias = files.first?["fileId"] as? String else {
            throw GuestLocalStorageError.InvalidValue(message: "File preview could not be prepared.")
        }
        return alias
    }

    private func execute(_ call: GuestLocalStorageCall, origin: String, principal: String, publisherIdentity: String?, deadline: UInt64) async throws -> String? {
        try await databaseAccess.run(deadline: deadline) { store in
            if call.operation.fileMethod != nil {
                guard call.hasValidArguments, let request = call.value,
                      try store.authorizedSignedOrigin(origin: principal, publisherIdentity: publisherIdentity) == origin
                else { throw GuestLocalStorageError.InvalidPublisher(message: "The file storage identity changed.") }
                return try store.fileOperation(origin: origin, document: call.documentId.uuidString, request: request)
            }
            let mutation = try Self.mutation(for: call)
            if let publisherIdentity {
                let expiry = StorageDeadline(uptimeNanoseconds: deadline)
                if let mutation {
                    try store.writeAuthorized(
                        origin: origin, principal: principal, publisherIdentity: publisherIdentity,
                        mutation: mutation, deadline: expiry
                    )
                    return nil
                }
                return try store.readAuthorized(
                    origin: origin, principal: principal, publisherIdentity: publisherIdentity,
                    key: call.key, deadline: expiry
                )
            }
            let current = try store.authorizedSignedOrigin(origin: principal, publisherIdentity: publisherIdentity)
            guard current == origin else {
                throw GuestLocalStorageError.InvalidPublisher(message: "The storage identity changed.")
            }
            guard DispatchTime.now().uptimeNanoseconds < deadline else { throw GuestStorageDatabaseError.expiredBeforeStart }
            return try Self.executeSynchronously(mutation, key: call.key, origin: origin, store: store)
        }
    }

    private nonisolated final class StorageDeadline: GuestLocalStorageDeadline {
        let uptimeNanoseconds: UInt64

        init(uptimeNanoseconds: UInt64) {
            self.uptimeNanoseconds = uptimeNanoseconds
        }

        func expired() -> Bool {
            DispatchTime.now().uptimeNanoseconds >= uptimeNanoseconds
        }
    }

    private nonisolated static func mutation(for call: GuestLocalStorageCall) throws -> GuestLocalStorageMutation? {
        switch call.operation {
        case .fileSave, .fileGet, .fileRemove, .getItem:
            return nil
        case .setItem:
            guard let value = call.value else {
                throw GuestLocalStorageError.InvalidValue(message: "Invalid local storage arguments.")
            }
            return .set(key: call.key, value: value)
        case .removeItem:
            return .remove(key: call.key)
        case .replaceItems:
            guard let replacement = call.replacement else {
                throw GuestLocalStorageError.InvalidValue(message: "Invalid local storage replacement.")
            }
            return .replace(
                key: call.key, expected: replacement.expected, remove: replacement.remove,
                set: replacement.set.map { GuestLocalStorageItem(key: $0.key, value: $0.value) }
            )
        }
    }

    private nonisolated static func executeSynchronously(
        _ mutation: GuestLocalStorageMutation?, key: String, origin: String, store: GuestLocalStorage
    ) throws -> String? {
        switch mutation {
        case nil:
            return try store.getItem(origin: origin, key: key)
        case let .set(key, value):
            try store.setItem(origin: origin, key: key, value: value)
        case let .remove(key):
            try store.removeItem(origin: origin, key: key)
        case let .replace(key, expected, remove, set):
            try store.replaceItems(origin: origin, key: key, expected: expected, remove: remove, set: set)
        }
        return nil
    }

    private static func allowedMethods(
        manifest: String, permissions: [String]
    ) -> Set<GuestLocalStorageCall.Operation>? {
        guard let decoded = try? JSONDecoder().decode(Manifest.self, from: Data(manifest.utf8)) else { return nil }
        let allowed = GuestLocalStorageCall.Operation.allCases.filter { operation in
            let module = operation.fileMethod == nil ? "local-storage" : "file-storage"
            let method = operation.fileMethod ?? operation.rawValue
            return decoded.hostModules[module]?.rpc?.contains(method) == true &&
                (permissions.contains("host:\(module)") || permissions.contains("host:\(module).\(method)"))
        }
        return allowed.isEmpty ? nil : Set(allowed)
    }
}
