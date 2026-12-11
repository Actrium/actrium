import Foundation
import Testing
@testable import Actrium

struct RendererResidencyPolicyTests {
    private let gib: UInt64 = 1 << 30

    @Test func atLeastTenOrdinaryFrontsCanStayResidentUnderNormalPressure() {
        let policy = RendererResidencyPolicy(physicalMemory: 4 * gib)
        for count in 0..<10 {
            #expect(policy.canGrow(ordinaryCount: count, pressure: .normal))
        }
        #expect(!policy.canGrow(ordinaryCount: 10, pressure: .normal))
    }

    @Test func growthBeyondBaselineIsBoundedAndPressureDependent() {
        let policy = RendererResidencyPolicy(physicalMemory: 16 * gib)
        #expect(policy.canGrow(ordinaryCount: 10, pressure: .normal))
        #expect(!policy.canGrow(ordinaryCount: 10, pressure: .warning))
        #expect(!policy.canGrow(ordinaryCount: 1, pressure: .critical))
        #expect(!policy.canGrow(ordinaryCount: 16, pressure: .normal))
        #expect(RendererResidencyPolicy(physicalMemory: .max).ordinaryLimit == 32)
    }

    @Test func pressureFlagsConservativelyResolveCombinedNotifications() {
        #expect(RendererResidencyPolicy.Pressure(events: []) == nil)
        #expect(RendererResidencyPolicy.Pressure(events: .normal) == .normal)
        #expect(RendererResidencyPolicy.Pressure(events: [.normal, .warning]) == .warning)
        #expect(RendererResidencyPolicy.Pressure(events: [.critical, .warning]) == .critical)
    }

    @Test func sharedRendererRankUsesMostRecentTabAndRequiresAllTabsEligible() {
        let first = UUID(), second = UUID()
        let earlier = Date(timeIntervalSince1970: 100), later = Date(timeIntervalSince1970: 300)
        #expect(RendererResidencyPolicy.lastUse(of: [first, second]) { $0 == first ? earlier : later } == later)
        #expect(RendererResidencyPolicy.lastUse(of: [first, second]) { $0 == first ? earlier : nil } == nil)
        #expect(RendererResidencyPolicy.lastUse(of: []) { _ in earlier } == nil)
    }
}
