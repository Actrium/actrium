import enum ActrBindings.RealmMembershipError
import ActriumCore
import Foundation

enum ActrOpenFailure: String, Error {
    case invalidLink = "ACTR_LINK_INVALID"
    case realmRetired = "ACTR_REALM_RETIRED"
    case instanceNotFound = "ACTR_INSTANCE_NOT_FOUND"
    case realmUnverified = "ACTR_REALM_UNVERIFIED"
    case inviteRequired = "ACTR_INVITE_REQUIRED"
    case inviteUsed = "ACTR_INVITE_USED"
    case inviteExpired = "ACTR_INVITE_EXPIRED"
    case inviteRevoked = "ACTR_INVITE_REVOKED"
    case inviteRealmMismatch = "ACTR_INVITE_REALM_MISMATCH"
    case admissionFailed = "ACTR_REALM_ADMISSION_FAILED"
    case packageNotFound = "PACKAGE_NOT_FOUND"
    case invalidPackage = "PACKAGE_INVALID"
    case downloadFailed = "PACKAGE_DOWNLOAD_FAILED"
    case packageTooLarge = "PACKAGE_TOO_LARGE"
    case signatureInvalid = "PACKAGE_SIGNATURE_INVALID"
    case digestMismatch = "PACKAGE_DIGEST_MISMATCH"
    case verificationFailed = "FRONT_VERIFICATION_FAILED"
    case publisherIdentityChanged = "PUBLISHER_IDENTITY_CHANGED"
    case publisherUnverified = "PUBLISHER_UNVERIFIED"
    case storageFailed = "ACTR_STORAGE_FAILED"
    case unknown = "ACTR_OPEN_FAILED"

    init(_ error: Error, fallback: Self = .unknown) {
        switch error {
        case let failure as Self: self = failure
        case RealmMembershipError.Rejected(_, "invite_used"): self = .inviteUsed
        case RealmMembershipError.Rejected(_, "invite_expired"): self = .inviteExpired
        case RealmMembershipError.Rejected(_, "invite_revoked"): self = .inviteRevoked
        case RealmMembershipError.Rejected(_, "invite_realm_mismatch"): self = .inviteRealmMismatch
        case is RealmMembershipError: self = .admissionFailed
        case is AppleActrPackageSignatureError: self = .signatureInvalid
        case is ActrPackageVerificationError: self = .verificationFailed
        case ActrPackageDownloadError.sizeExceeded: self = .packageTooLarge
        case is URLError, is ActrPackageDownloadError: self = .downloadFailed
        case CoreError.UriSchemeInvalid, CoreError.UriDomainInvalid, CoreError.UriLabelInvalid,
             CoreError.UriLegacyForm, CoreError.UriLocalRealmForeign:
            self = .invalidLink
        case CoreError.AuthorityDescriptorInvalid, CoreError.AppProfileInvalid:
            self = .realmUnverified
        case CoreError.RealmRetired: self = .realmRetired
        case ActrServiceInstanceError.instanceNotFound: self = .instanceNotFound
        case ActrServiceInstanceError.digestMismatch: self = .digestMismatch
        case GuestLocalStorageError.IdentityChanged: self = .publisherIdentityChanged
        case GuestLocalStorageError.InvalidPublisher: self = .publisherUnverified
        case GuestLocalStorageError.DatabaseFailure, GuestLocalStorageError.EncryptionUnavailable,
             GuestLocalStorageError.DatabaseUnlockFailed, GuestStorageDatabaseError.busy, is GuestStorageKeyError:
            self = .storageFailed
        default: self = fallback
        }
    }
}
