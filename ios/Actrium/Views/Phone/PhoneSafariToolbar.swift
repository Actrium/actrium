import SwiftUI

/// Safari-style bottom controls for iPhone.
///
/// There is no bar plate: three floating Liquid Glass elements sit over the
/// page — a navigation control on the left, the address capsule in the middle
/// and the view switcher on the right. The navigation control starts as a bare
/// back circle and morphs into a back/forward capsule once tapped.
struct PhoneSafariToolbar: View {
    let tab: Tab?
    @ObservedObject var viewModel: BrowserViewModel
    /// Opens the tab switcher (the view-switching button).
    var onTabs: () -> Void

    @State private var isNavigationExpanded = false
    @State private var isEditingAddress = false
    @State private var draftAddress = ""
    @FocusState private var isAddressFocused: Bool
    @Namespace private var navigationGlass

    private var canGoBack: Bool { viewModel.canGoBack(for: tab?.id) }
    private var canGoForward: Bool { viewModel.canGoForward(for: tab?.id) }

    private var controlHeight: CGFloat {
        ActriumTheme.Metrics.iosControlHeight
    }

    var body: some View {
        HStack(spacing: ActriumTheme.Metrics.iosControlSpacing) {
            navigationControl
            addressCapsule
            viewSwitchingButton
        }
        .padding(.horizontal, 14)
        .padding(.bottom, ActriumTheme.Metrics.iosControlBottomPadding)
    }

    // MARK: - Navigation control

    /// Collapsed: a single back circle. Expanded: the same base grows into one
    /// capsule wrapping a back/forward pair.
    private var navigationControl: some View {
        GlassEffectContainer(spacing: 6) {
            Group {
                if isNavigationExpanded {
                    // The base itself becomes one capsule that wraps both
                    // glyphs, with a hairline between them.
                    HStack(spacing: 0) {
                        navigationGlyph("chevron.left", enabled: canGoBack) {
                            viewModel.goBack()
                            collapseNavigation()
                        }
                        Rectangle()
                            .fill(ActriumTheme.separator)
                            .frame(width: 0.5, height: controlHeight * 0.45)
                        navigationGlyph("chevron.right", enabled: canGoForward) {
                            viewModel.goForward()
                            collapseNavigation()
                        }
                    }
                    .asGlassEffect(in: Capsule(), interactive: false)
                    .asGlassEffectID("navigationControl", in: navigationGlass)
                } else {
                    // Tapping the bare back circle reveals the pair.
                    Button {
                        withAnimation(.smooth(duration: 0.25)) {
                            isNavigationExpanded = true
                        }
                    } label: {
                        glyphLabel("chevron.left", enabled: true)
                    }
                    .asGlassEffect(in: Circle(), interactive: true)
                    .asGlassEffectID("navigationControl", in: navigationGlass)
                }
            }
            .animation(.smooth(duration: 0.25), value: isNavigationExpanded)
        }
    }

    private func glyphLabel(_ symbol: String, enabled: Bool) -> some View {
        Image(systemName: symbol)
            .font(ActriumTheme.Typography.iosControlGlyph)
            .foregroundStyle(ActriumTheme.label)
            .frame(width: controlHeight, height: controlHeight)
            // Matches the macOS toolbar's disabled treatment.
            .opacity(enabled ? 1 : 0.35)
    }

    private func navigationGlyph(
        _ symbol: String,
        enabled: Bool,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            glyphLabel(symbol, enabled: enabled)
        }
        .disabled(!enabled)
    }

    private func collapseNavigation() {
        withAnimation(.smooth(duration: 0.25)) {
            isNavigationExpanded = false
        }
    }

    // MARK: - Address capsule

    private var addressCapsule: some View {
        HStack(spacing: 8) {
            Image(systemName: "globe")
                .font(ActriumTheme.Typography.iosControlGlyph)
                .foregroundStyle(ActriumTheme.secondaryLabel)

            if isEditingAddress {
                TextField("", text: $draftAddress, prompt: Text(Self.addressPlaceholder))
                    .font(ActriumTheme.Typography.iosAddressEditing)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .submitLabel(.go)
                    .focused($isAddressFocused)
                    .onSubmit(commitAddress)
            } else if let tab, tab.url == nil {
                // No address yet (start page): the same English placeholder the
                // macOS address field shows. Truncate at the tail so the hint
                // reads as one clipped phrase instead of a gap in the middle.
                Text(Self.addressPlaceholder)
                    .font(ActriumTheme.Typography.iosAddress)
                    .foregroundStyle(ActriumTheme.secondaryLabel)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .frame(maxWidth: .infinity, alignment: .center)
            } else {
                Text(displayText)
                    .font(ActriumTheme.Typography.iosAddress)
                    .foregroundStyle(ActriumTheme.label)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .frame(maxWidth: .infinity, alignment: .center)
            }

            // The bookmark affordance lives inside the address capsule; tapping
            // the icon toggles it for the current page.
            bookmarkIcon
        }
        .padding(.horizontal, 12)
        .frame(maxWidth: .infinity)
        .frame(height: controlHeight)
        .asGlassEffect(in: Capsule())
        .contentShape(Capsule())
        .onTapGesture(perform: beginEditingAddress)
    }

    private var bookmarkIcon: some View {
        let isBookmarked = tab?.isBookmarked ?? false
        return Button {
            toggleBookmark()
        } label: {
            Image(systemName: isBookmarked ? "star.fill" : "star")
                .font(ActriumTheme.Typography.iosControlGlyph)
                .foregroundStyle(isBookmarked ? Color(hex: "#EAC15B") : ActriumTheme.secondaryLabel)
                .frame(width: 30, height: 30)
                .contentShape(Rectangle())
        }
        .disabled(tab == nil)
        .accessibilityLabel(isBookmarked ? TM.tabContextMenu.unbookmark() : TM.tabContextMenu.bookmark())
    }

    // MARK: - View switching

    private var viewSwitchingButton: some View {
        Button(action: onTabs) {
            Image(systemName: "square.on.square")
                .font(ActriumTheme.Typography.iosControlGlyph)
                .foregroundStyle(ActriumTheme.label)
                .frame(width: controlHeight, height: controlHeight)
        }
        .asGlassEffect(in: Circle(), interactive: true)
        .accessibilityLabel(TM.active.activity())
    }

    // MARK: - Actions

    /// Mirrors the macOS address field's placeholder — CustomTitlebar and the
    /// window chrome both show "Search or enter website name", so the iOS
    /// shell keeps the same wording.
    private static let addressPlaceholder = "Search or enter website name"

    private var displayText: String {
        guard let tab else { return "" }
        return viewModel.addressDisplayText(for: tab)
    }

    private func beginEditingAddress() {
        guard let tab else { return }
        // A page with no address starts from an empty field so the placeholder shows.
        draftAddress = tab.url?.absoluteString ?? ""
        isEditingAddress = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) {
            isAddressFocused = true
        }
    }

    private func commitAddress() {
        viewModel.submitAddress(draftAddress)
        isEditingAddress = false
        isAddressFocused = false
    }

    private func toggleBookmark() {
        guard let tab,
              let index = viewModel.tabs.firstIndex(where: { $0.id == tab.id }) else { return }
        let newStatus = !tab.isBookmarked
        viewModel.tabs[index].isBookmarked = newStatus
        viewModel.scheduleSaveTabs()
        NotificationCenter.default.post(
            name: .tabBookmarkChangedFromNative,
            object: nil,
            userInfo: tab.runtimeBookmarkChangedUserInfo(isBookmarked: newStatus)
        )
    }
}
