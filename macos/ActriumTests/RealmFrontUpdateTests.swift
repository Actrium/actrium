import Testing
@testable import Actrium

@MainActor
struct RealmFrontUpdateTests {
    private let original = RealmFrontSelection(front: "front-1", service: "service-1", applicationTemplateId: "template-1")

    @Test func changedSelectionsPrepareServiceBeforeReplacingARunningFront() {
        let upgradedFront = RealmFrontSelection(front: "front-2", service: "service-1", applicationTemplateId: "template-1")
        let upgradedService = RealmFrontSelection(front: "front-1", service: "service-2", applicationTemplateId: "template-1")

        for (running, available) in [(original, upgradedFront), (original, upgradedService), (upgradedService, original)] {
            let action = RealmFrontRefreshAction(running: running, available: available)
            #expect(action == .loadAvailable(prepareService: true))
        }
    }

    @Test func unchangedSelectionKeepsRunning() {
        let action = RealmFrontRefreshAction(running: original, available: original)
        #expect(action == .keepRunning)
    }

    @Test func aTemplateChangeRebindsTheFrontEvenWhenThePackagesAreUnchanged() {
        let reassigned = RealmFrontSelection(front: original.front, service: original.service, applicationTemplateId: "template-2")
        let action = RealmFrontRefreshAction(running: original, available: reassigned)
        #expect(action == .loadAvailable(prepareService: true))
    }

    @Test func manualReloadCanReadAnApprovedLocalFrontAgain() {
        let action = RealmFrontRefreshAction(
            running: original, available: original, reloadLocalFront: true
        )
        #expect(action == .loadAvailable(prepareService: false))
    }

    @Test func openingWithoutARunningFrontNeverWaitsForService() {
        let update = RealmFrontSelection(front: "front-2", service: "service-2", applicationTemplateId: "template-1")
        for available in [original, update] {
            let action = RealmFrontRefreshAction(running: nil, available: available)
            #expect(action == .loadAvailable(prepareService: false))
        }
    }
}
