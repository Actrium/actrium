import Foundation
import Testing
@testable import Actrium

@MainActor
struct GuestUpdateTests {
    @Test func scriptChangesPreserveFingerprintPrecedenceAndValueSemantics() {
        var tab = Tab(title: "Guest", guestScript: "old", leftPanelScript: "left",
                      unifiedScript: "first", contractName: "fallback")
        let copy = tab
        #expect(tab.bundleFingerprint == "script." + "first".stableHash)
        tab.unifiedScript = "second"
        #expect(tab.bundleFingerprint == "script." + "second".stableHash)
        #expect(copy.bundleFingerprint == "script." + "first".stableHash)
        tab.unifiedScript = nil
        #expect(tab.bundleFingerprint == "legacy." + "left".stableHash)
        tab.leftPanelScript = "replacement"
        #expect(tab.bundleFingerprint == "legacy." + "replacement".stableHash)
        tab.leftPanelScript = nil
        #expect(tab.bundleFingerprint == "legacy." + "old".stableHash)
        tab.guestScript = ""
        #expect(tab.bundleFingerprint == "legacy." + "".stableHash)
        tab.guestScript = nil
        #expect(tab.bundleFingerprint == "contract.fallback")
        tab.contractName = nil
        #expect(tab.bundleFingerprint == nil)
    }

    @Test func onlyGeometryIsIgnoredDuringConfigurationComparison() throws {
        var config: [String: Any] = ["unifiedScript": "\u{00E9}", "leftPanelScript": "left",
                                     "containerWidth": 100, "containerHeight": 300,
                                     "permissions": ["read"], "reloadKey": 0, "isOverviewMode": false]
        let original = try #require(RendererConfigIdentity(config))
        config["containerWidth"] = 900
        config["containerHeight"] = 700
        #expect(RendererConfigIdentity(config) == original)
        let changes: [String: Any] = ["unifiedScript": "e\u{301}", "leftPanelScript": "new",
                                      "permissions": ["write"], "reloadKey": 1, "isOverviewMode": true,
                                      "preparedLocalStorage": ["origin": "new"]]
        for (key, value) in changes {
            var updated = config
            updated[key] = value
            #expect(RendererConfigIdentity(updated) != original)
        }
        config["unifiedScript"] = nil
        #expect(RendererConfigIdentity(config) != original)
        config["invalid"] = Date()
        #expect(RendererConfigIdentity(config) == nil)
    }
}
