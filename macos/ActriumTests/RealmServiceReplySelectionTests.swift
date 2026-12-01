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

    @Test func idleReplyCanReleaseItsPinAfterServiceReplacement() async throws {
        enum DiscoveryError: Error { case temporarilyUnavailable }
        var probes = 0
        var discoveryErrors = 0
        var advertised = "service-A"
        var pin: String? = advertised

        let lost = await RealmServiceReplySelection.waitForPeerLoss(
            waitForCheck: { probes += 1 },
            isPeerMissing: {
                switch probes {
                case 1, 3: return true
                case 2: throw DiscoveryError.temporarilyUnavailable
                case 4: return false
                default:
                    advertised = "service-B"
                    return true
                }
            },
            onDiscoveryError: { _ in discoveryErrors += 1 }
        )

        #expect(lost)
        #expect(probes == 6)
        #expect(discoveryErrors == 1)
        if lost { pin = nil }
        #expect(try await RealmServiceReplySelection.resolve(pinned: { pin }) { advertised } == "service-B")
    }

    @Test func checksThePinnedPeerInAnAmbiguousDiscoveryResult() {
        #expect(RealmServiceReplySelection.isPeerMissing(
            "service-A", candidates: ["service-B", "service-C"], limit: 64
        ))
        #expect(!RealmServiceReplySelection.isPeerMissing(
            "service-A", candidates: ["service-B", "service-A"], limit: 64
        ))
        #expect(!RealmServiceReplySelection.isPeerMissing(
            "service-A", candidates: ["service-B", "service-C"], limit: 2
        ))
    }

    @Test func cancelledMonitorDoesNotApplyAnInFlightDiscoveryResult() async {
        let monitor = Task {
            await RealmServiceReplySelection.waitForPeerLoss(
                waitForCheck: {},
                isPeerMissing: {
                    withUnsafeCurrentTask { $0?.cancel() }
                    return true
                },
                onDiscoveryError: { _ in Issue.record("Unexpected discovery error") }
            )
        }
        #expect(await monitor.value == false)
    }
}
