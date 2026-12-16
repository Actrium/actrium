import SwiftUI
import Testing
@testable import Actrium

private struct SurfaceProbe: NSViewRepresentable {
    let mounted: (NSView) -> Void

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        mounted(view)
        return view
    }

    func updateNSView(_ view: NSView, context: Context) {}
}

@MainActor
struct RendererLayoutTests {
    // Changes to isFocused or isTransitioning must preserve the surface's structural identity.
    // This probe covers the layout modifier only. Its caller must also keep a single view branch.
    @Test func focusChangesKeepTheSameSurfaceAndPosition() throws {
        var mounts: [NSView] = []
        func layer(_ rect: CGRect) -> some View {
            SurfaceProbe { mounts.append($0) }
                .frame(width: rect.width, height: rect.height)
                .modifier(RendererSurfaceLayout(origin: rect.origin))
                .frame(width: 800, height: 600)
        }

        let viewport = CGRect(x: 0, y: 0, width: 800, height: 600)
        let card = CGRect(x: 60, y: 40, width: 200, height: 150)
        let host = NSHostingView(rootView: layer(viewport))
        host.frame = viewport
        host.layoutSubtreeIfNeeded()
        for rect in [card, viewport.offsetBy(dx: -860, dy: 0), viewport] {
            host.rootView = layer(rect)
            host.layoutSubtreeIfNeeded()
            #expect(mounts.count == 1)
            let surface = try #require(mounts.last)
            #expect(surface.convert(surface.bounds, to: host) == rect)
        }
    }
}
