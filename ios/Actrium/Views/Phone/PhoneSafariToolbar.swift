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
    /// The page menu is a hand-placed card above the bar, not a system menu:
    /// the system presentation covered the address field it belongs to.
    @State private var isMenuPresented = false
    @State private var draftAddress = ""
    @FocusState private var isAddressFocused: Bool
    @Namespace private var navigationGlass

    private var canGoBack: Bool { viewModel.canGoBack(for: tab?.id) }
    private var canGoForward: Bool { viewModel.canGoForward(for: tab?.id) }

    private var controlHeight: CGFloat {
        ActriumTheme.Metrics.iosControlHeight
    }

    var body: some View {
        ZStack(alignment: .bottomLeading) {
            // A tap anywhere outside the card dismisses it.
            if isMenuPresented {
                Color.black.opacity(0.001)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .ignoresSafeArea()
                    .onTapGesture { isMenuPresented = false }
            }

            HStack(spacing: ActriumTheme.Metrics.iosControlSpacing) {
                // While the address field is being edited the keyboard is up
                // and the navigation pair steps aside, leaving the editor the
                // room.
                if !isEditingAddress {
                    navigationControl
                }
                addressCapsule
                if isEditingAddress {
                    closeEditingButton
                } else {
                    viewSwitchingButton
                }
            }
            .padding(.horizontal, 14)
            .padding(.bottom, ActriumTheme.Metrics.iosControlBottomPadding)
        }
        .overlay(alignment: .bottomLeading) {
            if isMenuPresented {
                // Sits above the bar so the address field stays visible while
                // the menu is open.
                pageMenuCard
                    .padding(.leading, 14)
                    .padding(.bottom, controlHeight + ActriumTheme.Metrics.iosControlBottomPadding + 8)
                    .transition(.opacity.combined(with: .move(edge: .bottom)))
            }
        }
        .animation(.easeOut(duration: 0.15), value: isMenuPresented)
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
            // The menu stays hidden while editing; closing the editor is the
            // trailing control's job then. Before an address exists there is
            // nothing to act on either, so the slot shows a plain magnifier
            // that only signals "type here".
            if isEditingAddress {
                EmptyView()
            } else if tab?.url == nil {
                searchGlyph
            } else {
                menuButton
            }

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

            if isEditingAddress {
                // Editing: the trailing slot clears the draft, keeping the
                // keyboard up. It only appears when there is something to
                // clear.
                if !draftAddress.isEmpty {
                    Button {
                        draftAddress = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(ActriumTheme.Typography.iosControlGlyph)
                            .foregroundStyle(ActriumTheme.secondaryLabel)
                            .frame(width: 30, height: 30)
                            .contentShape(Rectangle())
                    }
                    .accessibilityLabel("Clear address")
                }
            } else if tab?.url != nil {
                refreshButton
            }
        }
        .padding(.horizontal, 12)
        .frame(maxWidth: .infinity)
        .frame(height: controlHeight)
        .asGlassEffect(in: Capsule())
        .contentShape(Capsule())
        .onTapGesture(perform: beginEditingAddress)
    }

    /// The capsule's leading control: a three-line button that opens the page
    /// menu card above the bar.
    private var menuButton: some View {
        Button {
            isMenuPresented.toggle()
        } label: {
            Image(systemName: "line.3.horizontal")
                .font(ActriumTheme.Typography.iosControlGlyph)
                .foregroundStyle(ActriumTheme.secondaryLabel)
                .frame(width: 30, height: 30)
                .contentShape(Rectangle())
        }
        .disabled(tab == nil)
        .accessibilityLabel("Page menu")
    }

    /// A static magnifier for the resting cursor-less state: it carries no
    /// action, it only tells the user the capsule is where typing goes.
    private var searchGlyph: some View {
        Image(systemName: "magnifyingglass")
            .font(ActriumTheme.Typography.iosControlGlyph)
            .foregroundStyle(ActriumTheme.secondaryLabel)
            .frame(width: 30, height: 30)
            .accessibilityHidden(true)
    }

    /// The page actions, in a card drawn above the bar. It holds the bookmark
    /// action and nothing else.
    private var pageMenuCard: some View {
        let isBookmarked = tab?.isBookmarked ?? false
        return VStack(alignment: .leading, spacing: 0) {
            Button {
                if tab?.supportsBookmark == true {
                    toggleBookmark()
                }
                isMenuPresented = false
            } label: {
                Label(
                    isBookmarked ? TM.tabContextMenu.unbookmark() : TM.tabContextMenu.bookmark(),
                    systemImage: isBookmarked ? "star.slash" : "star"
                )
                .font(.system(size: 15))
                .foregroundStyle(
                    tab?.supportsBookmark == true
                        ? ActriumTheme.label
                        : ActriumTheme.secondaryLabel.opacity(0.6)
                )
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
                .frame(alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
        }
        // Sized to its one item: the overlay inherits the bar's width as its
        // proposal, and accepting it stretched the card across the screen.
        .fixedSize(horizontal: true, vertical: false)
        .background(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .fill(ActriumTheme.workspaceBackground)
                .shadow(color: .black.opacity(0.18), radius: 12, x: 0, y: 4)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .strokeBorder(ActriumTheme.separator, lineWidth: 0.5)
        )
    }

    /// The capsule's trailing control at rest: reload the current page.
    private var refreshButton: some View {
        Button {
            viewModel.reloadCurrentTab()
        } label: {
            Image(systemName: "arrow.clockwise")
                .font(ActriumTheme.Typography.iosControlGlyph)
                .foregroundStyle(ActriumTheme.secondaryLabel)
                .frame(width: 30, height: 30)
                .contentShape(Rectangle())
        }
        .disabled(tab == nil)
        .accessibilityLabel("Reload")
    }

    // MARK: - View switching

    /// While editing, the view switcher's slot closes the editor instead, so
    /// the keyboard-up layout keeps one obvious way out.
    private var closeEditingButton: some View {
        Button(action: exitEditingAddress) {
            Image(systemName: "xmark")
                .font(ActriumTheme.Typography.iosControlGlyph)
                .foregroundStyle(ActriumTheme.label)
                .frame(width: controlHeight, height: controlHeight)
        }
        .asGlassEffect(in: Circle(), interactive: true)
        .accessibilityLabel("Close address editing")
    }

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
        isMenuPresented = false
        guard !isEditingAddress, let tab else { return }
        // A page with no address starts from an empty field so the placeholder shows.
        draftAddress = tab.url?.absoluteString ?? ""
        isEditingAddress = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) {
            isAddressFocused = true
        }
    }

    private func commitAddress() {
        viewModel.submitAddress(draftAddress)
        exitEditingAddress()
    }

    /// Leaves the editor without navigating, restoring the resting capsule.
    private func exitEditingAddress() {
        isAddressFocused = false
        isEditingAddress = false
        draftAddress = ""
    }

    private func toggleBookmark() {
        guard let tab else { return }
        viewModel.toggleBookmark(for: tab.id)
    }
}
