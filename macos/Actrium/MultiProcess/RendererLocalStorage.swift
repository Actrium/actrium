import ActriumCore
import ActriumIPC
import AppKit
import Foundation

/// Binds storage to the Host's current document, before sending the renderer config.
@MainActor
final class RendererLocalStorage {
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

    static let referenceWrite = "host:file-reference.write"
    var canWriteReference: ((UUID, Int) -> Bool)?
    weak var fileImport: RendererFileImport?
    private var documents: [UUID: Document] = [:]
    private let databaseAccess: GuestStorageDatabase
    private let migrationConsent: StorageMigrationConsent
    var pendingOperationCount: Int { databaseAccess.pendingOperationCount }

    init(database: GuestLocalStorage? = nil, pendingLimit: Int = 128, migrationConsent: StorageMigrationConsent? = nil) {
        databaseAccess = GuestStorageDatabase(database: database, pendingLimit: pendingLimit)
        self.migrationConsent = migrationConsent ?? StorageMigrationConsent()
    }

    init(access: GuestStorageDatabase, migrationConsent: StorageMigrationConsent? = nil) {
        databaseAccess = access
        self.migrationConsent = migrationConsent ?? StorageMigrationConsent()
    }

    func resolveOrigin(config: [String: Any], window: NSWindow? = nil) async throws -> [String: Any] {
        var config = config
        let prepared = (config.removeValue(forKey: "preparedLocalStorage") as? [String: String])
            .flatMap(PreparedLocalStorage.init(configuration:))
        if let prepared, prepared.matches(principal: config["localStorageOrigin"] as? String,
                                         publisherIdentity: config["localStoragePublisherIdentity"] as? String) {
            config["localStoragePrincipal"] = prepared.principal
            config["localStorageOrigin"] = prepared.origin
            return config
        }
        guard let publisherIdentity = config["localStoragePublisherIdentity"] as? String else { return config }
        guard let origin = config["localStorageOrigin"] as? String,
              let manifest = config["capabilityManifestJSON"] as? String,
              let permissions = config["permissions"] as? [String],
              let methods = Self.allowedMethods(manifest: manifest, permissions: permissions),
              !methods.isEmpty else { return config }
        var resolved = config
        resolved["localStoragePrincipal"] = origin
        resolved["localStorageOrigin"] = try await migrationConsent.resolve(
            origin: origin, publisherIdentity: publisherIdentity,
            database: databaseAccess, window: window
        )
        return resolved
    }

    func prepareForActivation(config: [String: Any], window: NSWindow?) async throws -> PreparedLocalStorage? {
        let resolved = try await resolveOrigin(config: config, window: window)
        guard let principal = resolved["localStoragePrincipal"] as? String,
              let identity = resolved["localStoragePublisherIdentity"] as? String,
              let origin = resolved["localStorageOrigin"] as? String else { return nil }
        return PreparedLocalStorage(principal: principal, publisherIdentity: identity, origin: origin)
    }

    func prepare(tabId: UUID, config: [String: Any]) -> [String: Any] {
        var config = config
        config.removeValue(forKey: "preparedLocalStorage")
        let origin = config.removeValue(forKey: "localStorageOrigin") as? String
        let principal = config.removeValue(forKey: "localStoragePrincipal") as? String ?? origin
        let publisherIdentity = config.removeValue(forKey: "localStoragePublisherIdentity") as? String
        guard let origin, let manifest = config["capabilityManifestJSON"] as? String,
              let permissions = config["permissions"] as? [String],
              let methods = Self.allowedMethods(manifest: manifest, permissions: permissions),
              !methods.isEmpty else {
            remove(tabId)
            return config
        }

        let reloadKey = config["reloadKey"] as? Int ?? 0
        let current = documents[tabId]
        if current?.origin != origin || current?.principal != principal || current?.publisherIdentity != publisherIdentity || current?.reloadKey != reloadKey || current?.methods != methods {
            documents[tabId] = Document(origin: origin, principal: principal ?? origin, publisherIdentity: publisherIdentity, reloadKey: reloadKey, methods: methods)
        }
        config["localStorageDocumentId"] = documents[tabId]?.id.uuidString
        return config
    }

    func remove(_ tabId: UUID) {
        documents.removeValue(forKey: tabId)
    }

