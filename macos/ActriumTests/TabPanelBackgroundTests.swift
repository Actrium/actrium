import AppKit
import SwiftUI
import XCTest
@testable import Actrium

@MainActor
final class TabPanelBackgroundTests: XCTestCase {
    func testGuestUsesWorkspaceBeforeAndAfterScriptArrival() {
        let app = NSApplication.shared
        let original = app.appearance
        defer { app.appearance = original }

        for name in [NSAppearance.Name.aqua, .darkAqua] {
            app.appearance = NSAppearance(named: name)
            XCTAssertEqual(AppColors.usesDarkAppearance, name == .darkAqua)
            for type in [TabContentType.empty, .reactNative(bundleFingerprint: "script.test")] {
                XCTAssertEqual(type.panelBackground("#ffffff"), AppColors.workspaceBackgroundColor)
            }
        }
    }

    func testStartPageAndWebKeepTheirBackgrounds() throws {
        _ = NSApplication.shared
        let start = TabContentType.native(type: .startPage)
        XCTAssertEqual(start.panelBackground("#ffffff"), AppColors.overviewCardBackgroundColor)
        let web = TabContentType.web(url: try XCTUnwrap(URL(string: "https://example.com")))
        let color = "hsl(180, 50%, 25%)"
        XCTAssertEqual(web.panelBackground(color), Color(hslString: color))
    }
}
