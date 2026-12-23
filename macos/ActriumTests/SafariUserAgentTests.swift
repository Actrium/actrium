import Testing
@testable import Actrium

struct SafariUserAgentTests {

    @Test func safariVersion_matchesSupportedMacOSMajorMinor() {
        #expect(WebViewHolder.safariVersion(macOSMajor: 26, minor: 1) == "26.1")
        #expect(WebViewHolder.safariVersion(macOSMajor: 27, minor: 0) == "27.0")
    }

    @Test func safariUserAgent_formatsFrozenPlatformAndDerivedVersion() {
        let ua = WebViewHolder.safariUserAgent(macOSMajor: 26, minor: 1)
        #expect(
            ua == "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.1 Safari/605.1.15"
        )
    }
}
