import SwiftUI

/// The overview card remains selectable while its Front has no running surface.
struct UnloadedFrontPreview: View {
    let tabId: UUID
    let title: String

    init?(tabId: UUID, title: String, isOverview: Bool, isUnloaded: Bool) {
        guard isOverview, isUnloaded else { return nil }
        self.tabId = tabId
        self.title = title
    }

    var thumbnail: NSImage? { TabSnapshotCacheManager.shared.overviewSnapshot(for: tabId) }

    var body: some View {
        ZStack {
            Color(nsColor: .windowBackgroundColor)
            if let thumbnail {
                Image(nsImage: thumbnail)
                    .resizable()
                    .scaledToFit()
            } else {
                Text("Select this tab to reload it.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .padding(8)
            }
        }
        .allowsHitTesting(false)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: title))
        .accessibilityHint(Text("Select this tab to reload it."))
    }
}
