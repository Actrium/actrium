import Foundation
import ImageIO
import UniformTypeIdentifiers

/// iOS counterpart of the macOS `GuestFileAccessCall` file-read contract.
///
/// The macOS renderer process owns security-scoped file handles and serves
/// `read`/`image`/`thumbnail` over IPC. iOS keeps the picked bytes in the
/// module's in-memory attachment cache, so the same operations run directly on
/// that snapshot. Chunk and preview limits mirror `GuestFileAccessCall` and
/// `RendererAttachmentThumbnail`.
enum GuestFileAccess {
    static let chunkBytes = 256 * 1024
    static let previewBytes = 2 * 1024 * 1024
    static let thumbnailBytes = 12 * 1024

    enum Operation: String {
        case read, image, thumbnail, preview, pdfPage, external, release
    }

    enum Failure: LocalizedError {
        case invalidOffset

        var errorDescription: String? {
            switch self {
            case .invalidOffset: "Invalid selected file read offset."
            }
        }
    }

    private static let rasterTypes: Set<String> = [
        UTType.png.identifier, UTType.jpeg.identifier, UTType.gif.identifier, UTType.bmp.identifier,
        UTType.tiff.identifier, "org.webmproject.webp", "public.heic", "public.heif", "public.avif",
    ]

    /// Returns one bounded chunk starting at `offset`.
    static func read(_ data: Data, offset: Int, count: Int = chunkBytes) throws -> Data {
        guard offset >= 0, offset <= data.count, count >= 0 else { throw Failure.invalidOffset }
        let end = min(offset + count, data.count)
        return data.subdata(in: offset..<end)
    }

    /// Renders a bounded JPEG preview (or a 128 px thumbnail) for raster data.
    /// Returns nil when the bytes are not a supported raster image.
    static func image(_ data: Data, thumbnail: Bool) -> Data? {
        guard let source = CGImageSourceCreateWithData(
                  data as CFData, [kCGImageSourceShouldCache: false] as CFDictionary
              ),
              let type = CGImageSourceGetType(source) as String?,
              rasterTypes.contains(type),
              let metadata = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = metadata[kCGImagePropertyPixelWidth] as? Int, (1...8192).contains(width),
              let height = metadata[kCGImagePropertyPixelHeight] as? Int, (1...8192).contains(height)
        else { return nil }

        let limit = thumbnail ? thumbnailBytes : previewBytes
        for pixels in thumbnail ? [128] : [2048, 1024, 512] {
            let options: [CFString: Any] = [
                kCGImageSourceThumbnailMaxPixelSize: pixels,
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
            ]
            guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else {
                return nil
            }
            let hasAlpha = [.first, .last, .premultipliedFirst, .premultipliedLast].contains(image.alphaInfo)
            let rendered = !thumbnail && hasAlpha
                ? encode(image, type: .png, limit: limit)
                : encode(image, quality: 0.85, limit: limit) ?? encode(image, quality: 0.42, limit: limit)
            if let rendered { return rendered }
        }
        return nil
    }

    private static func encode(
        _ image: CGImage, type: UTType = .jpeg, quality: Double? = nil, limit: Int
    ) -> Data? {
        let output = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(
            output, type.identifier as CFString, 1, nil
        ) else { return nil }
        let options = quality.map { [kCGImageDestinationLossyCompressionQuality: $0] as CFDictionary }
        CGImageDestinationAddImage(destination, image, options)
        guard CGImageDestinationFinalize(destination), output.length <= limit else { return nil }
        return output as Data
    }
}
