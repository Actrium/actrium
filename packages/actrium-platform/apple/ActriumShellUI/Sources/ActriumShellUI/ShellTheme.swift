import SwiftUI

/// The shell palette and geometry both hosts draw with. Values mirror the macOS
/// app's `AppColors` / `CardStyle` / `CompactToolbarLayout` so a shared view
/// renders identically on macOS and iPad.
///
/// Both appearances are defined explicitly (sRGB instead of the platform's
/// named colours), which is what lets one implementation serve both hosts.
public enum ShellTheme {

    // MARK: Chrome plates

    /// Window chrome: the titlebar/toolbar plate behind the tab strip.
    public static let chromePlate = ShellColor(lightHex: "#ECECEC", darkHex: "#242424")

    /// Unselected tab plate. Dark appearance makes the inactive tab recede
    /// into the chrome; the light plate stays solid over it.
    public static let inactiveTabPlate = ShellColor(lightHex: "#EBEBEC", darkHex: "#292929")

    /// Selected tab plate: the lighter of the pair in both appearances.
    public static let activeTabPlate = ShellColor(lightHex: "#FFFFFF", darkHex: "#525252")

    /// Workspace behind tab content (renderer hosts, content view, start page).
    public static let workspace = ShellColor(lightHex: "#FFFFFF", darkHex: "#242424")

    /// Overview (card view) canvas, a touch deeper than white in light
    /// appearance and level with the chrome in dark.
    public static let overviewCanvas = ShellColor(lightHex: "#F4F4F5", darkHex: "#242424")

    /// Overview card plate: white in both appearances.
    public static let overviewCard = ShellColor(lightHex: "#FFFFFF", darkHex: "#FFFFFF")

    /// The "+" glyph on the add-tab card.
    public static let addTabGlyph = ShellColor(lightHex: "#242424", darkHex: "#242424")

    public static let separator = ShellColor(lightHex: "#00000014", darkHex: "#FFFFFF1F")

    // MARK: Address bar

    /// Prominent text on the chrome: active tab titles, address text.
    public static let label = ShellColor(lightHex: "#1D1D1F", darkHex: "#F2F2F7")

    /// Address field placeholder / secondary text.
    public static let secondaryLabel = ShellColor(lightHex: "#8A8A8E", darkHex: "#98989D")

    /// The address field's focus ring, matching the macOS accent stroke.
    public static let addressFocusAccent = ShellColor(lightHex: "#007AFFBF", darkHex: "#0A84FFBF")

    /// Placeholder the address field shows with no address — the macOS wording.
    public static let addressPlaceholder = "Search or enter website name"
    /// Fold peek width for a Tab pinned at the strip's end.
    public static let foldPeekWidth: CGFloat = 44
    /// Tab widths on the iPad shell: fixed, not adaptive — an ordinary Tab
    /// is narrow, the current Tab twice as wide.
    public static let ordinaryTabWidth: CGFloat = 60
    public static let currentTabWidth: CGFloat = 120
    /// Per-Tab widths (macOS `CompactToolbarLayout`): the active Tab is the
    /// wide one; inactive Tabs size to their titles.
    public static let activeTabWidth: CGFloat = 230
    public static let activeTabCompressedFloor: CGFloat = 220
    public static let inactiveTabMinWidth: CGFloat = 88
    public static let inactiveTabCompressedFloor: CGFloat = 68
    public static let inactiveTabMaxWidth: CGFloat = 230
    /// Padding around a title an inactive Tab adds (macOS: titleWidth + 46).
    public static let inactiveTabTitlePadding: CGFloat = 46
    /// Outer corner a folded peek keeps while narrowed.
    public static let foldPeekStrokeLayers = 32



    // MARK: Security badge

    /// Page-security tints. One glyph, four states: dark green very safe and
    /// clean, light green safe with caveats, yellow warning, grey unknown.
    public static func securityTint(for state: ShellSecurityState) -> ShellColor {
        switch state {
        case .trusted: ShellColor(lightHex: "#178A3F", darkHex: "#3FBF6A")
        case .fair: ShellColor(lightHex: "#6FBF73", darkHex: "#8FD79B")
        case .warning: ShellColor(lightHex: "#C98A0E", darkHex: "#F0C24A")
        case .unknown: ShellColor(lightHex: "#8A8A8E", darkHex: "#98989D")
        }
    }

