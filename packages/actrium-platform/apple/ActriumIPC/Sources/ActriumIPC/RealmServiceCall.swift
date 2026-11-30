import Foundation

public struct RealmServiceCall: Codable, Sendable {
    public static let requestEvent = "com.actrium.realmService.request"
    public static let responseEvent = "com.actrium.realmService.response"
    public static let maxStreamChunkBytes = GuestFileImportCall.maxBytes
    public static let maxStreamChunkBase64Bytes = maxBase64Bytes(for: maxStreamChunkBytes)

    public static func maxBase64Bytes(for maxBytes: Int) -> Int {
        (maxBytes + 2) / 3 * 4
    }

    public static func isValidStreamID(_ id: String) -> Bool {
        id.range(of: #"\A[A-Za-z0-9_-]{1,128}\z"#, options: .regularExpression) != nil
    }

    public let id: UUID
    public let route: String
    public let payloadBase64: String
    public let timeoutMs: Int
    public let streamChunk: StreamChunk?
    public let streamDeadlineUptimeNanoseconds: UInt64?

    private enum CodingKeys: String, CodingKey {
        case id, route, timeoutMs, streamChunk, streamDeadlineUptimeNanoseconds
        case payloadBase64 = "payload"
    }

    public struct StreamChunk: Codable, Sendable {
        public let id: String
        public let sequence: UInt64

        public init(id: String, sequence: UInt64) {
            self.id = id
            self.sequence = sequence
        }
    }

    public init(id: UUID, route: String, payload: Data, timeoutMs: Int, streamChunk: StreamChunk? = nil) {
        self.init(
            id: id, route: route, payloadBase64: payload.base64EncodedString(), timeoutMs: timeoutMs, streamChunk: streamChunk
        )
    }

    public init(
        id: UUID, route: String, payloadBase64: String, timeoutMs: Int, streamChunk: StreamChunk? = nil,
        streamDeadlineUptimeNanoseconds: UInt64? = nil
    ) {
        self.id = id
        self.route = route
        self.payloadBase64 = payloadBase64
        self.timeoutMs = timeoutMs
        self.streamChunk = streamChunk
        self.streamDeadlineUptimeNanoseconds = streamDeadlineUptimeNanoseconds
    }

    func withStreamDeadline(_ deadline: DispatchTime) -> Self {
        guard streamChunk != nil else { return self }
        return Self(id: id, route: route, payloadBase64: payloadBase64, timeoutMs: timeoutMs,
                    streamChunk: streamChunk, streamDeadlineUptimeNanoseconds: deadline.uptimeNanoseconds)
    }

    public func remainingStreamTimeoutMs(now: DispatchTime = .now()) -> UInt64 {
        guard timeoutMs > 0 else { return 0 }
        guard let end = streamDeadlineUptimeNanoseconds else { return UInt64(timeoutMs) }
        guard end > now.uptimeNanoseconds else { return 0 }
        return min(UInt64(timeoutMs), (end - now.uptimeNanoseconds) / 1_000_000)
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
    public let error: String?
    public let failure: RealmServiceFailure?

    public init(id: UUID, payload: Data? = nil, error: String? = nil) {
        self.id = id
        self.payload = payload
        self.error = error
        self.failure = nil
    }

    public init(id: UUID, failure: RealmServiceFailure) {
        self.id = id
        self.payload = nil
        self.error = failure.message
        self.failure = failure
    }
}
