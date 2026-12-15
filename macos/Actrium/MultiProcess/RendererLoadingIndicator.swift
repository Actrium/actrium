import AppKit

extension NSProgressIndicator {
    @MainActor
    static func rendererLoadingIndicator(in host: NSView) -> NSProgressIndicator {
        let spinner = NSProgressIndicator()
        spinner.style = .spinning
        spinner.isDisplayedWhenStopped = false
        spinner.setAccessibilityLabel(NSLocalizedString("Loading Front", comment: "Renderer progress"))
        spinner.translatesAutoresizingMaskIntoConstraints = false
        host.addSubview(spinner)
        NSLayoutConstraint.activate([
            spinner.centerXAnchor.constraint(equalTo: host.centerXAnchor),
            spinner.centerYAnchor.constraint(equalTo: host.centerYAnchor)
        ])
        return spinner
    }
}
