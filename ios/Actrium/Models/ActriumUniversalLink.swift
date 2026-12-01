import UIKit

enum ActriumUniversalLink {
    static let hosts: Set<String> = [
        "go.actrium.example",
        "go-actrium.actrium-beta.example",
        "go-actrium.actrium-dev.example"
    ]

    static func appId(from url: URL) -> String? {
        guard let host = url.host?.lowercased(),
              hosts.contains(host) else {
            return nil
        }

        let appId = URLComponents(url: url, resolvingAgainstBaseURL: true)?
            .queryItems?
            .first { $0.name.lowercased() == "appid" }?
            .value

        guard let appId, !appId.isEmpty else { return nil }
        return appId
    }

    /// A standard ACTR Realm or Actor address delivered by Launch Services.
    static func realmURL(from url: URL) -> URL? {
        guard url.scheme?.lowercased() == "actr", url.host != nil else {
            return nil
        }
        return url
    }
}

@MainActor
final class ActrSystemLinkCoordinator {
    static let shared = ActrSystemLinkCoordinator()

    private var pendingURL: URL?
    private var handledURL: URL?

    func receive(_ url: URL) {
        guard ActriumUniversalLink.realmURL(from: url) != nil,
              url != handledURL else { return }
        handledURL = url
        pendingURL = url
        NotificationCenter.default.post(
            name: .openRealmURLFromSystem,
            object: nil,
            userInfo: ["url": url]
        )
    }

    func consume() -> URL? {
        defer { pendingURL = nil }
        return pendingURL
    }
}

final class ActrSceneDelegate: NSObject, UIWindowSceneDelegate {
    func scene(
        _ scene: UIScene,
        openURLContexts URLContexts: Set<UIOpenURLContext>
    ) {
        for context in URLContexts {
            if let realmURL = ActriumUniversalLink.realmURL(from: context.url) {
                Task { @MainActor in
                    ActrSystemLinkCoordinator.shared.receive(realmURL)
                }
            } else if context.url.path.contains(AppConstants.weChatAppId) {
                _ = WeChatManager.shared.handleOpenURL(context.url)
            }
        }
    }
}
