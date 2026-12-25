import SwiftUI

// Exercise the real SwiftUI command without opening browser windows or touching user data.
struct Tab {
    let url: URL?
    var systemTabType: String?
}

struct Bookmark {
    let appURL: URL?
}

@MainActor
final class BrowserViewModel: ObservableObject {
    @Published var currentTab: Tab?
    var bookmarkToEdit: Bookmark?
}

@MainActor
final class BookmarkViewModel: ObservableObject {
    @Published var bookmarks: [Bookmark] = []

    func getBookmark(for tab: Tab) -> Bookmark? {
        bookmarks.first { $0.appURL == tab.url }
    }

    func addBookmark(from tab: Tab) {
        bookmarks.append(Bookmark(appURL: tab.url))
    }
}

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, ObservableObject {
    @Published var focusedViewModel: BrowserViewModel?
    let bookmarkVM = BookmarkViewModel()

    func applicationDidFinishLaunching(_ notification: Notification) {
        Task { await checkMenu() }
    }

    private func item(_ title: String, enabled: Bool) async -> NSMenuItem {
        for _ in 0..<100 {
            do {
                try await Task.sleep(for: .milliseconds(20))
            } catch {
                fatalError("Menu check interrupted: \(error)")
            }
            let menu = NSApp.mainMenu?.item(withTitle: "Favorites")?.submenu
            // SwiftUI populates the menu just before AppKit opens it.
            if let menu { menu.delegate?.menuNeedsUpdate?(menu) }
            menu?.update()
            if let item = menu?.item(withTitle: title), item.isEnabled == enabled {
                return item
            }
        }
        fatalError("Expected \(title) with enabled=\(enabled)")
    }

    private func press(_ item: NSMenuItem) {
        guard let menu = item.menu else { fatalError("Detached bookmark command") }
        menu.performActionForItem(at: menu.index(of: item))
    }

    private func checkBookmarkEligibility() {
        let browser = BrowserViewModel()
        precondition(browser.bookmarkableTab == nil)
        browser.currentTab = Tab(url: nil)
        precondition(browser.bookmarkableTab == nil)
        for page in ["history", "bookmarks", "debug", "actrDiscovery", "startPage"] {
            browser.currentTab = Tab(url: URL(string: "about:\(page)"), systemTabType: page)
            precondition(browser.bookmarkableTab == nil)
        }
        for address in ["https://a.example", "actr://realm.example/b"] {
            browser.currentTab = Tab(url: URL(string: address))
            precondition(browser.bookmarkableTab?.url?.absoluteString == address)
        }
    }

    private func checkMenu() async {
        checkBookmarkEligibility()
        let a = BrowserViewModel()
        let b = BrowserViewModel()
        a.currentTab = Tab(url: URL(string: "https://a.example"))
        b.currentTab = Tab(url: URL(string: "actr://realm.example/b"))
        let shortcut = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: .command,
            timestamp: 0, windowNumber: 0, context: nil, characters: "d", charactersIgnoringModifiers: "d",
            isARepeat: false, keyCode: 2)!
        focusedViewModel = a
        precondition(a.handleBookmarkShortcut(shortcut, in: bookmarkVM))
        precondition(a.bookmarkToEdit?.appURL == a.currentTab?.url)
        bookmarkVM.bookmarks.removeAll()
        a.bookmarkToEdit = nil
        focusedViewModel = nil
        _ = await item("Add to Favorites...", enabled: false)
        focusedViewModel = a
        let add = await item("Add to Favorites...", enabled: true)
        precondition(add.keyEquivalent == "d" && add.keyEquivalentModifierMask == .command)
        press(add)
        _ = await item("Edit Favorite...", enabled: true)
        precondition(a.bookmarkToEdit?.appURL == a.currentTab?.url)
        a.bookmarkToEdit = nil
        focusedViewModel = b
        let second = await item("Add to Favorites...", enabled: true)
        press(second)
        let edit = await item("Edit Favorite...", enabled: true)
        precondition(a.bookmarkToEdit == nil && b.bookmarkToEdit?.appURL == b.currentTab?.url)
        b.bookmarkToEdit = nil
        press(edit)
        precondition(b.bookmarkToEdit != nil && bookmarkVM.bookmarks.count == 2)
        // A and B both show Edit. Changing focus must still retarget the action.
        b.bookmarkToEdit = nil
        focusedViewModel = a
        press(await item("Edit Favorite...", enabled: true))
        precondition(a.bookmarkToEdit?.appURL == a.currentTab?.url && b.bookmarkToEdit == nil)
        focusedViewModel = b
        b.currentTab = Tab(url: URL(string: "about:history"), systemTabType: "history")
        _ = await item("Add to Favorites...", enabled: false)
        precondition(!b.handleBookmarkShortcut(shortcut, in: bookmarkVM))
        b.currentTab = a.currentTab
        _ = await item("Edit Favorite...", enabled: true)
        focusedViewModel = nil
        _ = await item("Add to Favorites...", enabled: false)
        exit(0)
    }
}

@main
struct BookmarkCommandRegression: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) var appDelegate

    var body: some Scene {
        WindowGroup { EmptyView() }
            .defaultLaunchBehavior(.suppressed)
            .commands {
                CommandMenu("Favorites") {
                    AddBookmarkCommand(appDelegate: appDelegate)
                }
            }
    }
}
