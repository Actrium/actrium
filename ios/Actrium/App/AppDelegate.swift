import UIKit

class AppDelegate: NSObject, UIApplicationDelegate {
    /// Key Properties:React Native or the original code of the RCTKeyboardObserver♪ I'll try through ♪ application.delegate Visits window.
    /// Yes. SwiftUI Under the structure, we need to make a visible statement about it to prevent it from happening. unrecognized selector It led to a collapse.
    var window: UIWindow?

    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        if let launchURL = launchOptions?[.url] as? URL,
           let url = ActriumUniversalLink.realmURL(from: launchURL) {
            DispatchQueue.main.async {
                ActrSystemLinkCoordinator.shared.receive(url)
            }
        }
        return true
    }

    func application(
        _ app: UIApplication,
        open url: URL,
        options: [UIApplication.OpenURLOptionsKey: Any] = [:]
    ) -> Bool {
        if let realmURL = ActriumUniversalLink.realmURL(from: url) {
            Task { @MainActor in
                ActrSystemLinkCoordinator.shared.receive(realmURL)
            }
            return true
        }
        if url.path.contains(AppConstants.weChatAppId) {
            return WeChatManager.shared.handleOpenURL(url)
        }
        return false
    }

    func applicationDidReceiveMemoryWarning(_ application: UIApplication) {
        appLogger.warning("⚠️ [AppDelegate] You're gonna need to get a system alert and start automatic recovery.")
        Task { @MainActor in
            BrowserViewModel.active?.handleMemoryWarning()
        }
    }
}
