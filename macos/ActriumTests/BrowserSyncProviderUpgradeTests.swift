import Foundation
import Testing
@testable import Actrium

@MainActor
@Suite("BrowserSyncProviderSettingsStore Upgrade Migration")
struct BrowserSyncProviderUpgradeTests {
    private static let bookmarkKey = "com.actrium.actro.browserSync.providerFolderBookmark"

    @Test("Migrates local-folder bookmark from legacy io.actrium.actro defaults domain")
    func migratesLegacyBookmarkBeforeFirstSync() throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("actrium-sync-upgrade-\(UUID().uuidString)", isDirectory: true)
        let syncFolder = tempDir.appendingPathComponent("SyncFolder", isDirectory: true)
        try FileManager.default.createDirectory(at: syncFolder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let settingsURL = tempDir.appendingPathComponent("browser-sync-provider.json")
        let existingJSON = """
        {
          "version": 1,
          "providerKind": "localFolder",
          "localFolderRootPath": "\(syncFolder.path)",
          "scope": "default",
          "deviceId": "device-upgrade-test",
          "membershipJoinedAtUnixSeconds": 1700000000,
          "savedAtUnixSeconds": 1700000000
        }
        """
        try existingJSON.write(to: settingsURL, atomically: true, encoding: .utf8)

        let newSuiteName = "io.actrium.macos.test.\(UUID().uuidString)"
        let legacySuiteName = "io.actrium.legacy-test.\(UUID().uuidString)"
        let newDefaults = try #require(UserDefaults(suiteName: newSuiteName))
        let legacyDefaults = try #require(UserDefaults(suiteName: legacySuiteName))
        defer {
            newDefaults.removePersistentDomain(forName: newSuiteName)
            legacyDefaults.removePersistentDomain(forName: legacySuiteName)
        }

        // Bookmark exists only in the legacy domain (pre-bundle-ID-rename).
        let bookmarkData = try syncFolder.bookmarkData(
            options: .withSecurityScope,
            includingResourceValuesForKeys: nil,
            relativeTo: nil
        )
        legacyDefaults.set(bookmarkData, forKey: Self.bookmarkKey)
        #expect(newDefaults.data(forKey: Self.bookmarkKey) == nil)

        let store = BrowserSyncProviderSettingsStore(
            fileURL: settingsURL,
            userDefaults: newDefaults,
            legacyBookmarkDefaults: legacyDefaults,
            deviceIdentifierProvider: { "device-upgrade-test" }
        )

        let loaded = store.load()
        #expect(loaded.isConfigured)
        #expect(loaded.localFolderRootPath == syncFolder.path)

        let resolvedURL = store.resolveRootURL()
        #expect(resolvedURL?.standardizedFileURL == syncFolder.standardizedFileURL)
        #expect(newDefaults.data(forKey: Self.bookmarkKey) != nil)
    }

    @Test("Unresolvable bookmark after upgrade routes to blocked reauthorization")
    func unresolvableBookmarkRequestsReauthorization() throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("actrium-sync-reauth-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let settingsURL = tempDir.appendingPathComponent("browser-sync-provider.json")
        let existingJSON = """
        {
          "version": 1,
          "providerKind": "localFolder",
          "localFolderRootPath": "\(tempDir.path)",
          "scope": "default",
          "deviceId": "device-reauth-test",
          "savedAtUnixSeconds": 1700000000
        }
        """
        try existingJSON.write(to: settingsURL, atomically: true, encoding: .utf8)

        let newSuiteName = "io.actrium.macos.test.\(UUID().uuidString)"
        let legacySuiteName = "io.actrium.legacy-test.\(UUID().uuidString)"
        let newDefaults = try #require(UserDefaults(suiteName: newSuiteName))
        let legacyDefaults = try #require(UserDefaults(suiteName: legacySuiteName))
        defer {
            newDefaults.removePersistentDomain(forName: newSuiteName)
            legacyDefaults.removePersistentDomain(forName: legacySuiteName)
        }

        // Corrupt/unresolvable bookmark in the legacy domain.
        legacyDefaults.set(Data("invalid-bookmark".utf8), forKey: Self.bookmarkKey)

        let store = BrowserSyncProviderSettingsStore(
            fileURL: settingsURL,
            userDefaults: newDefaults,
            legacyBookmarkDefaults: legacyDefaults,
            deviceIdentifierProvider: { "device-reauth-test" }
        )

        let settings = store.load()
        #expect(settings.isConfigured)
        #expect(store.resolveRootURL() == nil)

        let plan = BrowserSyncProviderConnectionPlanner.plan(
            settings: settings,
            lastProviderErrorKind: "unauthorized",
            retryAttempt: 0,
            observedAtUnixSeconds: 1700000100
        )
        #expect(plan.routing == .blocked)
        #expect((plan.connectionPolicy?["classification"] as? String) == "authExpired")
    }

