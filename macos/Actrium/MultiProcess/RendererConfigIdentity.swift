import Foundation

/// Compare large script buffers separately so layout updates only encode small metadata.
struct RendererConfigIdentity: Equatable {
    private let metadata: Data
    private let unifiedScript: String?
    private let leftPanelScript: String?

    init?(_ config: [String: Any]) {
        var fields = config
        fields["containerWidth"] = nil
        fields["containerHeight"] = nil
        unifiedScript = fields["unifiedScript"] as? String
        leftPanelScript = fields["leftPanelScript"] as? String
        if unifiedScript != nil { fields["unifiedScript"] = nil }
        if leftPanelScript != nil { fields["leftPanelScript"] = nil }
        guard JSONSerialization.isValidJSONObject(fields),
              let data = try? JSONSerialization.data(withJSONObject: fields, options: [.sortedKeys])
        else { return nil }
        metadata = data
    }

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.metadata == rhs.metadata
            && sameBytes(lhs.unifiedScript, rhs.unifiedScript)
            && sameBytes(lhs.leftPanelScript, rhs.leftPanelScript)
    }

    // Swift String equality normalizes Unicode, but JS source must match byte for byte.
    private static func sameBytes(_ lhs: String?, _ rhs: String?) -> Bool {
        guard var lhs, var rhs else { return lhs == nil && rhs == nil }
        return lhs.withUTF8 { a in
            rhs.withUTF8 { b in
                a.count == b.count && (a.baseAddress == b.baseAddress || a.elementsEqual(b))
            }
        }
    }
}
