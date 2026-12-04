import Foundation

public struct RealmDiscoveryRequest: Codable, Sendable {
    public static let requestEvent = "com.actrium.realmDiscovery.request"
    public static let responseEvent = "com.actrium.realmDiscovery.response"
    public static let timeout: TimeInterval = 30
    public static let graphTimeout: TimeInterval = 60
    public static let assuranceTimeout: TimeInterval = 9

    public enum Operation: Codable, Sendable {
        case listTabs
        case discover(sourceTabId: UUID, sourceBindingId: UUID)
        case getApplicationAssurance(scope: RealmDiscoveryAssuranceScope)
        case queryActrAssuranceDetail(
            scope: RealmDiscoveryAssuranceScope, reviewId: UUID, actrId: String, expectedStateDigestHex: String
        )
    }

    public let id: UUID
    public let operation: Operation

    public init(id: UUID, operation: Operation) {
        self.id = id
        self.operation = operation
    }
}

public struct RealmDiscoveryTab: Codable, Sendable {
    public let tabId: UUID
    public let bindingId: UUID
    public let title: String
    public let realm: String

    public init(tabId: UUID, bindingId: UUID, title: String, realm: String) {
        self.tabId = tabId
        self.bindingId = bindingId
        self.title = title
        self.realm = realm
    }
}

public struct RealmDiscoverySnapshot: Codable, Equatable, Sendable {
    public let realm: String
    public let frontType: String
    public let frontId: String?
    public let serviceType: String
    public let serviceId: String?
    public let dependencies: [RealmDiscoveryDependency]
    public let discoveryId: UUID?

    public init(
        realm: String, frontType: String, frontId: String?,
        serviceType: String, serviceId: String?, dependencies: [RealmDiscoveryDependency], discoveryId: UUID? = nil
    ) {
        self.realm = realm
        self.frontType = frontType
        self.frontId = frontId
        self.serviceType = serviceType
        self.serviceId = serviceId
        self.dependencies = dependencies
        self.discoveryId = discoveryId
    }
}

public struct RealmDiscoveryDependency: Codable, Equatable, Sendable {
    public let alias: String
    public let actrType: String
    public let actrId: String?
    public let errorMessage: String?

    public init(alias: String, actrType: String, actrId: String?, errorMessage: String?) {
        self.alias = alias
        self.actrType = actrType
        self.actrId = actrId
        self.errorMessage = errorMessage
    }
}

public enum RealmDiscoveryProgress: Codable, Equatable, Sendable {
    case profile(RealmDiscoverySnapshot)
    case connected(frontId: String, serviceId: String)
    case dependencies([RealmDiscoveryDependency])
}

public struct RealmDiscoveryReply: Codable, Sendable {
    public enum Payload: Codable, Sendable {
        case tabs([RealmDiscoveryTab])
        case progress(RealmDiscoveryProgress)
        case snapshot(RealmDiscoverySnapshot)
        case assurance(RealmDiscoveryAssuranceReview)
        case assuranceDetail(RealmDiscoveryAssuranceDetail)
        case failure(RealmServiceFailure)
    }

    public let id: UUID
    public let payload: Payload

    public init(id: UUID, payload: Payload) {
        self.id = id
        self.payload = payload
    }
}

public struct RealmDiscoveryAssuranceScope: Codable, Equatable, Sendable {
    public let tabId: UUID
    public let sourceTabId: UUID
    public let sourceBindingId: UUID
    public let discoveryId: UUID

    public init(tabId: UUID, sourceTabId: UUID, sourceBindingId: UUID, discoveryId: UUID) {
        self.tabId = tabId
        self.sourceTabId = sourceTabId
        self.sourceBindingId = sourceBindingId
        self.discoveryId = discoveryId
    }
}

public struct RealmDiscoveryAssuranceFinding: Codable, Sendable {
    public let code: String
    public let result: String
    public let capabilityId: String?
}

public struct RealmDiscoveryApplicationHealth: Codable, Sendable {
    public let status: String
    public let unavailableCode: String?
    public let validUntilMs: UInt64?

    public init(unavailableCode: String) {
        self.status = "UNVERIFIED"
        self.unavailableCode = unavailableCode
        self.validUntilMs = nil
    }
}

public struct RealmDiscoveryActrHealth: Codable, Sendable {
    public let actrId: String
    public let stateDigestHex: String?
    public let status: String
    public let findings: [RealmDiscoveryAssuranceFinding]
    public let unavailableCode: String?
    public let validUntilMs: UInt64?
}

public struct RealmDiscoveryAssuranceReview: Codable, Sendable {
    public let source: RealmDiscoveryAssuranceScope
    public let reviewId: UUID
    public let application: RealmDiscoveryApplicationHealth?
    public let rows: [RealmDiscoveryActrHealth]

    public init(
        source: RealmDiscoveryAssuranceScope, reviewId: UUID,
        application: RealmDiscoveryApplicationHealth?, rows: [RealmDiscoveryActrHealth]
    ) {
        self.source = source
        self.reviewId = reviewId
        self.application = application
        self.rows = rows
    }
}

public struct RealmDiscoveryAssuranceEvidence: Codable, Sendable {
    public struct Capability: Codable, Sendable {
        public let id: String
        public let optional: Bool
    }
    public let actrId: String
    public let stateDigestHex: String
    public let verifierUrl: String
    public let expiresAtMs: UInt64
    public let findings: [RealmDiscoveryAssuranceFinding]
    public let workloadProfile: String
    public let workloadVersion: String?
    public let requestedCapabilities: [Capability]
    public let components: [String]
}

public struct RealmDiscoveryAssuranceDetail: Codable, Sendable {
    public let reviewId: UUID
    public let evidence: RealmDiscoveryAssuranceEvidence

    public init(reviewId: UUID, evidence: RealmDiscoveryAssuranceEvidence) {
        self.reviewId = reviewId
        self.evidence = evidence
    }
}