    // MARK: Geometry

    /// Whole toolbar (chrome bar) height, the macOS value. The strip is
    /// centred in it, so the tab bottom keeps air above the content area.
    public static let toolbarHeight: CGFloat = 45
    public static let tabStripHeight: CGFloat = 38
    /// Edge Tabs carry the larger outer corners; inner corners stay small.
    public static let edgeTabCornerRadius: CGFloat = 8
    public static let tabCornerRadius: CGFloat = 6
    /// Visible gap between neighbouring Tabs, held constant whether the
    /// strip is resting, folding or unfolding.
    public static let tabSeparation: CGFloat = 4

    /// Overview card metrics (macOS `CardStyle`).
    public static let cardCornerRadius: CGFloat = 10
    public static let cardBorderWidth: CGFloat = 1
    public static let cardShadowOpacity: Double = 0.3
    public static let cardShadowRadius: CGFloat = 5
    public static let cardShadowOffset = CGSize(width: 0, height: 2)
    public static let cardTitleBarHeight: CGFloat = 24
    /// Gap between the card's top edge and its floating title bar.
    public static let cardTitleBarGap: CGFloat = 4
    public static let cardTitleBarHorizontalPadding: CGFloat = 8
    public static let cardTitleBarItemSpacing: CGFloat = 8
    public static let cardCloseButtonSize: CGFloat = 20
    public static let cardCloseIconFontSize: CGFloat = 14
    public static let cardCloseIconOpacity: Double = 0.6
    public static let cardTitleFontSize: CGFloat = 12
    public static let cardTitleOpacity: Double = 0.9
    public static let cardTitlePlaceholder = "New Tab"
}

/// What the current tab's address says about the page's transport security.
/// Mirrors the macOS `TabSecurityState` so both shells name the states the same
/// way; each host maps its own navigation signals onto it.
public enum ShellSecurityState: String, CaseIterable, Sendable {
    /// HTTPS carrying only secure content.
    case trusted
    /// HTTPS that still pulls in insecure content.
    case fair
    /// Plain HTTP.
    case warning
    /// Nothing settled yet, or the address carries no verdict.
    case unknown

    /// Verdict from the address scheme plus the web view's mixed-content answer.
    /// `hasOnlySecureContent` is nil while no web view has reported.
    public static func resolve(url: URL?, hasOnlySecureContent: Bool?) -> ShellSecurityState {
        switch url?.scheme?.lowercased() {
        case "https":
            guard let hasOnlySecureContent else { return .unknown }
            return hasOnlySecureContent ? .trusted : .fair
        case "http":
            return .warning
        default:
            return .unknown
        }
    }

    public var accessibilityTitle: String {
        switch self {
        case .trusted: "Secure connection"
        case .fair: "Secure connection with insecure content"
        case .warning: "Not secure: plain HTTP"
        case .unknown: "Connection security not determined yet"
        }
    }
}

/// Preserves a one-point offset per accumulated Tab until the stack reaches
/// five points. Deeper stacks distribute their contour samples evenly inside
/// that fixed span, so subpixel overlap makes the edge progressively denser
/// without consuming more strip space — the macOS accordion's own rule.
public func shellAccordionStackOffsets(
    stackDepth: Int,
    maximumSpread: CGFloat = 5,
    maximumRenderedContours: Int = 32
) -> [CGFloat] {
    let depth = max(0, stackDepth)
    let spreadLimit = max(0, maximumSpread)
    let renderedDepth = min(depth, max(0, maximumRenderedContours))
    guard renderedDepth > 0, spreadLimit > 0 else { return [] }

    let spread = min(CGFloat(depth), spreadLimit)
    let step = spread / CGFloat(renderedDepth)
    return (1...renderedDepth).map { CGFloat($0) * step }
}
