import AppKit
import Quartz

/// Quick Look must stay in the process holding the security-scoped URL.
@MainActor
final class GuestOfficePanel: NSPanel {
    let fileId: UUID
    let reloadKey: Int
    private let preview: QLPreviewView

    init?(url: URL, fileId: UUID, reloadKey: Int, parent: NSWindow) {
        guard let view = QLPreviewView(frame: .zero, style: .normal) else { return nil }
        self.fileId = fileId
        self.reloadKey = reloadKey
        preview = view
        let frame = NSRect(x: 0, y: 0, width: min(900, max(420, parent.frame.width - 40)),
                           height: min(820, max(360, parent.frame.height - 100)))
        super.init(contentRect: frame, styleMask: [.titled, .resizable, .fullSizeContentView],
                   backing: .buffered, defer: false)
        title = url.lastPathComponent
        titleVisibility = .hidden
        titlebarAppearsTransparent = true
        isReleasedWhenClosed = false
        contentMinSize = NSSize(width: 400, height: 300)
        layoutReader()
        preview.previewItem = url as NSURL
    }

    private func layoutReader() {
        guard let root = contentView else { return }
        let label = NSTextField(labelWithString: title)
        label.font = .systemFont(ofSize: 16, weight: .semibold)
        label.lineBreakMode = .byTruncatingMiddle
        label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let external = NSButton(title: "Open in…", target: self, action: #selector(openExternally))
        let close = NSButton(title: "Close", target: self, action: #selector(done))
        for button in [external, close] {
            button.isBordered = false
            button.font = .systemFont(ofSize: 15, weight: .semibold)
            button.contentTintColor = .controlAccentColor
        }
        let bar = NSStackView(views: [label, external, close])
        bar.spacing = 20
        bar.orientation = .horizontal
        label.setContentHuggingPriority(.defaultLow, for: .horizontal)
        let divider = NSBox()
        divider.boxType = .separator
        for view in [bar, divider, preview] as [NSView] {
            root.addSubview(view)
            view.translatesAutoresizingMaskIntoConstraints = false
        }
        NSLayoutConstraint.activate([
            bar.leadingAnchor.constraint(equalTo: root.leadingAnchor, constant: 16),
            bar.trailingAnchor.constraint(equalTo: root.trailingAnchor, constant: -16),
            bar.topAnchor.constraint(equalTo: root.topAnchor), bar.heightAnchor.constraint(equalToConstant: 52),
            divider.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            divider.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            divider.topAnchor.constraint(equalTo: bar.bottomAnchor),
            preview.topAnchor.constraint(equalTo: divider.bottomAnchor),
            preview.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            preview.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            preview.bottomAnchor.constraint(equalTo: root.bottomAnchor),
        ])
    }

    @objc private func done() { finish() }
    @objc private func openExternally() { finish(.OK) }
    override func cancelOperation(_ sender: Any?) { finish() }

    func finish(_ response: NSApplication.ModalResponse = .cancel) {
        preview.close()
        sheetParent?.endSheet(self, returnCode: response)
    }
}
