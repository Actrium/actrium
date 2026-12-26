import SwiftUI

/// Design tokens ported from the macOS app so the iOS shell shares its visual
/// language. Values mirror `macos/Actrium/Utils/AppColors.swift`,
/// `RootContentViewController.CompactToolbarLayout` and
/// `macos/Actrium/Views/CardStyle.swift`; keep them in sync when the macOS
/// values change.
enum ActriumTheme {
    // MARK: - Surfaces

    /// Window chrome / toolbar plate. macOS: `AppColors.windowChromeTabPlateColor`.
    static var chromePlate: Color {
        Color.themed(light: "#EBEBEC", dark: "#292929")
    }

    /// Selected tab plate. macOS: `AppColors.windowChromeActiveTabPlateColor`.
    static var activeTabPlate: Color {
        Color.themed(light: "#FFFFFF", dark: "#525252")
    }

    /// Workspace / body background behind tab content.
    /// macOS: `AppColors.workspaceBackground` (`textBackgroundColor`).
    static var workspaceBackground: Color {
        Color.themed(light: "#FFFFFF", dark: "#1E1E1E")
    }

    /// Background of the runtime-hosted Library pages (History / Bookmarks).
    /// Mirrors `pageBackground` in `packages/actrium/src/runtime-host/LibraryPage.tsx`;
    /// the phone shell paints its chrome with the same colour so the page reads
    /// as one full-screen surface. Keep both in sync.
    static var libraryPageBackground: Color {
        Color.themed(light: "#F6F8FA", dark: "#17181B")
    }

    /// Background of the runtime-hosted ACTR Discovery page. Mirrors
    /// `styles.page` in `packages/actrium/src/system-apps/ActrDiscoveryPage.tsx`;
    /// its topology palette is designed for this dark surface in both modes, so
    /// the phone chrome paints the same fixed colour behind the safe-area
    /// strips. Keep both in sync.
    static var discoveryPageBackground: Color {
        Color(hex: "#17191E")
    }

    /// Overview card background. macOS: `AppColors.overviewCardBackground`.
    static var cardBackground: Color {
        Color.themed(light: "#FFFFFF", dark: "#1E1E1E")
    }

    /// The background an embedded native tab surface expects.
    /// macOS: `AppColors.nativeTabBackgroundHex`.
    static var tabContentBackground: Color {
        Color.themed(light: "#FFFFFF", dark: "#1E1E1E")
    }

    /// Address field surface while editing. macOS: `addressEditingSurfaceColor`.
    static var addressEditingSurface: Color {
        Color.themed(light: "#FFFFFF", dark: "#FFFFFF", opacity: 0.56)
    }

    /// Hairlines and card borders. macOS: `AppColors.separator`.
    static var separator: Color {
        Color.themed(light: "#3C3C43", dark: "#545456", opacity: 0.36)
    }

    /// Primary label / secondary label, matching AppKit's semantic labels.
    static var label: Color {
        Color.themed(light: "#000000", dark: "#FFFFFF")
    }

    static var secondaryLabel: Color {
        Color.themed(light: "#3C3C43", dark: "#EBEBF5", opacity: 0.60)
    }

    // MARK: - Geometry (macOS `CompactToolbarLayout`)

    enum Metrics {
        /// macOS `toolbarHeight` — the iOS bottom bar keeps the same height.
        static let toolbarHeight: CGFloat = 45
        /// macOS `tabStripHeight`.
        static let tabStripHeight: CGFloat = 38
        /// macOS `buttonSize`.
        static let buttonSize: CGFloat = 30
        /// macOS `tabCornerRadius` (interior) / `edgeTabCornerRadius`.
        static let tabCornerRadius: CGFloat = 6
        static let edgeTabCornerRadius: CGFloat = 8
        /// macOS `windowCornerRadius`.
        static let windowCornerRadius: CGFloat = 12
        /// macOS `horizontalPadding` / `itemSpacing`.
        static let horizontalPadding: CGFloat = 8
        static let itemSpacing: CGFloat = 8

        // MARK: Card style (macOS `CardStyle`)

        static let cardCornerRadius: CGFloat = 10
        static let cardTitleBarHeight: CGFloat = 24
        static let cardBorderWidth: CGFloat = 1
        static let cardShadowOpacity: Double = 0.3
        static let cardShadowRadius: CGFloat = 5
        static let cardShadowOffset = CGSize(width: 0, height: 2)

        // MARK: iOS chrome
        // The phone controls are finger targets, so they run larger than the
        // macOS strip's pointer-sized buttons (30pt).
        /// Height of the floating phone bar circles and the address capsule.
        static let iosControlHeight: CGFloat = 50
        /// Gap between the floating phone controls.
        static let iosControlSpacing: CGFloat = 10
        /// Gap below the bottom floating controls (e.g. tab switcher), above the home indicator.
        static let iosControlBottomPadding: CGFloat = 10
        /// Gap above the top floating toolbar, below the status bar safe area.
        static let iosTopBarTopPadding: CGFloat = 4
        /// Gap below the top floating toolbar before page content begins.
        static let iosTopBarBottomPadding: CGFloat = 8
        /// Total vertical height occupied by the floating top toolbar below the status bar.
        static var iosTopToolbarInset: CGFloat {
            iosControlHeight + iosTopBarTopPadding + iosTopBarBottomPadding
        }
    }

    // MARK: - Typography

    enum Typography {
        /// macOS tab title: `.system(size: 12.5)`.
        static let tabTitle = Font.system(size: 12.5)
        /// macOS address field: `.system(size: 12.5)`.
        static let address = Font.system(size: 12.5)
        /// macOS address editing field: `.system(size: 13)`.
        static let addressEditing = Font.system(size: 13)
        /// macOS card title: `.system(size: 12, weight: .medium)`.
        static let cardTitle = Font.system(size: 12, weight: .medium)
        /// macOS group name / count.
        static let groupName = Font.system(size: 12, weight: .semibold)
        static let groupCount = Font.system(size: 10, weight: .semibold)
        /// macOS header glyphs (16) and tab glyphs (12).
        static let headerGlyph = Font.system(size: 16)
        static let tabGlyph = Font.system(size: 12)
        /// Glyphs inside the larger iOS chrome controls.
        static let iosControlGlyph = Font.system(size: 18)
        /// Address text inside the taller iOS capsule.
        static let iosAddress = Font.system(size: 15.5)
        static let iosAddressEditing = Font.system(size: 16)
    }
}
