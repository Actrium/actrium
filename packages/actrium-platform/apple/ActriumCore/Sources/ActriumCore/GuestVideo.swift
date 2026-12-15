import AVFoundation
import Foundation

public enum GuestVideo {
    public static func supports(_ name: String) -> Bool {
        ["mp4", "mov", "m4v", "webm", "mkv", "avi", "mpeg", "mpg", "3gp"]
            .contains((name as NSString).pathExtension.lowercased())
    }

    @MainActor
    public static func player(for url: URL) async throws -> AVPlayer {
        guard url.isFileURL, supports(url.lastPathComponent) else { throw CocoaError(.fileReadUnsupportedScheme) }
        // A picker grant covers only the selected file, including for reference movies.
        let asset = AVURLAsset(url: url, options: [
            AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue
        ])
        guard try await asset.load(.isPlayable),
              let track = try await asset.loadTracks(withMediaType: .video).first,
              try await track.load(.isPlayable) else { throw CocoaError(.fileReadCorruptFile) }
        try Task.checkCancellation()
        let player = AVPlayer(playerItem: AVPlayerItem(asset: asset))
        player.allowsExternalPlayback = false
        return player
    }
}
