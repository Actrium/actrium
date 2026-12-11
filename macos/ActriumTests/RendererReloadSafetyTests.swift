import Foundation
import Testing
@testable import Actrium

struct RendererReloadSafetyTests {
    private static let header = #"// keel:v1-linkage {"guestEntry":"workload/guest.js","reloadSafe":true,"links":[["keel/guest","Text"]]}"#
    private static let manifest = #"{"schemaVersion":1,"keelApi":"1.0","guestEntry":"workload/guest.js","imports":["keel/guest"],"hostModules":{},"components":["Text"]}"#

    private var config: [String: Any] {
        ["permissions": ["ui.render"], "unifiedScript": Self.header + "\nmodule.exports = {};",
         "capabilityManifestJSON": Self.manifest]
    }

    @Test func requiresAnExplicitPromiseInTheGuestHeader() {
        #expect(RendererReloadSafety.allowsUnloading(config: config))
        for header in ["", "garbage", Self.header.replacingOccurrences(of: #""reloadSafe":true,"#, with: ""),
                       Self.header.replacingOccurrences(of: "true", with: "1")] {
            var input = config
            input["unifiedScript"] = header + "\nmodule.exports = {};"
            #expect(!RendererReloadSafety.allowsUnloading(config: input))
        }
    }

    @Test func protectsUnsupportedAndCapabilityBearingConfigurations() {
        let protected: [String: Any] = [
            "legacyActrBridge": true, "permissions": ["host:file-import.pick"],
            "unifiedScript": Self.header.replacingOccurrences(of: "keel/guest", with: "host:service") + "\nbody",
            "systemAppType": "history", "leftPanelScript": "body", "rightPanelScript": "body",
        ]
        for (key, value) in protected {
            var input = config
            input[key] = value
            #expect(!RendererReloadSafety.allowsUnloading(config: input))
        }
        for manifest in ["{}", Self.manifest.replacingOccurrences(of: "workload/guest.js", with: "other.js"),
                         Self.manifest.replacingOccurrences(of: "{}", with: #"{"service":{"events":["updates"]}}"#),
                         Self.manifest.replacingOccurrences(of: "keel/guest", with: "host:service-stream"),
                         Self.manifest.replacingOccurrences(of: "Text", with: "Select")] {
            var input = config
            input["capabilityManifestJSON"] = manifest
            #expect(!RendererReloadSafety.allowsUnloading(config: input))
        }
    }
}
