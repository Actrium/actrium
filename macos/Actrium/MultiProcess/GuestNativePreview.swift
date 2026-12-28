import AppKit
import AVKit
import Quartz

/// The RN header lives in the renderer. Quick Look and AVKit share the space below it.
@MainActor
final class GuestNativePreview: NSView {
    let fileId: UUID
    let reloadKey: Int
    private let session: Int
    private let top: CGFloat
    private var preview: QLPreviewView?
    private var video: AVPlayerView?
    private(set) var editor: GuestTextEditor?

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

    func showEditor(_ editor: GuestTextEditor, on surface: RendererSurfaceHostView) async throws {
        self.editor = editor
        attach(to: surface)
        editor.view.frame = bounds
        addSubview(editor.view)
        try await editor.load()
        if !isHidden { window?.makeFirstResponder(editor.view) }
    }

    func showVideo(_ player: AVPlayer, on surface: RendererSurfaceHostView) {
        attach(to: surface)
        let view = AVPlayerView(frame: bounds)
        view.autoresizingMask = [.width, .height]
        view.controlsStyle = .floating
        view.showsFullScreenToggleButton = true
        view.player = player
        video = view
        addSubview(view)
    }

    func attach(to surface: RendererSurfaceHostView) {
        if superview !== surface {
            detach()
            surface.addSubview(self)
            surface.nativePreview = self
        }
        updateFrame(in: surface)
    }

    func updateFrame(in surface: RendererSurfaceHostView) {
        let area = surface.bounds
        let next = NSRect(x: area.minX, y: area.minY + top, width: area.width, height: max(0, area.height - top))
        if frame != next { frame = next }
        let hidden = !surface.isFocusedTab || !surface.allowsInput || frame.isEmpty
        if hidden && !isHidden {
            video?.player?.pause()
            relinquishFocus(in: surface)
        }
        if isHidden != hidden { isHidden = hidden }
    }

    func detach() {
        video?.player?.pause()
        guard let surface = superview as? RendererSurfaceHostView else { return }
        relinquishFocus(in: surface)
        surface.nativePreview = nil
        removeFromSuperview()
    }

    private func relinquishFocus(in surface: RendererSurfaceHostView) {
        guard let responder = window?.firstResponder as? NSView, responder.isDescendant(of: self) else { return }
        window?.makeFirstResponder(surface.allowsInput && surface.isFocusedTab ? surface : nil)
    }

    func finish() {
        detach()
        video?.player?.replaceCurrentItem(with: nil)
        video?.player = nil
        video = nil
        editor?.finish()
        editor = nil
        preview?.close()
        preview = nil
    }
}
