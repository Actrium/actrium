import ActriumCore
import CryptoKit
import Foundation
import Security
import Synchronization
import Testing
@testable import Actrium

@MainActor
struct GuestStorageKeychainTests {
    @Test func guestStartsWithAnEncryptedDatabaseAndLeavesThePlaintextFilesAlone() async throws {
        let directory = try temporaryProfile()
        defer { try? FileManager.default.removeItem(at: directory) }
        let legacy = GuestLocalStorage(path: directory.appendingPathComponent("guest-local-storage.sqlite").path)
        let split = GuestLocalStorage.newSplit(
            path: directory.appendingPathComponent("guest-storage.sqlite").path, publisher: legacy
        )
        try legacy.setItem(origin: "guest", key: "key", value: "legacy")
        try split.setItem(origin: "guest", key: "key", value: "split")

        let keychain = InMemoryGuestStorageKeychain()
        let database = GuestStorageDatabase(profileDirectory: directory, keychain: keychain)
        #expect(try await read(database) == nil)
        try await write(database)
        let reopened = GuestStorageDatabase(profileDirectory: directory, keychain: keychain)
        #expect(try await read(reopened) == "encrypted")
        #expect(try legacy.getItem(origin: "guest", key: "key") == "legacy")
        #expect(try split.getItem(origin: "guest", key: "key") == "split")
    }

