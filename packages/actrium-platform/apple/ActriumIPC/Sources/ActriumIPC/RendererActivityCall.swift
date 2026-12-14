import Foundation

/// The Broker admits work against the tab's current document before the Helper starts it.
public struct RendererActivityCall: Codable, Sendable, Equatable {
    public static let begin = "com.actrium.rendererActivity.begin"
    public static let end = "com.actrium.rendererActivity.end"
    public static let granted = "com.actrium.rendererActivity.granted"
    public static let denied = "com.actrium.rendererActivity.denied"

    public let id: UUID
    public let reloadKey: Int

    public init(id: UUID, reloadKey: Int) {
        self.id = id
        self.reloadKey = reloadKey
    }

    public init?(json: String) {
        guard json.utf8.count <= 256,
              let parsed = try? JSONDecoder().decode(Self.self, from: Data(json.utf8)) else { return nil }
        self = parsed
    }

    public func encoded() throws -> String {
        try String(decoding: JSONEncoder().encode(self), as: UTF8.self)
    }
}
