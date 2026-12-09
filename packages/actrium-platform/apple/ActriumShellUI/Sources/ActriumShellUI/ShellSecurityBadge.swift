import SwiftUI

/// Page-security badge drawn ahead of the current tab's icon. The artwork is
/// the design's own vector shield (outlined shield with a check), tinted per
/// state: dark green very safe and clean, light green safe with caveats, yellow
/// warning, grey unknown.
///
/// Shared by both hosts so the badge cannot drift between them.
public struct ShellSecurityBadge: View {
    public let state: ShellSecurityState

    public init(state: ShellSecurityState) {
        self.state = state
    }

    /// Decoded once from the vector source below; template rendering supplies
    /// the state tint, so the artwork stays a single black-on-alpha glyph.
    private static let glyph: PlatformImage? = {
        guard let data = tabSecurityBadgeSVG.data(using: .utf8),
              let image = PlatformImage(data: data) else { return nil }
        return image.asTemplate()
    }()

    public var body: some View {
        Group {
            if let glyph = Self.glyph {
                Image(platformImage: glyph)
                    .renderingMode(.template)
                    .resizable()
                    .interpolation(.high)
                    .aspectRatio(contentMode: .fit)
            } else {
                // Keeps the badge meaningful if the vector source ever fails to
                // decode.
                Image(systemName: "checkmark.shield")
                    .font(.system(size: 12, weight: .medium))
            }
        }
        .frame(width: 14, height: 14)
        .foregroundStyle(ShellTheme.securityTint(for: state).dynamic)
        .accessibilityLabel(state.accessibilityTitle)
    }
}

/// Shield-with-check artwork, kept as the design's vector source (viewBox
/// 28.35) so the badge scales cleanly at any size.
private let tabSecurityBadgeSVG = """
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 28.35 28.35"><path d="M20.71,4.82c-.13.15-1.47,1.13-1.63,1.16-.33.06-1.01-.28-1.34-.42-.53-.24-1.1-.54-1.62-.81-.49-.26-1.44-.93-1.87-1.07-.13-.04-.25-.08-.39-.05-2.63,1.56-5.43,2.88-8.42,3.61l-.37.4c0,4.28.57,8.45,3.04,12.03,1.25,1.82,3.55,4.13,5.39,5.35.45.3.45.31.91.03,2.37-1.49,5.37-4.83,6.6-7.34.96-1.95,1.1-3.42,1.58-5.46.22-.92,1.54-1.92,2.13-2.67.22-.05.16.47.16.61-.29,7.21-3.72,12.64-9.51,16.71-1.04.73-1.17,1.08-2.34.32-2.93-1.9-6.15-5.19-7.75-8.3s-2.17-6.75-2.27-10.26c-.02-.61-.08-1.86.03-2.4.05-.25.28-.53.5-.65.59-.31,2.04-.51,2.78-.74,1.54-.48,3.2-1.21,4.62-1.97.81-.43,1.79-1.19,2.55-1.54.35-.16.67-.16,1.02,0,.52.25,1.21.81,1.75,1.12.65.37,1.39.75,2.07,1.07.81.38,1.68.66,2.45,1.07,0,.07-.03.14-.08.2Z"/><path d="M26.6,3.42c.07.05-.32.5-.38.56-1.29,1.37-2.77,2.61-4.05,4.02-3.15,3.47-4.95,6.58-7.02,10.62-.61,1.19-1.36,1.51-2.24.32-1.54-2.07-2.79-4.57-4.27-6.7-.11-.45.06-.76.5-.96.34-.16,1.49-.57,1.82-.55s.61.17.81.41c.68.81,1.19,2.1,1.87,2.87.08.09.18.23.32.17.58-.62,1.06-1.34,1.62-1.98,2.65-3.03,6.18-6.15,9.78-8.2.18-.1,1.13-.66,1.24-.59Z"/></svg>
"""