    @Test func missingWrongOrUnavailableKeyPreservesAnExistingDatabase() async throws {
        let directory = try temporaryProfile()
        defer { try? FileManager.default.removeItem(at: directory) }
        let keychain = InMemoryGuestStorageKeychain()
        try await write(GuestStorageDatabase(profileDirectory: directory, keychain: keychain))
        let file = directory.appendingPathComponent("guest-storage-encrypted.sqlite")
        let bytes = try Data(contentsOf: file)
        let reopened = GuestStorageDatabase(profileDirectory: directory, keychain: InMemoryGuestStorageKeychain())
        await #expect(throws: GuestStorageKeyError.missing) { try await read(reopened) }
        let unavailable = GuestStorageDatabase(
            profileDirectory: directory, keychain: InMemoryGuestStorageKeychain(failure: .unavailable(errSecNotAvailable))
        )
        await #expect(throws: GuestStorageKeyError.unavailable(errSecNotAvailable)) { try await read(unavailable) }
        let wrong = GuestStorageDatabase(
            profileDirectory: directory, keychain: InMemoryGuestStorageKeychain(fallback: Data(repeating: 19, count: 32))
        )
        await #expect(throws: GuestLocalStorageError.DatabaseUnlockFailed(
            message: "The local storage database could not be unlocked."
        )) { try await read(wrong) }
        #expect(try Data(contentsOf: file) == bytes)
        #expect(try await read(GuestStorageDatabase(profileDirectory: directory, keychain: keychain)) == "encrypted")
    }

    @Test func failingToPersistAKeyDoesNotCreateTheDatabase() async throws {
        let directory = try temporaryProfile()
        defer { try? FileManager.default.removeItem(at: directory) }
        let keychain = InMemoryGuestStorageKeychain(addFailure: .unavailable(errSecNotAvailable))
        let database = GuestStorageDatabase(profileDirectory: directory, keychain: keychain)
        await #expect(throws: GuestStorageKeyError.unavailable(errSecNotAvailable)) { try await write(database) }
        #expect(try FileManager.default.contentsOfDirectory(atPath: directory.path).isEmpty)
    }

    @Test func concurrentOpenersUseTheSamePersistedKey() async throws {
        let directory = try temporaryProfile()
        defer { try? FileManager.default.removeItem(at: directory) }
        let keychain = InMemoryGuestStorageKeychain()
        let first = GuestStorageDatabase(profileDirectory: directory, keychain: keychain)
        let second = GuestStorageDatabase(profileDirectory: directory, keychain: keychain)
        async let firstWrite: Void = write(first)
        async let secondRead = read(second)
        _ = try await (firstWrite, secondRead)
        #expect(try await read(second) == "encrypted")
    }

    @Test func systemKeychainPrefersDataProtectionAndMigratesLegacyKey() throws {
        let account = "test-profile"
        let legacyKey = Data(repeating: 7, count: 32)
        let stores = MockKeychainStores(legacy: [account: legacyKey])

        let keychain = SystemGuestStorageKeychain(
            copyMatching: { query, result in
                let dict = query as NSDictionary
                let useDP = (dict[kSecUseDataProtectionKeychain as String] as? Bool) == true
                let acc = dict[kSecAttrAccount as String] as? String ?? ""
                if let value = stores.read(account: acc, dataProtection: useDP) {
                    result?.pointee = value as CFData
                    return errSecSuccess
                }
                return errSecItemNotFound
            },
            addItem: { query, _ in
                let dict = query as NSDictionary
                let useDP = (dict[kSecUseDataProtectionKeychain as String] as? Bool) == true
                let acc = dict[kSecAttrAccount as String] as? String ?? ""
                let value = dict[kSecValueData as String] as? Data ?? Data()
                return stores.add(value, account: acc, dataProtection: useDP)
            }
        )

        // Reads legacy key and migrates it into the Data Protection Keychain.
        #expect(try keychain.key(for: account) == legacyKey)
        #expect(stores.read(account: account, dataProtection: true) == legacyKey)

        // Adding a new account writes to Data Protection Keychain, not Legacy.
        let freshKey = Data(repeating: 9, count: 32)
        #expect(try keychain.add(freshKey, for: "fresh-profile") == true)
        #expect(stores.read(account: "fresh-profile", dataProtection: true) == freshKey)
        #expect(stores.read(account: "fresh-profile", dataProtection: false) == nil)
    }

    @Test func systemKeychainFallsBackToLegacyWhenEntitlementMissing() throws {
        let account = "unsigned-profile"
        let key = Data(repeating: 11, count: 32)
        let stores = MockKeychainStores()

        let keychain = SystemGuestStorageKeychain(
            copyMatching: { query, result in
                let dict = query as NSDictionary
                if (dict[kSecUseDataProtectionKeychain as String] as? Bool) == true {
                    return errSecMissingEntitlement
                }
                let acc = dict[kSecAttrAccount as String] as? String ?? ""
                if let value = stores.read(account: acc, dataProtection: false) {
                    result?.pointee = value as CFData
                    return errSecSuccess
                }
                return errSecItemNotFound
            },
            addItem: { query, _ in
                let dict = query as NSDictionary
                if (dict[kSecUseDataProtectionKeychain as String] as? Bool) == true {
                    return errSecMissingEntitlement
                }
                let acc = dict[kSecAttrAccount as String] as? String ?? ""
                let value = dict[kSecValueData as String] as? Data ?? Data()
                return stores.add(value, account: acc, dataProtection: false)
            }
        )

        #expect(try keychain.add(key, for: account) == true)
        #expect(try keychain.key(for: account) == key)
    }

    @Test func systemKeychainFallsBackToLegacyWhenMigrationWriteLacksEntitlement() async throws {
        let directory = try temporaryProfile()
        defer { try? FileManager.default.removeItem(at: directory) }
        let stores = MockKeychainStores()

        let makeUnprovisionedKeychain = {
            SystemGuestStorageKeychain(
                copyMatching: { query, result in
                    let dict = query as NSDictionary
                    let useDP = (dict[kSecUseDataProtectionKeychain as String] as? Bool) == true
                    if useDP {
                        // On macOS, builds without keychain-access-groups can receive
                        // errSecItemNotFound on Data Protection lookups and only get
                        // errSecMissingEntitlement when attempting to write.
                        return errSecItemNotFound
                    }
                    let acc = dict[kSecAttrAccount as String] as? String ?? ""
                    if let value = stores.read(account: acc, dataProtection: false) {
                        result?.pointee = value as CFData
                        return errSecSuccess
                    }
                    return errSecItemNotFound
                },
                addItem: { query, _ in
                    let dict = query as NSDictionary
                    if (dict[kSecUseDataProtectionKeychain as String] as? Bool) == true {
                        return errSecMissingEntitlement
                    }
                    let acc = dict[kSecAttrAccount as String] as? String ?? ""
                    let value = dict[kSecValueData as String] as? Data ?? Data()
                    return stores.add(value, account: acc, dataProtection: false)
                }
            )
        }

        // First launch writes a new encrypted database with the key persisted in Legacy Keychain.
        let initial = GuestStorageDatabase(profileDirectory: directory, keychain: makeUnprovisionedKeychain())
        try await write(initial)

        // Relaunch without Data Protection entitlement reopens the existing encrypted database
        // using the legacy key without replacing it.
        let account = Data(SHA256.hash(data: Data(directory.resolvingSymlinksInPath().path.utf8))).base64EncodedString()
        let savedLegacyKey = try #require(stores.read(account: account, dataProtection: false))

        let reopenedKeychain = makeUnprovisionedKeychain()
        #expect(try reopenedKeychain.key(for: account) == savedLegacyKey)

        let reopened = GuestStorageDatabase(profileDirectory: directory, keychain: reopenedKeychain)
        #expect(try await read(reopened) == "encrypted")
        #expect(stores.read(account: account, dataProtection: false) == savedLegacyKey)
        #expect(stores.read(account: account, dataProtection: true) == nil)
    }

    @Test func systemKeychainMigrationSurfacesWriteFailures() {
        let account = "migrate-fail-profile"
        let legacyKey = Data(repeating: 13, count: 32)
        let stores = MockKeychainStores(legacy: [account: legacyKey])

        let keychain = SystemGuestStorageKeychain(
            copyMatching: { query, result in
                let dict = query as NSDictionary
                let useDP = (dict[kSecUseDataProtectionKeychain as String] as? Bool) == true
                let acc = dict[kSecAttrAccount as String] as? String ?? ""
                if let value = stores.read(account: acc, dataProtection: useDP) {
                    result?.pointee = value as CFData
                    return errSecSuccess
                }
                return errSecItemNotFound
            },
            addItem: { _, _ in
                errSecInteractionNotAllowed
            }
        )

        #expect(throws: GuestStorageKeyError.unavailable(errSecInteractionNotAllowed)) {
            _ = try keychain.key(for: account)
        }
    }

    @Test func systemKeychainMigrationHandlesDuplicateAndRejectsConflict() throws {
        let account = "duplicate-profile"
        let legacyKey = Data(repeating: 15, count: 32)
        let conflictingKey = Data(repeating: 16, count: 32)

        // Duplicate with identical key succeeds after re-read.
        let matchingStores = MockKeychainStores(legacy: [account: legacyKey])
        let matchingKeychain = SystemGuestStorageKeychain(
            copyMatching: { query, result in
                let dict = query as NSDictionary
                let useDP = (dict[kSecUseDataProtectionKeychain as String] as? Bool) == true
                let acc = dict[kSecAttrAccount as String] as? String ?? ""
                if let value = matchingStores.read(account: acc, dataProtection: useDP) {
                    result?.pointee = value as CFData
                    return errSecSuccess
                }
                return errSecItemNotFound
            },
            addItem: { query, _ in
                let dict = query as NSDictionary
                let acc = dict[kSecAttrAccount as String] as? String ?? ""
                _ = matchingStores.add(legacyKey, account: acc, dataProtection: true)
                return errSecDuplicateItem
            }
        )
        #expect(try matchingKeychain.key(for: account) == legacyKey)

        // Duplicate with a different key in Data Protection Keychain throws.
        let conflictStores = MockKeychainStores(legacy: [account: legacyKey])
        let conflictKeychain = SystemGuestStorageKeychain(
            copyMatching: { query, result in
                let dict = query as NSDictionary
                let useDP = (dict[kSecUseDataProtectionKeychain as String] as? Bool) == true
                let acc = dict[kSecAttrAccount as String] as? String ?? ""
                if let value = conflictStores.read(account: acc, dataProtection: useDP) {
                    result?.pointee = value as CFData
                    return errSecSuccess
                }
                return errSecItemNotFound
            },
            addItem: { query, _ in
                let dict = query as NSDictionary
                let acc = dict[kSecAttrAccount as String] as? String ?? ""
                _ = conflictStores.add(conflictingKey, account: acc, dataProtection: true)
                return errSecDuplicateItem
            }
        )
        #expect(throws: GuestStorageKeyError.unavailable(errSecDuplicateItem)) {
            _ = try conflictKeychain.key(for: account)
        }
    }

    private func temporaryProfile() throws -> URL {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        return directory
    }

    private func write(_ database: GuestStorageDatabase) async throws {
        try await database.run { try $0.setItem(origin: "guest", key: "key", value: "encrypted") }
    }

    private func read(_ database: GuestStorageDatabase) async throws -> String? {
        try await database.run { try $0.getItem(origin: "guest", key: "key") }
    }
}

