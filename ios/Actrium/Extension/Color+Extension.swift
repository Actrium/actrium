import SwiftUI

extension Color {
    init(hex: String, opacity: Double = 1.0) {
        let hex = hex.trimmingCharacters(in: CharacterSet.alphanumerics.inverted)
        var int: UInt64 = 0
        Scanner(string: hex).scanHexInt64(&int)

        let r, g, b, a: UInt64
        switch hex.count {
        case 3: // RGB (12-bit)
            (r, g, b, a) = (
                (int >> 8) * 17,
                (int >> 4 & 0xF) * 17,
                (int & 0xF) * 17,
                255
            )
        case 6: // RGB (24-bit)
            (r, g, b, a) = (
                int >> 16,
                int >> 8 & 0xFF,
                int & 0xFF,
                255
            )
        case 8: // RGBA (32-bit)
            (r, g, b, a) = (
                int >> 24 & 0xFF,
                int >> 16 & 0xFF,
                int >> 8 & 0xFF,
                int & 0xFF
            )
        default:
            (r, g, b, a) = (1, 1, 1, 255) // fallback: white
        }

        self.init(
            .sRGB,
            red: Double(r) / 255,
            green: Double(g) / 255,
            blue: Double(b) / 255,
            opacity: Double(a) / 255 * opacity
        )
    }

    // Theme Colour - AutoAdapt to Light/Dark Mode
    static func themed(light: String, dark: String, opacity: Double = 1.0) -> Color {
        let themeManager = ThemeManager.shared

        if themeManager.isSystemTheme {
            // Follow System Settings. Keep the colour dynamic: resolving it to a
            // CGColor here would freeze the style in effect when the view body
            // ran, so the chrome would not follow a live light/dark switch.
            return Color(uiColor: UIColor { traitCollection in
                let hex = (traitCollection.userInterfaceStyle == .dark) ? dark : light
                return UIColor(Color(hex: hex, opacity: opacity))
            })
        } else {
            return themeManager.isDarkMode
                ? Color(hex: dark, opacity: opacity)
                : Color(hex: light, opacity: opacity)
        }
    }

    static var divider: Color {
        themed(light: "#DFDFDF", dark: "#3D3D3D")
    }

    static var cardBackground: Color {
        themed(light: "#FBF9F7", dark: "#2C2C2E")
    }
}
