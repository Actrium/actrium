import Foundation
import Security

nonisolated enum GuestStorageKeyError: LocalizedError, Equatable {
    case missing
    case unavailable(OSStatus)
    case generationFailed(OSStatus)

    var errorDescription: String? {
        switch self {
        case .missing:
            "The saved local storage key is missing from Keychain."
        case .unavailable(errSecInteractionNotAllowed), .unavailable(errSecAuthFailed), .unavailable(errSecUserCanceled):
            "Local storage could not access Keychain. Unlock Keychain or authorize access and try again."
        case .unavailable:
            "Keychain is unavailable for local storage."
        case .generationFailed:
            "A local storage key could not be generated."
        }
    }
}

nonisolated protocol GuestStorageKeychain: Sendable {
    func key(for account: String) throws -> Data?
    func add(_ key: Data, for account: String) throws -> Bool
}

nonisolated struct SystemGuestStorageKeychain: GuestStorageKeychain {
    typealias CopyMatching = @Sendable (CFDictionary, UnsafeMutablePointer<CFTypeRef?>?) -> OSStatus
    typealias AddItem = @Sendable (CFDictionary, UnsafeMutablePointer<CFTypeRef?>?) -> OSStatus

    private let copyMatching: CopyMatching
    private let addItem: AddItem

    init(
        copyMatching: @escaping CopyMatching = SecItemCopyMatching,
        addItem: @escaping AddItem = SecItemAdd
    ) {
        self.copyMatching = copyMatching
        self.addItem = addItem
    }

    private func query(account: String, useDataProtection: Bool) -> [String: Any] {
        var attributes: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "io.actrium.guest-storage",
            kSecAttrAccount as String: account,
        ]
        if useDataProtection {
            attributes[kSecUseDataProtectionKeychain as String] = true
        }
        return attributes
    }

    private func readKey(for account: String, useDataProtection: Bool) -> (OSStatus, Data?) {
        var attributes = query(account: account, useDataProtection: useDataProtection)
        attributes[kSecReturnData as String] = true
        attributes[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = copyMatching(attributes as CFDictionary, &result)
        return (status, result as? Data)
    }

    private func addKey(_ key: Data, for account: String, useDataProtection: Bool) -> OSStatus {
        var attributes = query(account: account, useDataProtection: useDataProtection)
        attributes[kSecValueData as String] = key
        if useDataProtection {
            attributes[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        }
        return addItem(attributes as CFDictionary, nil)
    }

    private func validateKey(_ data: Data?) throws -> Data {
        guard let key = data, key.count == 32 else {
            throw GuestStorageKeyError.unavailable(errSecDecode)
        }
        return key
    }

    func key(for account: String) throws -> Data? {
        // Prefer the Data Protection Keychain so signed builds do not trigger
        // Legacy Login Keychain password prompts when the code signature changes.
        let (status, data) = readKey(for: account, useDataProtection: true)
        switch status {
        case errSecSuccess:
            return try validateKey(data)
        case errSecItemNotFound:
            // Migrate any pre-existing key from the Legacy Login Keychain so
            // existing profiles keep access to their encrypted database.
            let (legacyStatus, legacyData) = readKey(for: account, useDataProtection: false)
            switch legacyStatus {
            case errSecSuccess:
                let key = try validateKey(legacyData)
                let migrateStatus = addKey(key, for: account, useDataProtection: true)
                switch migrateStatus {
                case errSecSuccess:
                    return key
                case errSecMissingEntitlement:
                    // Local builds without keychain-access-groups can receive
                    // errSecItemNotFound on the Data Protection lookup and only
                    // see errSecMissingEntitlement when attempting to write.
                    return key
                case errSecDuplicateItem:
                    let (rereadStatus, rereadData) = readKey(for: account, useDataProtection: true)
                    guard rereadStatus == errSecSuccess else {
                        throw GuestStorageKeyError.unavailable(rereadStatus)
                    }
                    let existingKey = try validateKey(rereadData)
                    guard existingKey == key else {
                        throw GuestStorageKeyError.unavailable(errSecDuplicateItem)
                    }
                    return existingKey
                default:
                    throw GuestStorageKeyError.unavailable(migrateStatus)
                }
            case errSecItemNotFound:
                return nil
            default:
                throw GuestStorageKeyError.unavailable(legacyStatus)
            }
        case errSecMissingEntitlement:
            // Unsigned / ad-hoc builds lack keychain-access-groups; fall back
            // to the Legacy Login Keychain.
            let (legacyStatus, legacyData) = readKey(for: account, useDataProtection: false)
            switch legacyStatus {
            case errSecSuccess:
                return try validateKey(legacyData)
            case errSecItemNotFound:
                return nil
            default:
                throw GuestStorageKeyError.unavailable(legacyStatus)
            }
        default:
            throw GuestStorageKeyError.unavailable(status)
        }
    }

    func add(_ key: Data, for account: String) throws -> Bool {
        switch addKey(key, for: account, useDataProtection: true) {
        case errSecSuccess:
            return true
        case errSecDuplicateItem:
            return false
        case errSecMissingEntitlement:
            switch addKey(key, for: account, useDataProtection: false) {
            case errSecSuccess: return true
            case errSecDuplicateItem: return false
            case let status: throw GuestStorageKeyError.unavailable(status)
            }
        case let status:
            throw GuestStorageKeyError.unavailable(status)
        }
    }
}
