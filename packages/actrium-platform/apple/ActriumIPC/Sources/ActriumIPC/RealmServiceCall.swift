import Foundation

public struct RealmServiceCall: Codable, Sendable {
    public static let requestEvent = "com.actrium.realmService.request"
    public static let responseEvent = "com.actrium.realmService.response"

    public struct Upload: Codable, Sendable {
        public enum Action: String, Codable, Sendable {
            case open, `continue`, send, close
        }

        public let action: Action
        public let reloadKey: Int
        public let id: UUID?
        public let streamId: String?
        public let chunkSize: Int?

        public init(action: Action, reloadKey: Int, id: UUID?, streamId: String?, chunkSize: Int?) {
            self.action = action
            self.reloadKey = reloadKey
            self.id = id
            self.streamId = streamId
            self.chunkSize = chunkSize
        }
    }

    public let id: UUID
    public let route: String
    public let payload: Data
    public let timeoutMs: Int
    public let upload: Upload?

    public init(id: UUID, route: String, payload: Data, timeoutMs: Int, upload: Upload? = nil) {
        self.id = id
        self.route = route
        self.payload = payload
        self.timeoutMs = timeoutMs
        self.upload = upload
    }

    public func encodedForIPC() throws -> Data {
        let encoder = JSONEncoder()
        // A 7 MiB binary file encoded as Base64 must fit in one 10 MB frame.
        encoder.outputFormatting = [.withoutEscapingSlashes]
        return try encoder.encode(self)
    }
}

public struct RealmServiceFailure: Codable, Sendable {
    public let code: String
    public let message: String
    public let domain: String?
    public let details: [String: String]?

    public init(code: String, message: String, domain: String? = nil, details: [String: String]? = nil) {
        self.code = code
        self.message = message
        self.domain = domain
        self.details = details
    }

    public init(error: Error) {
        let source = error as NSError
        let details = source.userInfo.mapValues { $0 as? String ?? String(reflecting: $0) }
        self.init(code: String(source.code), message: source.localizedDescription, domain: source.domain, details: details)
    }
}

public struct RealmServiceReply: Codable, Sendable {
    public let id: UUID
    public let payload: Data?
    public let uploadId: UUID?
    public let error: String?
    public let failure: RealmServiceFailure?

    public init(id: UUID, payload: Data? = nil, error: String? = nil, uploadId: UUID? = nil) {
        self.id = id
        self.payload = payload
        self.uploadId = uploadId
        self.error = error
        self.failure = nil
    }

    public init(id: UUID, failure: RealmServiceFailure) {
        self.id = id
        self.payload = nil
        self.uploadId = nil
        self.error = failure.message
        self.failure = failure
    }
}
