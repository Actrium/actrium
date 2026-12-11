import SwiftUI
#if canImport(AppKit)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif

// MARK: - Platform shims

#if canImport(AppKit)
/// The image type each platform's SwiftUI renders: `NSImage` on macOS,
/// `UIImage` on iOS. Shared views never branch on this — they go through
/// `Image(platformImage:)` below.
public typealias PlatformImage = NSImage
#elseif canImport(UIKit)
public typealias PlatformImage = UIImage
#endif

extension Image {
    /// Builds a SwiftUI image from the host platform's image type, so shared
    /// views do not spell out `Image(nsImage:)` / `Image(uiImage:)`.
    public init(platformImage: PlatformImage) {
        #if canImport(AppKit)
        self.init(nsImage: platformImage)
        #else
        self.init(uiImage: platformImage)
        #endif
    }
}

extension PlatformImage {
    /// Marks a monochrome glyph as a template so SwiftUI tints it with the
    /// foreground style. macOS flips `isTemplate`; iOS returns a rendering
    /// mode, the platform spelling of the same idea.
    public func asTemplate() -> PlatformImage {
        #if canImport(AppKit)
        isTemplate = true
        return self
        #else
        return withRenderingMode(.alwaysTemplate)
        #endif
    }
}

// MARK: - Colours

/// A colour that resolves per appearance without depending on either platform's
/// named-colour catalogue, so a shared view renders the same value on macOS and
/// iOS.
public struct ShellColor {
    public let light: Color
    public let dark: Color

    public init(light: Color, dark: Color) {
        self.light = light
        self.dark = dark
    }

    /// Explicit sRGB pair, the form the shell palette is defined in.
    public init(lightHex: String, darkHex: String) {
        self.init(light: Color(hex: lightHex), dark: Color(hex: darkHex))
    }

    /// Resolves against SwiftUI's colour scheme at render time. Prefer this in
    /// shared views; it keeps the value honest in previews and split schemes.
    public func resolved(for scheme: ColorScheme) -> Color {
        scheme == .dark ? dark : light
    }

    /// A platform-dynamic colour, for surfaces that receive a colour rather than
    /// a scheme (layer backgrounds, template tints, AppKit/UIKit interop).
    public var dynamic: Color {
        #if canImport(AppKit)
        return Color(nsColor: NSColor(name: nil) { appearance in
            let isDark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            return isDark ? NSColor(self.dark) : NSColor(self.light)
        })
        #else
        return Color(uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark ? UIColor(self.dark) : UIColor(self.light)
        })
        #endif
    }
}

extension Color {
    /// `#RRGGBB` (or `#RRGGBBAA`) — the form the shell palette is written in.
    public init(hex: String) {
        let cleaned = hex.trimmingCharacters(in: CharacterSet(charactersIn: "# "))
        var value: UInt64 = 0
        Scanner(string: cleaned).scanHexInt64(&value)
        let r, g, b, a: Double
        switch cleaned.count {
        case 8:
            r = Double((value >> 24) & 0xFF) / 255
            g = Double((value >> 16) & 0xFF) / 255
            b = Double((value >> 8) & 0xFF) / 255
            a = Double(value & 0xFF) / 255
        default:
            r = Double((value >> 16) & 0xFF) / 255
            g = Double((value >> 8) & 0xFF) / 255
            b = Double(value & 0xFF) / 255
            a = 1
        }
        self.init(.sRGB, red: r, green: g, blue: b, opacity: a)
    }
}
