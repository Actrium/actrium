import Testing
@testable import Actrium

@MainActor
struct RealmServiceReplySelectionTests {
    @Test func dispatchUsesTheRegisteredPeerAfterDiscoveryChanges() async throws {
        var advertised = "service-A"
        var pin: String?
        var lookups = 0
        func select() async throws -> String {
            try await RealmServiceReplySelection.resolve(pinned: { pin }) {
                lookups += 1
                return advertised
            }
        }

        let registered = try await select()
        pin = registered
        advertised = "service-B"
        #expect(try await select() == registered)
        #expect(lookups == 1)
        pin = nil
        #expect(try await select() == "service-B")
    }

    @Test func concurrentRegistrationWinsOverAnAlreadyRunningDiscovery() async throws {
        var pin: String?
        let connection = try await RealmServiceReplySelection.resolve(pinned: { pin }) {
            pin = "service-A"
            return "service-B"
        }
        #expect(connection == "service-A")
    }
}
