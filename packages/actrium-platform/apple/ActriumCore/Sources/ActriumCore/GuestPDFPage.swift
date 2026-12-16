import Foundation
import ImageIO
import PDFKit
import UniformTypeIdentifiers

/// A bounded, display-only page. The original document stays in the native host.
public struct GuestPDFPage: Sendable {
    public let count: Int
    public let width: Int
    public let height: Int
    public let jpeg: Data

    public init(document: PDFDocument?, index: Int) throws {
        guard let document, !document.isLocked, (1...100_000).contains(document.pageCount),
              (0..<document.pageCount).contains(index), let page = document.page(at: index),
              let ref = page.pageRef else { throw CocoaError(.fileReadCorruptFile) }
        let bounds = page.bounds(for: .cropBox)
        let rotated = page.rotation % 180 != 0
        let w = rotated ? bounds.height : bounds.width
        let h = rotated ? bounds.width : bounds.height
        guard w.isFinite, h.isFinite, w >= 1, h >= 1 else { throw CocoaError(.fileReadCorruptFile) }
        let scale = min(1600 / w, 4096 / h, sqrt(2_000_000 / (w * h)))
        count = document.pageCount
        width = max(1, Int(w * scale))
        height = max(1, Int(h * scale))
        guard let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8,
                                      bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
                                      bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else {
            throw CocoaError(.fileReadUnknown)
        }
        let target = CGRect(x: 0, y: 0, width: width, height: height)
        context.setFillColor(gray: 1, alpha: 1)
        context.fill(target)
        context.concatenate(ref.getDrawingTransform(.cropBox, rect: target, rotate: 0, preserveAspectRatio: true))
        context.drawPDFPage(ref)
        guard let image = context.makeImage() else { throw CocoaError(.fileReadUnknown) }
        jpeg = try Self.encode(image)
    }

    private static func encode(_ image: CGImage) throws -> Data {
        for quality in [0.86, 0.58] {
            let bytes = NSMutableData()
            guard let output = CGImageDestinationCreateWithData(bytes, UTType.jpeg.identifier as CFString, 1, nil)
            else { break }
            CGImageDestinationAddImage(output, image, [kCGImageDestinationLossyCompressionQuality: quality] as CFDictionary)
            if CGImageDestinationFinalize(output), bytes.length <= 2 * 1024 * 1024 { return bytes as Data }
        }
        throw CocoaError(.fileReadUnknown)
    }
}
