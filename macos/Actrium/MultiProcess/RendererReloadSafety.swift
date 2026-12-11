import Foundation

enum RendererReloadSafety {
    private struct Linkage: Decodable {
        let guestEntry: String
        let reloadSafe: Bool
        let links: [[String]]
    }

    private struct Capabilities: Decodable {
        let schemaVersion: Int
        let keelApi: String
        let guestEntry: String
        let imports: [String]
        let hostModules: [String: [String: [String]]]
        let components: [String]
    }

    private static let runtimeModules: Set<String> = [
        "react", "react/jsx-runtime", "react/jsx-dev-runtime", "keel/guest"
    ]

    /// An opt-in is a publisher promise covering Guest-owned state. Independently
    /// exclude capabilities and components that can leave work in the Host.
    static func allowsUnloading(config: [String: Any]) -> Bool {
        guard config["systemAppType"] == nil, config["actrOpenError"] == nil,
              config["legacyActrBridge"] as? Bool != true,
              config["leftPanelScript"] == nil, config["rightPanelScript"] == nil,
              let permissions = config["permissions"] as? [String],
              permissions.allSatisfy({ $0 == "ui.render" }),
              let script = config["unifiedScript"] as? String,
              let manifest = config["capabilityManifestJSON"] as? String,
              let header = linkage(in: script), header.reloadSafe,
              let capabilities = try? JSONDecoder().decode(Capabilities.self, from: Data(manifest.utf8))
        else { return false }
        return capabilities.schemaVersion == 1 && capabilities.keelApi == "1.0"
            && capabilities.guestEntry == header.guestEntry
            && capabilities.hostModules.isEmpty
            && runtimeModules.isSuperset(of: capabilities.imports)
            && !capabilities.components.contains { $0 == "Menu" || $0 == "Select" }
            && header.links.allSatisfy { link in
                guard let module = link.first else { return false }
                return runtimeModules.contains(module)
            }
    }

    private static func linkage(in script: String) -> Linkage? {
        let prefix = "// keel:v1-linkage "
        guard script.hasPrefix(prefix), let end = script.utf8.firstIndex(of: 10) else { return nil }
        let json = script.utf8[..<end].dropFirst(prefix.utf8.count)
        return try? JSONDecoder().decode(Linkage.self, from: Data(json))
    }
}
