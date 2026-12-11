import Foundation
import Testing
@testable import Actrium

@MainActor
struct RendererHostRequestsTests {
    @Test func requestsProtectOnlyTheirTabFromAdmissionThroughLastCompletion() async {
        let requests = RendererHostRequests()
        let tab = UUID()
        let finishFirst = requests.begin(for: tab)
        #expect(requests.isBusy(tab))
        #expect(!requests.isBusy(UUID()))
        let task = requests.enqueue(for: tab) {
            #expect(requests.isBusy(tab))
        }
        finishFirst()
        #expect(requests.isBusy(tab))
        await task.value
        #expect(!requests.isBusy(tab))
    }
}
