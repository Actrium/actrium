import SwiftUI

struct AddBookmarkCommand: View {
    @ObservedObject var appDelegate: AppDelegate

    var body: some View {
        if let browser = appDelegate.focusedViewModel {
            AddBookmarkButton(browser: browser, bookmarkVM: appDelegate.bookmarkVM)
        } else {
            Button("Add Bookmark...") {}
                .keyboardShortcut("d", modifiers: .command)
                .disabled(true)
        }
    }
}

private struct AddBookmarkButton: View {
    @ObservedObject var browser: BrowserViewModel
    @ObservedObject var bookmarkVM: BookmarkViewModel

    private var isBookmarked: Bool {
        guard let url = browser.bookmarkableTab?.url else { return false }
        return bookmarkVM.bookmarks.contains { $0.appURL == url }
    }

    var body: some View {
        Button(isBookmarked ? "Edit Bookmark..." : "Add Bookmark...") {
            browser.editCurrentBookmark(in: bookmarkVM)
        }
        .keyboardShortcut("d", modifiers: .command)
        .disabled(browser.bookmarkableTab == nil)
    }
}

extension BrowserViewModel {
    fileprivate var bookmarkableTab: Tab? {
        guard let tab = currentTab, tab.systemTabType == nil, tab.url != nil else { return nil }
        return tab
    }

    fileprivate func editCurrentBookmark(in store: BookmarkViewModel) {
        guard let tab = bookmarkableTab else { return }
        if let bookmark = store.getBookmark(for: tab) {
            bookmarkToEdit = bookmark
        } else {
            store.addBookmark(from: tab)
            bookmarkToEdit = store.getBookmark(for: tab)
        }
    }

    func handleBookmarkShortcut(_ event: NSEvent, in store: BookmarkViewModel) -> Bool {
        guard event.modifierFlags.intersection(.deviceIndependentFlagsMask) == .command,
              event.charactersIgnoringModifiers == "d", bookmarkableTab != nil else { return false }
        editCurrentBookmark(in: store)
        return true
    }
}
