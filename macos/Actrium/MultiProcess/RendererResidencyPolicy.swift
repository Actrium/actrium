import Darwin
import Foundation

nonisolated struct RendererResidencyPolicy {
    enum Pressure {
        case normal, warning, critical

        init?(events: DispatchSource.MemoryPressureEvent) {
            if events.contains(.critical) { self = .critical }
            else if events.contains(.warning) { self = .warning }
            else if events.contains(.normal) { self = .normal }
            else { return nil }
        }

        static func current() -> Self? {
            var bits: UInt32 = 0
            var size = MemoryLayout.size(ofValue: bits)
            guard sysctlbyname("kern.memorystatus_vm_pressure_level", &bits, &size, nil, 0) == 0 else { return nil }
            return Self(events: .init(rawValue: UInt(bits)))
        }
    }

    static let baseline = 10
    let ordinaryLimit: Int

    init(physicalMemory: UInt64) {
        // Initial admission guardrails. The shared system Renderer has a separate slot.
        ordinaryLimit = min(32, max(Self.baseline, Int(physicalMemory >> 30)))
    }

    func canGrow(ordinaryCount: Int, pressure: Pressure) -> Bool {
        switch pressure {
        case .normal: return ordinaryCount < ordinaryLimit
        case .warning: return ordinaryCount < Self.baseline
        case .critical: return false
        }
    }

    static func lastUse(of tabs: Set<UUID>, lookup: (UUID) -> Date?) -> Date? {
        var latest: Date?
        for tab in tabs {
            guard let lastUse = lookup(tab) else { return nil }
            latest = max(latest ?? lastUse, lastUse)
        }
        return latest
    }
}
