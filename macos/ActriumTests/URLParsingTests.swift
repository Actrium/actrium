import ActrBindings
import ActriumCore
import Foundation
import Testing
@testable import Actrium

@MainActor
struct URLParsingTests {
    private let vm = BrowserViewModel()

    @Test func libraryLinksLoadInNewTabsAndKeepTheSourcePage() throws {
        let viewModel = BrowserViewModel(saveBrowserSession: { _, _ in })
        let address = try #require(URL(string: "https://example.com/docs/start?tab=one"))
        for page: SystemTabType in [.history, .bookmarks] {
            let source = viewModel.openSystemTab(page)
            let count = viewModel.tabs.count
            viewModel.openURLInNewTab(address)

            #expect(viewModel.tabs.count == count + 1)
            #expect(viewModel.currentTabId != source.id)
            #expect(viewModel.currentTab?.url == address)
            #expect(viewModel.tabs.first { $0.id == source.id }?.url == page.aboutURL)
        }
    }

    @Test func packageLinksKeepTheirExistingConfirmationFlow() throws {
        let viewModel = BrowserViewModel(saveBrowserSession: { _, _ in })
        let source = viewModel.openSystemTab(.history)
        let address = try #require(URL(string: "https://example.com/\(UUID())/front.actr"))
        let tabIDs = viewModel.tabs.map(\.id)

        viewModel.openURLInNewTab(address)

        #expect(viewModel.pendingPackageDownload?.url == address)
        #expect(viewModel.tabs.map(\.id) == tabIDs)
        #expect(viewModel.currentTabId == source.id)
    }

    // MARK: - Full URL Pass-through

    @Test func parseURL_httpURL_passesThrough() {
        let url = vm.parseURL("http://example.com")
        #expect(url?.absoluteString == "http://example.com")
    }

    @Test func parseURL_httpsURL_passesThrough() {
        let url = vm.parseURL("https://www.google.com/search?q=test")
        #expect(url?.absoluteString == "https://www.google.com/search?q=test")
    }

    @Test func parseURL_aboutURL_passesThrough() {
        let url = vm.parseURL("about:home")
        #expect(url?.absoluteString == "about:home")
    }

    @Test func bothHomeAddressesMapToTheStartPage() throws {
        for address in ["about:home", "about:blank"] {
            let url = try #require(URL(string: address))
            #expect(SystemTabType.from(url: url) == .startPage)
        }
    }

    @Test func actrDiscoveryNavigatesInTheCurrentTab() throws {
        let sourceId = try #require(vm.currentTabId)
        let bindings = RealmServiceBindings.shared
        bindings.attach(try makeRealmBinding(), to: sourceId)
        defer { bindings.remove(sourceId) }
        let other = vm.addNewTab(focusAddressBar: false)
        vm.switchToTab(id: sourceId)

        vm.navigateCurrentTab(to: "about:actr-discovery")

        #expect(vm.currentTab?.systemTabType?.rawValue == "actrDiscovery")
        #expect(vm.currentTab?.url?.absoluteString == "about:actr-discovery")
        #expect(vm.currentTab?.contentType == .reactNative(bundleFingerprint: "system.actrDiscovery"))
        #expect(vm.currentTabId == sourceId)
        #expect(vm.tabs.map(\.id) == [sourceId, other.id])
        #expect(bindings.binding(for: sourceId) == nil)
    }

    @Test func parseURL_settingsPage_passesThrough() {
        let url = vm.parseURL("about:settings")
        #expect(url?.absoluteString == "about:settings")
    }

    @Test func parseURL_actrScheme_passesThrough() {
        let url = vm.parseURL("actr://localhost:8081/echo")
        #expect(url?.absoluteString == "actr://localhost:8081/echo")
        #expect(vm.isLocalFilePath("actr://localhost:8081/echo") == false)
    }

    @Test func fileURL_isRecognizedAsLocalPath() {
        #expect(vm.isLocalFilePath("file:///tmp/example.actr"))
    }

    @Test func plainArchivePath_isStillRecognizedAsLocalPath() {
        #expect(vm.isLocalFilePath("/tmp/example.actr"))
        #expect(vm.isLocalFilePath("example.actr"))
    }

    // MARK: - Domain-like Input (auto-prefix https)

    @Test func parseURL_domainWithDot_addsHttps() {
        let url = vm.parseURL("example.com")
        #expect(url?.absoluteString == "https://example.com")
    }

    @Test func parseURL_domainWithSubdomain_addsHttps() {
        let url = vm.parseURL("www.google.com")
        #expect(url?.absoluteString == "https://www.google.com")
    }

    @Test func parseURL_domainWithPath_addsHttps() {
        let url = vm.parseURL("github.com/user/repo")
        #expect(url?.absoluteString == "https://github.com/user/repo")
    }

    @Test func parseURL_ipAddress_addsHttps() {
        let url = vm.parseURL("192.168.1.1")
        #expect(url?.absoluteString == "https://192.168.1.1")
    }

    // MARK: - Search Query Fallback

    @Test func parseURL_plainText_fallsToSearch() {
        let url = vm.parseURL("hello world")
        #expect(url != nil)
        let str = url!.absoluteString
        #expect(str.contains("google.com") || str.contains("bing.com") || str.contains("duckduckgo.com"))
    }

    @Test func parseURL_singleWord_fallsToSearch() {
        let url = vm.parseURL("weather")
        #expect(url != nil)
        let str = url!.absoluteString
        #expect(str.contains("google.com") || str.contains("bing.com") || str.contains("duckduckgo.com"))
    }

    @Test func parseURL_textWithSpaceAndDot_fallsToSearch() {
        // Contains both space and dot — should be treated as search
        let url = vm.parseURL("hello world. how are you")
        #expect(url != nil)
        let str = url!.absoluteString
        #expect(str.contains("google.com") || str.contains("bing.com") || str.contains("duckduckgo.com"))
    }

    private func makeRealmBinding() throws -> RealmServiceBinding {
        let profile = RealmProfileInfo(
            realmName: "demo@example.test", displayName: "Demo", status: "active", sequence: 1,
            primaryPackage: "service", frontPackage: "front", packages: [],
            packageHref: "https://example.test/front.actr", packageSha256: "",
            packageType: "example.test/front@1.0.0", serviceHref: "https://example.test/service.actr",
            serviceSha256: "", serviceType: "example.test/service@1.0.0",
            issuerUrl: "https://example.test/issuer", providerId: "example.test"
        )
        let body = Data(#"{"provider":{"signaling":[{"url":"wss://example.test","priority":0}],"ice":[]}}"#.utf8)
        return try RealmServiceBinding(
            profile: profile, verifiedProfileBody: body, front: Data(),
            metadata: ActriumSessionMetadata(
                program: ProgramRelease(publisher: "example.test", name: "service", version: "1.0.0"),
                packageDigest: Data(), guestDigest: Data(), protocolFingerprint: Data(),
                runtime: ActriumRuntime(actriumVersion: "1.0.0", frontHostApi: "1.0", keelApi: "1.0"),
                programCapabilities: [], routes: []
            ),
            trustedFrontKey: Data(), capabilitiesJSON: #"{"hostModules":{}}"#
        )
    }
}
