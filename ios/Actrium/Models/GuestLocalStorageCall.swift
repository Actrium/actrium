import Foundation

/// Mirrors `GuestLocalStorageCall`/`GuestLocalStorageReply` from the ActriumIPC
/// package. ActriumIPC only targets macOS, so the iOS app keeps its own copy of
/// these pure Foundation Codable types; keep the two definitions in sync.
struct GuestLocalStorageCall: Codable, Sendable {
    static let timeoutSeconds = 5
    static let maxRequestBytes = 7 * 1024 * 1024
    static let maxSingleRequestBytes = 512 * 1024

    enum Operation: String, Codable, CaseIterable, Sendable {
        case getItem
        case setItem
        case removeItem
        case replaceItems
        case fileSave, fileGet, fileRemove

        public var fileMethod: String? {
            switch self {
            case .fileSave: return "save"
            case .fileGet: return "get"
            case .fileRemove: return "remove"
            default: return nil
            }
        }

        var maxRequestBytes: Int {
            self == .replaceItems ? GuestLocalStorageCall.maxRequestBytes : GuestLocalStorageCall.maxSingleRequestBytes
        }
    }

    struct Replacement: Codable, Sendable {
        struct Item: Codable, Sendable {
            let key: String
            let value: String
        }

        let expected: String?
        let remove: [String]
        let set: [Item]

        fileprivate var hasValidArguments: Bool {
            remove.count <= 1024 && set.count <= 1024 &&
                (expected?.utf8.count ?? 0) <= 64 * 1024 &&
                remove.allSatisfy { $0.utf8.count <= 1024 } &&
                set.allSatisfy { $0.key.utf8.count <= 1024 && $0.value.utf8.count <= 64 * 1024 }
        }
    }

    let id: UUID
    let documentId: UUID
    let operation: Operation
    let key: String
    let value: String?
    let replacement: Replacement?
    /// DispatchTime's monotonic uptime is shared by the guest and the Host on this machine.
    let deadlineUptimeNanoseconds: UInt64

    init(
        id: UUID, documentId: UUID, operation: Operation, key: String, value: String?,
        replacement: Replacement? = nil, deadlineUptimeNanoseconds: UInt64? = nil
    ) {
        self.id = id
        self.documentId = documentId
        self.operation = operation
        self.key = key
        self.value = value
        self.replacement = replacement
        self.deadlineUptimeNanoseconds = deadlineUptimeNanoseconds
            ?? (DispatchTime.now() + .seconds(Self.timeoutSeconds)).uptimeNanoseconds
    }

    var hasValidArguments: Bool {
        if let method = operation.fileMethod {
            guard (key.isEmpty || UUID(uuidString: key) != nil), replacement == nil, let value, value.utf8.count <= 360_000,
                  let request = try? JSONSerialization.jsonObject(with: Data(value.utf8)) as? [String: Any],
                  let action = request["action"] as? String else { return false }
            switch method {
            case "save": return ["write", "finish", "abort"].contains(action)
            case "get": return ["get", "read", "open"].contains(action)
            default: return action == "remove"
            }
        }
        guard key.utf8.count <= 1024 && (value?.utf8.count ?? 0) <= 64 * 1024,
              (operation == .setItem) == (value != nil) else { return false }
        if operation == .replaceItems { return replacement?.hasValidArguments == true }
        return replacement == nil
    }
}

struct GuestLocalStorageReply: Codable, Sendable {
    enum ErrorCode: String, Codable, Sendable {
        case timeout = "local_storage_timeout"
        case outcomeUnknown = "local_storage_outcome_unknown"
        case quotaExceeded = "local_storage_quota_exceeded"
        case conflict = "local_storage_conflict"
        case requestTooLarge = "local_storage_request_too_large"
    }

    let id: UUID
    let value: String?
    let error: String?
    let errorCode: ErrorCode?

    init(id: UUID, value: String? = nil, error: String? = nil, errorCode: ErrorCode? = nil) {
        self.id = id
        self.value = value
        self.error = error
        self.errorCode = errorCode
    }

    static func expiredBeforeStart(id: UUID) -> Self {
        Self(
            id: id, error: "The local storage operation timed out before it started; this request made no changes.",
            errorCode: .timeout
        )
    }

    /// A missing write reply cannot prove that the database operation failed.
    static func timedOut(_ call: GuestLocalStorageCall) -> Self {
        if call.operation == .getItem {
            return Self(id: call.id, error: "The local storage read timed out.", errorCode: .timeout)
        }
        return Self(
            id: call.id,
            error: "The local storage write timed out. Its result is unknown; it may still take effect.",
            errorCode: .outcomeUnknown
        )
    }
}
