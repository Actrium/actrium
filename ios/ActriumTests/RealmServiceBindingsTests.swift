import XCTest
@testable import Actrium

private final class StubRealmServiceBinding: RealmServiceBindingHandle, @unchecked Sendable {
    let id = UUID()
    private let response: Data

    init(response: String) {
        self.response = Data(response.utf8)
    }

    func call(_ request: RealmServiceCall) async throws -> Data { response }
    func subscribe(events: [String], generation: UInt64) async throws {}
    func suspendEvents(ifGeneration generation: UInt64) async {}
    func stop() async {}
}

final class RealmServiceBindingsTests: XCTestCase {
    private func call() -> RealmServiceCall {
        RealmServiceCall(route: "route", payload: Data(), timeoutMs: 1_000)
    }

    @MainActor
    func testRestoredTabBindingsStayScopedToTheirWindow() async throws {
        let registry = RealmServiceBindings()
        let tabId = UUID()
        let firstWindow = UUID()
        let secondWindow = UUID()
        let first = StubRealmServiceBinding(response: "first")
        let second = StubRealmServiceBinding(response: "second")

        registry.attach(first, to: tabId, windowId: firstWindow)
        registry.attach(second, to: tabId, windowId: secondWindow)

        let firstResponse = try await registry.call(call(), tabId: tabId, windowId: firstWindow)
        let secondResponse = try await registry.call(call(), tabId: tabId, windowId: secondWindow)
        XCTAssertEqual(String(data: firstResponse, encoding: .utf8), "first")
        XCTAssertEqual(String(data: secondResponse, encoding: .utf8), "second")
    }

    @MainActor
    func testClosingOneWindowKeepsTheOtherWindowBinding() async throws {
        let registry = RealmServiceBindings()
        let tabId = UUID()
        let firstWindow = UUID()
        let secondWindow = UUID()
        registry.attach(StubRealmServiceBinding(response: "first"), to: tabId, windowId: firstWindow)
        registry.attach(StubRealmServiceBinding(response: "second"), to: tabId, windowId: secondWindow)

        registry.remove(tabId, windowId: firstWindow)

        XCTAssertNil(registry.binding(for: tabId, windowId: firstWindow))
        XCTAssertNotNil(registry.binding(for: tabId, windowId: secondWindow))
        let remaining = try await registry.call(call(), tabId: tabId, windowId: secondWindow)
        XCTAssertEqual(String(data: remaining, encoding: .utf8), "second")
        do {
            _ = try await registry.call(call(), tabId: tabId, windowId: firstWindow)
            XCTFail("The closed window must not resolve a binding")
        } catch {}
    }
}
