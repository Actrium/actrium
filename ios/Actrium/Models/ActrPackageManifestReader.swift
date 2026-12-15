import Foundation
import ActriumCore

private let actrManifestLogger = AppLogger.viewModel

struct ActrPackageManifestInfo {
    let name: String?
    let version: String?
    let description: String?
    let appId: String?
    let verifiedSigningKey: Data?
    let contractName: String?
    let contractVersion: Int?
    let permissions: [String]
    let capabilityManifestJSON: String?
    let leftPanelDefaultVisible: Bool
    let rightPanelDefaultVisible: Bool
    let leftPanelScript: String?
    let rightPanelScript: String?
    let unifiedScript: String?

    func storageOrigin(devDirectory: URL?, applicationTemplateId: String? = nil) -> String? {
        if let appId, let verifiedSigningKey, let origin = Self.signedStorageOrigin(
            appId: appId, signingKey: verifiedSigningKey, applicationTemplateId: applicationTemplateId
        ) {
            return origin
        }
        return devDirectory.map { "dev:\($0.resolvingSymlinksInPath().standardizedFileURL.path)" }
    }

    static func signedStorageOrigin(
        appId: String, signingKey: Data, applicationTemplateId: String? = nil
    ) -> String? {
        // The signed storage principal uses the program name without its package version.
        guard let version = appId.lastIndex(of: "@") else { return nil }
        let principal = "signed:\(signingKey.base64EncodedString()):\(appId[..<version])"
        return applicationTemplateId.map { "\(principal):\($0)" } ?? principal
    }
}

enum ActrPackageManifestReader {
    static func read(
        fromRoot root: URL,
        requireSignature: Bool = false,
        additionalTrustedKeys: [Data] = []
    ) throws -> ActrPackageManifestInfo {
        let signingKey: Data?
        if requireSignature {
            // Realm fronts must carry a verified publisher signature before any
            // of their bytes are trusted; the trusted keys come from the Realm
            // Profile publisher funnel. The verified key also anchors the
            // front's signed storage origin.
            signingKey = try AppleActrPackageManifestReader.verifyManifestSignature(
                fromRoot: root, trustedKeys: additionalTrustedKeys
            )
        } else {
            signingKey = nil
        }
        let manifest = try AppleActrPackageManifestReader.read(fromRoot: root)
        logManifest(manifest)
        return ActrPackageManifestInfo(
            name: manifest.name,
            version: manifest.version,
            description: manifest.description,
            appId: manifest.appId,
            verifiedSigningKey: signingKey,
            contractName: manifest.contractName,
            contractVersion: manifest.contractVersion,
            permissions: manifest.permissions,
            capabilityManifestJSON: manifest.capabilityManifestJSON,
            leftPanelDefaultVisible: manifest.leftPanelDefaultVisible,
            rightPanelDefaultVisible: manifest.rightPanelDefaultVisible,
            leftPanelScript: manifest.leftPanelScript,
            rightPanelScript: manifest.rightPanelScript,
            unifiedScript: manifest.unifiedScript
        )
    }

    private static func logManifest(_ manifest: AppleActrPackageManifestInfo) {
        if let contractName = manifest.contractName,
           let contractVersion = manifest.contractVersion {
            actrManifestLogger.notice("[ActrPackageManifestReader] workload contract: \(contractName)@v\(contractVersion)")
        }
        if !manifest.permissions.isEmpty {
            actrManifestLogger.debug("[ActrPackageManifestReader] capabilities: \(manifest.permissions.joined(separator: ", "))")
        }
        actrManifestLogger.notice("[ActrPackageManifestReader] payload integrity verified: \(manifest.integrityFileCount) files, \(manifest.integrityAlgorithm)")
    }
}
