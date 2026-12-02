import Foundation

/// A renderer-owned subscription to the Service selected for one Realm tab.
public struct RealmServiceEventSubscription: Codable, Sendable {
    public static let requestEvent = "com.actrium.realmService.events.subscribe"
    public static let responseEvent = "com.actrium.realmService.events.subscribed"
    public static let cancelEvent = "com.actrium.realmService.events.unsubscribe"
    public static let eventEvent = "com.actrium.realmService.events.event"

    public static func isValidStreamID(_ streamId: String) -> Bool {
        streamId.range(of: #"\A[A-Za-z0-9_-]{1,128}\z"#, options: .regularExpression) != nil
    }

    public let id: UUID
    public let events: [String]
    public let streamId: String?

    public init(id: UUID, events: [String] = [], streamId: String? = nil) {
        self.id = id
        self.events = events
        self.streamId = streamId
    }
}

public struct RealmServiceEvent: Codable, Sendable {
    public let subscriptionId: UUID
    public let event: String
    public let payload: Data
    public let sequence: UInt64?
    public let failure: RealmServiceFailure?

    public init(
        subscriptionId: UUID, event: String, payload: Data,
        sequence: UInt64? = nil, failure: RealmServiceFailure? = nil
    ) {
        self.subscriptionId = subscriptionId
        self.event = event
        self.payload = payload
        self.sequence = sequence
        self.failure = failure
    }
}

public struct RealmServiceEventReply: Codable, Sendable {
    public let id: UUID
    public let failure: RealmServiceFailure?

    public init(id: UUID, failure: RealmServiceFailure? = nil) {
        self.id = id
        self.failure = failure
    }
}


public struct RealmServiceReplyChunk: Codable, Sendable {
    public static let eventName = "realmServiceStreamChunk"
    public static let maxPayloadBytes = GuestFileImportCall.maxBytes

    public let subscriptionId: UUID
    public let streamId: String
    public let sequence: UInt64
    public let payloadBase64: String
    public let failure: RealmServiceFailure?

    public init(subscriptionId: UUID, streamId: String, sequence: UInt64, payload: Data, failure: RealmServiceFailure?) {
        self.subscriptionId = subscriptionId
        self.streamId = streamId
        self.sequence = sequence
        self.payloadBase64 = payload.base64EncodedString()
        self.failure = failure
    }
}