final class MockKeychainStores: Sendable {
    private let dpStore: Mutex<[String: Data]>
    private let legacyStore: Mutex<[String: Data]>

    init(dataProtection: [String: Data] = [:], legacy: [String: Data] = [:]) {
        dpStore = Mutex(dataProtection)
        legacyStore = Mutex(legacy)
    }

    func read(account: String, dataProtection: Bool) -> Data? {
        dataProtection ? dpStore.withLock { $0[account] } : legacyStore.withLock { $0[account] }
    }

    func add(_ key: Data, account: String, dataProtection: Bool) -> OSStatus {
        let update: (inout [String: Data]) -> OSStatus = { items in
            guard items[account] == nil else { return errSecDuplicateItem }
            items[account] = key
            return errSecSuccess
        }
        return dataProtection ? dpStore.withLock(update) : legacyStore.withLock(update)
    }
}

final class InMemoryGuestStorageKeychain: GuestStorageKeychain {
    private let items = Mutex<[String: Data]>([:])
    private let fallback: Data?
    private let failure: GuestStorageKeyError?
    private let addFailure: GuestStorageKeyError?

    init(fallback: Data? = nil, failure: GuestStorageKeyError? = nil, addFailure: GuestStorageKeyError? = nil) {
        self.fallback = fallback
        self.failure = failure
        self.addFailure = addFailure
    }

    func key(for account: String) throws -> Data? {
        if let failure { throw failure }
        return items.withLock { $0[account] ?? fallback }
    }

    func add(_ key: Data, for account: String) throws -> Bool {
        if let addFailure { throw addFailure }
        return items.withLock { items in
            guard items[account] == nil else { return false }
            items[account] = key
            return true
        }
    }
}
