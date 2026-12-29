import AppKit
import SwiftUI
import Testing
@testable import Actrium

@MainActor
struct TabSecurityBadgeTests {
    @Test func builtInPagesShowSafeWithoutAWebView() throws {
        for type in [SystemTabType.startPage, .history, .bookmarks, .debug, .actrDiscovery] {
            let tab = Tab(title: type.title, url: type.aboutURL, systemTabType: type)
            #expect(tab.securityBadgeState(assurance: nil) == .trusted)
        }
        #expect(Tab(title: "New Tab", systemTabType: .startPage).securityBadgeState(assurance: nil) == .trusted)
        let url = try #require(URL(string: "about:actr-discovery/\(UUID())"))
        let detail = Tab(title: "Discovery", url: url, systemTabType: SystemTabType.from(url: url))
        #expect(detail.securityBadgeState(assurance: nil) == .trusted)
    }

    @Test func onlyRenderedSystemPagesOverrideTheAddressVerdict() {
        var tab = Tab(title: "Page", url: SystemTabType.startPage.aboutURL)
        #expect(tab.securityBadgeState(assurance: nil) == .unknown)
        tab.url = URL(string: "about:other")
        #expect(tab.securityBadgeState(assurance: nil) == .unknown)
        tab.systemTabType = .history
        tab.url = SystemTabType.history.aboutURL
        #expect(tab.securityBadgeState(assurance: nil) == .trusted)
        tab.url = URL(string: "http://example.com")
        #expect(tab.securityBadgeState(assurance: nil) == .warning)
        tab.url = nil
        tab.securityState = .trusted
        tab.actrOpenFailure = .invalidLink
        #expect(tab.securityBadgeState(assurance: nil) == .unavailable)
        #expect(tab.securityBadgeState(assurance: .trusted) == .unavailable)
        #expect(tab.securityBadgeState(assurance: .danger) == .unavailable)
        tab.actrOpenFailure = nil
        #expect(tab.securityBadgeState(assurance: nil) == .trusted)
        tab.unifiedScript = "guest"
        #expect(tab.securityBadgeState(assurance: nil) == .unknown)
        #expect(tab.securityBadgeState(assurance: .danger) == .danger)
        tab.unifiedScript = nil
        tab.systemTabType = nil
        tab.url = URL(string: "https://example.com")
        tab.securityState = .fair
        #expect(tab.securityBadgeState(assurance: nil) == .fair)
    }

    @Test func previousPageCannotSupplyAnUnboundGuestsVerdict() {
        var tab = Tab(title: "Web", url: URL(string: "https://example.com"))
        tab.securityState = .trusted
        tab.url = URL(string: "https://next.example.com")
        #expect(tab.securityBadgeState(assurance: nil) == .unknown)
        tab.url = URL(string: "file:///tmp/sample.actr")
        tab.unifiedScript = "guest"
        #expect(tab.securityBadgeState(assurance: nil) == .unknown)
        #expect(tab.securityBadgeState(assurance: .danger) == .danger)
        #expect(tab.showsGuest)
        tab.actrOpenFailure = .unknown
        #expect(!tab.showsGuest)
        #expect(tab.securityBadgeState(assurance: .trusted) == .unavailable)
        tab.actrOpenFailure = nil
        #expect(tab.securityBadgeState(assurance: nil) == .unknown)
    }

    @Test func badgeColorsMatchTheDiscoveryLegend() throws {
        #expect(AppColors.securityBadgeColor(for: .unknown) == .clear)
        let palette: [(TabSecurityState, Int)] = [
            (.trusted, 0x17AD70), (.fair, 0xADF2B9),
            (.warning, 0xFFD36C), (.danger, 0xFF837A), (.unavailable, 0x8E8E93)
        ]
        for (state, expected) in palette {
            let color = try #require(NSColor(AppColors.securityBadgeColor(for: state)).usingColorSpace(.sRGB))
            let rgb = [color.redComponent, color.greenComponent, color.blueComponent]
                .reduce(0) { ($0 << 8) | Int(($1 * 255).rounded()) }
            #expect(rgb == expected)
        }
    }
}