    @Test("Migrates sync device ID from legacy defaults domain for both server and local-folder sync")
    func migratesLegacyDeviceIdAcrossBothSyncPaths() throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("actrium-sync-deviceid-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let newSuiteName = "io.actrium.macos.test.\(UUID().uuidString)"
        let legacySuiteName = "io.actrium.legacy-test.\(UUID().uuidString)"
        let newDefaults = try #require(UserDefaults(suiteName: newSuiteName))
        let legacyDefaults = try #require(UserDefaults(suiteName: legacySuiteName))
        defer {
            newDefaults.removePersistentDomain(forName: newSuiteName)
            legacyDefaults.removePersistentDomain(forName: legacySuiteName)
        }

        let expectedDeviceId = "device-legacy-primary-123"
        legacyDefaults.set(expectedDeviceId, forKey: BrowserSyncCredentialsProvider.deviceIdKey)
        #expect(newDefaults.string(forKey: BrowserSyncCredentialsProvider.deviceIdKey) == nil)

        // Server sync path resolves credentials before any bookmark resolution.
        let credentialsProvider = BrowserSyncCredentialsProvider(
            userDefaults: newDefaults,
            legacyUserDefaults: legacyDefaults
        )
        #expect(credentialsProvider.deviceIdentifier() == expectedDeviceId)
        #expect(newDefaults.string(forKey: BrowserSyncCredentialsProvider.deviceIdKey) == expectedDeviceId)

        // Local-folder settings store (both existing JSON and missing JSON) retains the same ID.
        let existingSettingsURL = tempDir.appendingPathComponent("existing-provider.json")
        let existingJSON = """
        {
          "version": 1,
          "providerKind": "localFolder",
          "localFolderRootPath": "\(tempDir.path)",
          "scope": "default",
          "deviceId": "\(expectedDeviceId)",
          "savedAtUnixSeconds": 1700000000
        }
        """
        try existingJSON.write(to: existingSettingsURL, atomically: true, encoding: .utf8)
        let existingStore = BrowserSyncProviderSettingsStore(
            fileURL: existingSettingsURL,
            userDefaults: newDefaults,
            legacyBookmarkDefaults: legacyDefaults,
            deviceIdentifierProvider: { credentialsProvider.deviceIdentifier() }
        )
        #expect(existingStore.load().deviceId == expectedDeviceId)

        let freshStore = BrowserSyncProviderSettingsStore(
            fileURL: tempDir.appendingPathComponent("missing-provider.json"),
            userDefaults: newDefaults,
            legacyBookmarkDefaults: legacyDefaults,
            deviceIdentifierProvider: { credentialsProvider.deviceIdentifier() }
        )
        #expect(freshStore.load().deviceId == expectedDeviceId)
    }

    @Test("Migrates legacy syncDeviceId alias from old defaults domain")
    func migratesLegacyDeviceIdAliasFromOldDomain() throws {
        let newSuiteName = "io.actrium.macos.test.\(UUID().uuidString)"
        let legacySuiteName = "io.actrium.legacy-test.\(UUID().uuidString)"
        let newDefaults = try #require(UserDefaults(suiteName: newSuiteName))
        let legacyDefaults = try #require(UserDefaults(suiteName: legacySuiteName))
        defer {
            newDefaults.removePersistentDomain(forName: newSuiteName)
            legacyDefaults.removePersistentDomain(forName: legacySuiteName)
        }

        let expectedDeviceId = "device-legacy-alias-456"
        legacyDefaults.set(expectedDeviceId, forKey: BrowserSyncCredentialsProvider.legacyDeviceIdKey)

        let credentialsProvider = BrowserSyncCredentialsProvider(
            userDefaults: newDefaults,
            legacyUserDefaults: legacyDefaults
        )
        #expect(credentialsProvider.deviceIdentifier() == expectedDeviceId)
        #expect(newDefaults.string(forKey: BrowserSyncCredentialsProvider.deviceIdKey) == expectedDeviceId)
    }

    @Test("Does not overwrite an existing new-domain sync device ID")
    func preservesExistingNewDomainDeviceId() throws {
        let newSuiteName = "io.actrium.macos.test.\(UUID().uuidString)"
        let legacySuiteName = "io.actrium.legacy-test.\(UUID().uuidString)"
        let newDefaults = try #require(UserDefaults(suiteName: newSuiteName))
        let legacyDefaults = try #require(UserDefaults(suiteName: legacySuiteName))
        defer {
            newDefaults.removePersistentDomain(forName: newSuiteName)
            legacyDefaults.removePersistentDomain(forName: legacySuiteName)
        }

        let existingNewId = "device-new-domain-789"
        newDefaults.set(existingNewId, forKey: BrowserSyncCredentialsProvider.deviceIdKey)
        legacyDefaults.set("device-old-domain-000", forKey: BrowserSyncCredentialsProvider.deviceIdKey)
        legacyDefaults.set("device-old-alias-000", forKey: BrowserSyncCredentialsProvider.legacyDeviceIdKey)

        let credentialsProvider = BrowserSyncCredentialsProvider(
            userDefaults: newDefaults,
            legacyUserDefaults: legacyDefaults
        )
        #expect(credentialsProvider.deviceIdentifier() == existingNewId)
        #expect(newDefaults.string(forKey: BrowserSyncCredentialsProvider.deviceIdKey) == existingNewId)
    }
}
