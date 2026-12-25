import AppKit
import Foundation
import os

/// Serializable window frame (origin + size in global screen coordinates).
struct WindowFrameRect: Codable, Equatable {
    let x: Double
    let y: Double
    let width: Double
    let height: Double

    init(x: Double, y: Double, width: Double, height: Double) {
        self.x = x
        self.y = y
        self.width = width
        self.height = height
    }

    init(nsRect: NSRect) {
        self.x = Double(nsRect.origin.x)
        self.y = Double(nsRect.origin.y)
        self.width = Double(nsRect.size.width)
        self.height = Double(nsRect.size.height)
    }

    var nsRect: NSRect {
        NSRect(x: x, y: y, width: width, height: height)
    }

    /// Returns a frame clamped to the best matching visible screen frame so a
    /// restored window never lands off-screen after monitor layout changes.
    func clamped(
        to visibleFrames: [NSRect],
        minSize: NSSize = NSSize(width: 640, height: 480)
    ) -> NSRect? {
        guard x.isFinite, y.isFinite, width.isFinite, height.isFinite,
              width > 0, height > 0 else {
            return nil
        }

        let desired = NSRect(
            x: x,
            y: y,
            width: max(width, Double(minSize.width)),
            height: max(height, Double(minSize.height))
        )

        guard !visibleFrames.isEmpty else { return desired }

        // Prefer the screen with the largest overlap area; fall back to the
        // primary screen when the saved frame is completely off-screen.
        let targetScreen = visibleFrames.max { lhs, rhs in
            let leftArea = lhs.intersection(desired)
            let rightArea = rhs.intersection(desired)
            let l = leftArea.isNull ? 0 : leftArea.width * leftArea.height
            let r = rightArea.isNull ? 0 : rightArea.width * rightArea.height
            return l < r
        } ?? visibleFrames[0]

        let clampedWidth = min(desired.width, targetScreen.width)
        let clampedHeight = min(desired.height, targetScreen.height)

        let intersection = targetScreen.intersection(desired)
        let originX: CGFloat
        let originY: CGFloat
        if intersection.isNull || intersection.width < 80 || intersection.height < 80 {
            originX = targetScreen.minX + (targetScreen.width - clampedWidth) / 2
            originY = targetScreen.minY + (targetScreen.height - clampedHeight) / 2
        } else {
            originX = min(max(desired.minX, targetScreen.minX), targetScreen.maxX - clampedWidth)
            originY = min(max(desired.minY, targetScreen.minY), targetScreen.maxY - clampedHeight)
        }

        return NSRect(x: originX, y: originY, width: clampedWidth, height: clampedHeight)
    }
}

struct WindowSessionTab: Codable, Equatable {
    let id: UUID
    let title: String
    let address: String
}

struct WindowSessionEntry: Codable, Equatable {
    let tabs: [WindowSessionTab]
    let activeTabIndex: Int
    let frame: WindowFrameRect?

    var restoredSession: BrowserDataRepository.RestoredSession? {
        guard !tabs.isEmpty else { return nil }
        return BrowserDataRepository.RestoredSession(
            tabs: tabs.map {
                BrowserDataRepository.RestoredSessionTab(id: $0.id, title: $0.title, address: $0.address)
            },
            activeTabIndex: max(0, min(activeTabIndex, tabs.count - 1))
        )
    }
}

struct MacOSWindowSessionSnapshot: Codable, Equatable {
    static let currentVersion = 1

    let version: Int
    let windows: [WindowSessionEntry]
    let activeWindowIndex: Int

    init(windows: [WindowSessionEntry], activeWindowIndex: Int) {
        self.version = Self.currentVersion
        self.windows = windows
        if windows.isEmpty {
            self.activeWindowIndex = 0
        } else {
            self.activeWindowIndex = max(0, min(activeWindowIndex, windows.count - 1))
        }
    }
}

/// Persists all open macOS browser windows (tabs, active tab, and window frame)
/// so `⌘Q` quit & relaunch restores every window that remained open, while
/// manually closed windows are dropped from the snapshot.
@MainActor
final class MacOSWindowSessionStore {
    static let shared = MacOSWindowSessionStore()

    private static let logger = Logger(subsystem: "io.actrium.macos", category: "MacOSWindowSession")
    private let fileURL: URL

    init(fileURL: URL? = nil) {
        self.fileURL = fileURL ?? Self.defaultFileURL()
    }

    static func defaultFileURL() -> URL {
        if ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] != nil {
            return FileManager.default.temporaryDirectory
                .appendingPathComponent("actrium-test-window-session.json", isDirectory: false)
        }
        return BrowserDataRepository.appSupportDirectory()
            .appendingPathComponent("macos-window-session.json", isDirectory: false)
    }

    func load() -> MacOSWindowSessionSnapshot? {
        guard FileManager.default.fileExists(atPath: fileURL.path) else { return nil }
        do {
            let data = try Data(contentsOf: fileURL)
            let snapshot = try JSONDecoder().decode(MacOSWindowSessionSnapshot.self, from: data)
            guard snapshot.version == MacOSWindowSessionSnapshot.currentVersion else {
                Self.logger.warning("Ignoring unsupported macOS window session version \(snapshot.version)")
                return nil
            }
            return snapshot
        } catch {
            Self.logger.error("Failed to load macOS window session: \(error.localizedDescription)")
            return nil
        }
    }

    func save(_ snapshot: MacOSWindowSessionSnapshot) {
        do {
            let directory = fileURL.deletingLastPathComponent()
            if !FileManager.default.fileExists(atPath: directory.path) {
                try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            }
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
            let data = try encoder.encode(snapshot)
            try data.write(to: fileURL, options: .atomic)
        } catch {
            Self.logger.error("Failed to save macOS window session: \(error.localizedDescription)")
        }
    }

    static func entry(
        tabs: [Tab],
        currentTabId: UUID?,
        frame: NSRect?
    ) -> WindowSessionEntry {
        let restorable = tabs.compactMap { tab -> (id: UUID, item: WindowSessionTab)? in
            guard let url = BrowserDataRepository.sessionAddress(for: tab) else { return nil }
            let trimmedTitle = tab.title.trimmingCharacters(in: .whitespacesAndNewlines)
            let title = trimmedTitle.isEmpty ? (url.host ?? url.absoluteString) : trimmedTitle
            return (tab.id, WindowSessionTab(id: tab.id, title: title, address: url.absoluteString))
        }
        let activeIndex: Int
        if let currentTabId, let idx = restorable.firstIndex(where: { $0.id == currentTabId }) {
            activeIndex = idx
        } else {
            activeIndex = 0
        }
        return WindowSessionEntry(
            tabs: restorable.map(\.item),
            activeTabIndex: activeIndex,
            frame: frame.map(WindowFrameRect.init(nsRect:))
        )
    }
}
