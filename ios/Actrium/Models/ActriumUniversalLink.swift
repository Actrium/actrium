import Foundation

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
}

extension BrowserViewModel {
    func openExternalRealmLink(_ url: URL) -> Bool {
        guard url.host?.isEmpty == false,
              let route = RealmLinkRouter.route(url.absoluteString) else { return false }

        currentSystemTabType = nil
        // The current start page may already be waiting for another Realm.
        addNewTab()
        openRealmRoute(route)
        return true
    }
}
