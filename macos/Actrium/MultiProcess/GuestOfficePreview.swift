import AppKit
import Quartz

/// The RN header lives in the renderer. Only Quick Look lives above its remote content layer.
@MainActor
final class GuestOfficePreview: NSView {
    let fileId: UUID
    let reloadKey: Int
    private let session: Int
    private let top: CGFloat
    private var preview: QLPreviewView?

    init(fileId: UUID, reloadKey: Int, session: Int, top: CGFloat) {
        self.fileId = fileId
        self.reloadKey = reloadKey
        self.session = session
        self.top = top
        super.init(frame: .zero)
        wantsLayer = true
        layer?.zPosition = 1
        layer?.masksToBounds = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { return nil }

    func matches(fileId: UUID, reloadKey: Int, session: Int) -> Bool {
        self.fileId == fileId && self.reloadKey == reloadKey && self.session == session
    }

    func show(_ url: URL, on surface: RendererSurfaceHostView) throws {
        attach(to: surface)
        guard let view = QLPreviewView(frame: bounds, style: .normal) else {
            detach()
            throw RendererFileImport.PreviewFailure.unsupported
        }
        // The overlay may leave its window and reattach. Only finish() ends the preview session.
        view.shouldCloseWithWindow = false
        preview = view
        view.autoresizingMask = [.width, .height]
        addSubview(view)
        view.previewItem = url as NSURL
    }

    func attach(to surface: RendererSurfaceHostView) {
        if superview !== surface {
            detach()
            surface.addSubview(self)
            surface.officePreview = self
        }
        updateFrame(in: surface)
    }

    func updateFrame(in surface: RendererSurfaceHostView) {
        let area = surface.bounds
        let next = NSRect(x: area.minX, y: area.minY + top, width: area.width, height: max(0, area.height - top))
        if frame != next { frame = next }
        let hidden = !surface.isFocusedTab || !surface.allowsInput || frame.isEmpty
        if hidden && !isHidden { relinquishFocus(in: surface) }
        if isHidden != hidden { isHidden = hidden }
    }

    func detach() {
        guard let surface = superview as? RendererSurfaceHostView else { return }
        relinquishFocus(in: surface)
        surface.officePreview = nil
        removeFromSuperview()
    }

    private func relinquishFocus(in surface: RendererSurfaceHostView) {
        guard let responder = window?.firstResponder as? NSView, responder.isDescendant(of: self) else { return }
        window?.makeFirstResponder(surface.allowsInput && surface.isFocusedTab ? surface : nil)
    }

    func finish() {
        detach()
        preview?.close()
        preview = nil
    }
}