    func reply(to json: String, tabId: UUID) async throws -> String? {
        let bytes = json.utf8.count
        guard bytes <= GuestLocalStorageCall.maxRequestBytes else { return nil }
        let call = try JSONDecoder().decode(GuestLocalStorageCall.self, from: Data(json.utf8))
        guard bytes <= call.operation.maxRequestBytes else { return nil }
        let reply = await perform(call, tabId: tabId)
        return String(decoding: try JSONEncoder().encode(reply), as: UTF8.self)
    }

    private func perform(_ call: GuestLocalStorageCall, tabId: UUID) async -> GuestLocalStorageReply {
        guard call.hasValidArguments else {
            return GuestLocalStorageReply(id: call.id, error: "Invalid local storage arguments.")
        }
        guard let document = documents[tabId], document.id == call.documentId,
              document.methods.contains(call.operation) else {
            return GuestLocalStorageReply(id: call.id, error: "Local storage access was denied.")
        }
        let reference = call.referenceMutation
        let deadline = min(call.deadlineUptimeNanoseconds, GuestLocalStorageCall.deadline(forReference: reference != nil))
        guard DispatchTime.now().uptimeNanoseconds < deadline else { return .expiredBeforeStart(id: call.id) }
        do {
            if let reference {
                return try await editReference(reference, callID: call.id, document: document, tab: tabId, deadline: deadline)
            }
            if call.operation == .fileGet, let input = call.value,
               let request = try JSONSerialization.jsonObject(with: Data(input.utf8)) as? [String: String],
               request["action"] == "open", let id = request["fileId"] {
                let alias = try await openFile(id, document: document, tab: tabId, deadline: deadline)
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
        } catch GuestLocalStorageError.QuotaExceeded(let message), GuestFileError.QuotaExceeded(let message) {
            return GuestLocalStorageReply(id: call.id, error: message, errorCode: .quotaExceeded)
        } catch GuestFileError.Io(let message), GuestFileError.Invalid(let message) {
            return GuestLocalStorageReply(id: call.id, error: message)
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

    private func editReference(
        _ request: [String: Any], callID: UUID, document: Document, tab: UUID, deadline: UInt64
    ) async throws -> GuestLocalStorageReply {
        guard let fileImport, let raw = request["fileId"] as? String, let id = UUID(uuidString: raw) else {
            return GuestLocalStorageReply(id: callID, error: "Invalid file reference.")
        }
        let data = try JSONSerialization.data(withJSONObject: request, options: .withoutEscapingSlashes)
        let change = String(decoding: data, as: UTF8.self)
        do {
            let value = try await fileImport.editReference(id, tabId: tab, reloadKey: document.reloadKey, request: change, deadline: deadline) {
                self.documents[tab]?.id == document.id
                    && self.canWriteReference?(tab, document.reloadKey) == true
            }
            return GuestLocalStorageReply(id: callID, value: value)
        } catch is RendererReferenceEdit.Expired {
            return GuestLocalStorageReply(id: callID, error: "The original file edit timed out before saving.", errorCode: .timeout)
        } catch let error as GuestFileError {
            throw error
        } catch let error as LocalizedError {
            return GuestLocalStorageReply(id: callID, error: error.localizedDescription)
        } catch {
            // Foundation errors can include the user's absolute path.
            return GuestLocalStorageReply(id: callID, error: "Could not save the selected original file.")
        }
    }

    private func openFile(_ id: String, document: Document, tab: UUID, deadline: UInt64) async throws -> String {
        let path = try await databaseAccess.run(deadline: deadline) { store in
            guard try store.authorizedSignedOrigin(origin: document.principal, publisherIdentity: document.publisherIdentity) == document.origin else {
                throw GuestLocalStorageError.InvalidPublisher(message: "The file storage identity changed.")
            }
            return try store.storedFilePath(origin: document.origin, fileId: id)
        }
        let url = URL(fileURLWithPath: path)
        guard documents[tab]?.id == document.id, let fileImport else {
            throw RendererLocalFile.Failure.unavailable
        }
        return try fileImport.registerStored(url, tabId: tab, reloadKey: document.reloadKey)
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
        case .writeText, .editText, .fileSave, .fileGet, .fileRemove, .getItem:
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
            let module: String
            switch operation {
            case .writeText, .editText: module = "fs"
            case .fileSave, .fileGet, .fileRemove: module = "file-storage"
            default: module = "local-storage"
            }
            let method = operation.fileMethod ?? operation.rawValue
            return decoded.hostModules[module]?.rpc?.contains(method) == true &&
                (permissions.contains("host:\(module)") || permissions.contains("host:\(module).\(method)"))
        }
        return allowed.isEmpty ? nil : Set(allowed)
    }
}
