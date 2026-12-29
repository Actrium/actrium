import Foundation

public struct GuestLocalStorageCall: Codable, Sendable {
    public static let requestEvent = "com.actrium.localStorage.request"
    public static let responseEvent = "com.actrium.localStorage.response"
    public static let timeoutSeconds = 5
    public static let referenceEditTimeoutSeconds = 600
    public static let maxRequestBytes = 7 * 1024 * 1024
    public static let maxSingleRequestBytes = 512 * 1024

    public enum Operation: String, Codable, CaseIterable, Sendable {
        case getItem
        case setItem
        case removeItem
        case replaceItems
        case fileSave, fileGet, fileRemove, writeText, editText

        public var fileMethod: String? {
            switch self {
            case .writeText: return "write"
            case .editText: return "edit"
            case .fileSave: return "save"
            case .fileGet: return "get"
            case .fileRemove: return "remove"
            default: return nil
            }
        }

        public var maxRequestBytes: Int {
            self == .replaceItems ? GuestLocalStorageCall.maxRequestBytes : GuestLocalStorageCall.maxSingleRequestBytes
        }
    }

    public struct Replacement: Codable, Sendable {
        public struct Item: Codable, Sendable {
            public let key: String
            public let value: String
        }

        public let expected: String?
        public let remove: [String]
        public let set: [Item]

        fileprivate var hasValidArguments: Bool {
            remove.count <= 1024 && set.count <= 1024 &&
                (expected?.utf8.count ?? 0) <= 64 * 1024 &&
                remove.allSatisfy { $0.utf8.count <= 1024 } &&
                set.allSatisfy { $0.key.utf8.count <= 1024 && $0.value.utf8.count <= 64 * 1024 }
        }
    }

    public let id: UUID
    public let documentId: UUID
    public let operation: Operation
    public let key: String
    public let value: String?
    public let replacement: Replacement?
    /// DispatchTime's monotonic uptime is shared by the Renderer and Host on this machine.
    public let deadlineUptimeNanoseconds: UInt64

    public init(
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
            ?? Self.deadline(forReference: Self.referenceMutation(operation, value) != nil)
    }

    public static func deadline(forReference reference: Bool) -> UInt64 {
        let seconds = reference ? referenceEditTimeoutSeconds : timeoutSeconds
        return (DispatchTime.now() + .seconds(seconds)).uptimeNanoseconds
    }

    // Use the same envelope for the renderer watchdog and the Host dispatch.
    private static func referenceMutation(_ operation: Operation, _ value: String?) -> [String: Any]? {
        guard operation == .editText || operation == .writeText, let value, value.utf8.count <= 360_000,
              var request = try? JSONSerialization.jsonObject(with: Data(value.utf8)) as? [String: Any],
              request["action"] as? String == operation.rawValue,
              request.removeValue(forKey: "reference") as? Bool == true else { return nil }
        return request
    }

    public var referenceMutation: [String: Any]? {
        Self.referenceMutation(operation, value)
    }

    public var hasValidArguments: Bool {
        if let method = operation.fileMethod {
            guard (key.isEmpty || UUID(uuidString: key) != nil), replacement == nil, let value, value.utf8.count <= 360_000,
                  let request = try? JSONSerialization.jsonObject(with: Data(value.utf8)) as? [String: Any],
                  let action = request["action"] as? String else { return false }
            switch method {
            case "write", "edit": return action == operation.rawValue
            case "save": return ["write", "finish", "abort"].contains(action)
            case "get": return ["get", "open", "retain", "restore", "refresh"].contains(action)
            default: return action == "remove" || action == "forget"
            }
        }
        guard key.utf8.count <= 1024 && (value?.utf8.count ?? 0) <= 64 * 1024,
              (operation == .setItem) == (value != nil) else { return false }
        if operation == .replaceItems { return replacement?.hasValidArguments == true }
        return replacement == nil
    }
}

public struct GuestLocalStorageReply: Codable, Sendable {
    public enum ErrorCode: String, Codable, Sendable {
        case timeout = "local_storage_timeout"
        case outcomeUnknown = "local_storage_outcome_unknown"
        case quotaExceeded = "local_storage_quota_exceeded"
        case conflict = "local_storage_conflict"
        case requestTooLarge = "local_storage_request_too_large"
    }

    public let id: UUID
    public let value: String?
    public let error: String?
    public let errorCode: ErrorCode?

    public init(id: UUID, value: String? = nil, error: String? = nil, errorCode: ErrorCode? = nil) {
        self.id = id
        self.value = value
        self.error = error
        self.errorCode = errorCode
    }

    public static func expiredBeforeStart(id: UUID) -> Self {
        Self(
            id: id, error: "The local storage operation timed out before it started; this request made no changes.",
            errorCode: .timeout
        )
    }

    /// A missing write reply cannot prove that the database operation failed.
    public static func timedOut(_ call: GuestLocalStorageCall) -> Self {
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
