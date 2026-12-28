import Combine
import SwiftUI

/// Safari-style top controls for iPhone.
///
/// There is no bar plate: three floating Liquid Glass elements sit over the
/// top of the page — a navigation control on the left, the address capsule in
/// the middle and the view switcher on the right. The navigation control starts
/// as a bare back circle and morphs into a back/forward capsule once tapped.
struct PhoneSafariToolbar: View {
    let tab: Tab?
    @ObservedObject var viewModel: BrowserViewModel
    @ObservedObject private var realmBindings = RealmServiceBindings.shared
    /// Whether the top address bar is currently in editing mode.
    @Binding var isEditingAddress: Bool
    /// Global frame of the address capsule so window-level outside-touch
    /// detection ignores taps inside the editor itself.
    @Binding var addressCapsuleFrame: CGRect
    /// Opens the tab switcher (the view-switching button).
    var onTabs: () -> Void

    @State private var isNavigationExpanded = false
    /// The page menu is a hand-placed card below the top bar, not a system menu:
    /// the system presentation covered the address field it belongs to.
    @State private var isMenuPresented = false
    /// The add-bookmark form, presented as a system sheet from the bottom.
    @State private var isAddBookmarkPresented = false
    @State private var draftAddress = ""
    @StateObject private var badgeStabilizer = PhoneSecurityBadgeStabilizer()
    @FocusState private var isAddressFocused: Bool
    @Namespace private var navigationGlass

    private var canGoBack: Bool { viewModel.canGoBack(for: tab?.id) }
    private var canGoForward: Bool { viewModel.canGoForward(for: tab?.id) }

    private var controlHeight: CGFloat {
        ActriumTheme.Metrics.iosControlHeight
    }

    /// Width of the left control. Expanded shows the back/forward pair with a
    /// hairline between them; collapsed is a single circle.
    private var navigationControlWidth: CGFloat {
        isNavigationExpanded ? controlHeight * 2 + Self.navigationDividerWidth : controlHeight
    }

    private static let navigationDividerWidth: CGFloat = 0.5

    var body: some View {
        ZStack(alignment: .topLeading) {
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
                // The capsule keeps its place in the bar while the menu is
                // open (invisible), so the navigation pair and the view
                // switcher never move; the menu grows downward from the capsule.
                addressCapsule
                    .opacity(isMenuPresented ? 0 : 1)
                if isEditingAddress {
                    closeEditingButton
                } else {
                    viewSwitchingButton
                }
            }
            .padding(.horizontal, 14)
            .padding(.top, ActriumTheme.Metrics.iosTopBarTopPadding)
            .padding(.bottom, ActriumTheme.Metrics.iosTopBarBottomPadding)
        }
        .overlay(alignment: .topLeading) {
            if isMenuPresented {
                // Width first, padding outside it: leading padding inside the
                // frame was eating the capsule's width and wrapping the rows.
                pageMenuCapsule
                    .frame(width: menuWidth, alignment: .leading)
                    .padding(.leading, 14 + navigationControlWidth + ActriumTheme.Metrics.iosControlSpacing)
                    .padding(.top, ActriumTheme.Metrics.iosTopBarTopPadding)
                    .transition(.opacity.combined(with: .move(edge: .top)))
                    .zIndex(10)
            }
        }
        .animation(.easeOut(duration: 0.15), value: isMenuPresented)
        .onAppear {
            badgeStabilizer.update(source: securityBadgeSource, state: currentSecurityState)
        }
        .onChange(of: securityBadgeSource) { _, newSource in
            badgeStabilizer.update(source: newSource, state: currentSecurityState)
        }
        .onChange(of: currentSecurityState) { _, newState in
            badgeStabilizer.update(source: securityBadgeSource, state: newState)
        }
        .onChange(of: isEditingAddress) { _, editing in
            if !editing {
                // Only clear this TextField's own focus rather than broadcasting
                // a global resignFirstResponder, so tapping a Realm or WebView
                // input transfers focus on the first tap without dismissing its
                // keyboard.
                isAddressFocused = false
                draftAddress = ""
            }
        }
        .onChange(of: isAddressFocused) { wasFocused, isFocused in
            if wasFocused && !isFocused && isEditingAddress {
                exitEditingAddress()
            }
        }
        .onChange(of: tab?.id) { _, _ in
            if isEditingAddress {
                exitEditingAddress()
            }
        }
        .sheet(isPresented: $isAddBookmarkPresented) {
            PhoneAddBookmarkSheet(
                initialTitle: tab?.title ?? "",
                initialAddress: tab?.url?.absoluteString ?? ""
            ) { title, address in
                viewModel.setBookmark(
                    title: title,
                    address: address,
                    favicon: nil,
                    bookmarked: true
                )
            }
        }
    }

    // MARK: - Navigation control

    /// Collapsed: a single back circle. Expanded: the same base grows into one
    /// capsule wrapping a back/forward pair.
    private var navigationControl: some View {
        GlassEffectContainer(spacing: 6) {
            Group {
                if isNavigationExpanded {
                    // The base itself becomes one capsule that wraps both
                    // glyphs without a divider between them.
                    HStack(spacing: 0) {
                        navigationGlyph("chevron.left", enabled: canGoBack) {
                            viewModel.goBack()
                            collapseNavigation()
                        }
                        navigationGlyph("chevron.right", enabled: canGoForward) {
                            viewModel.goForward()
                            collapseNavigation()
                        }
                    }
                    .asGlassEffect(in: Capsule(), interactive: false)
                    .asGlassEffectID("navigationControl", in: navigationGlass)
                } else {
                    // Tapping the bare back circle reveals the pair when
                    // there is navigation history available.
                    let canNavigate = canGoBack || canGoForward
                    Button {
                        withAnimation(.smooth(duration: 0.25)) {
                            isNavigationExpanded = true
                        }
                    } label: {
                        glyphLabel("chevron.left", enabled: canNavigate)
                    }
                    .disabled(!canNavigate)
                    .asGlassEffect(in: Circle(), interactive: canNavigate)
                    .asGlassEffectID("navigationControl", in: navigationGlass)
                }
            }
            .animation(.smooth(duration: 0.25), value: isNavigationExpanded)
        }
    }

    private func glyphLabel(_ symbol: String, enabled: Bool) -> some View {
        Image(systemName: symbol)
            .font(ActriumTheme.Typography.iosControlGlyph)
            .foregroundStyle(enabled ? ActriumTheme.label : Color(uiColor: .systemGray3))
            .frame(width: controlHeight, height: controlHeight)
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
                    .truncationMode(displayTruncationMode)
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
        .onGeometryChange(for: CGRect.self) { proxy in
            proxy.frame(in: .global)
        } action: { newFrame in
            addressCapsuleFrame = newFrame
        }
        .onTapGesture(perform: beginEditingAddress)
    }

    private var currentSecurityState: TabSecurityState? {
        guard let tab, tab.showsAddressSecurity else { return nil }
        if tab.url?.scheme?.lowercased() == "actr" {
            return realmBindings.badge(for: tab.id, windowId: viewModel.windowId) ?? .unknown
        }
        return .unknown
    }

    private var securityBadgeSource: PhoneSecurityBadgeStabilizer.SourceKey {
        let bindingId = tab.flatMap { realmBindings.bindingId(for: $0.id, windowId: viewModel.windowId) }
        return PhoneSecurityBadgeStabilizer.SourceKey(tabId: tab?.id, url: tab?.url, bindingId: bindingId)
    }

    private var displayedSecurityState: TabSecurityState? {
        badgeStabilizer.displayedState(for: securityBadgeSource, liveState: currentSecurityState)
    }

    /// The capsule's leading control: displays the page menu glyph paired with
    /// a compact symbol-only security capsule for pages with a resolved verdict.
    private var menuButton: some View {
        let state = displayedSecurityState
        return Button {
            withAnimation(.easeOut(duration: 0.16)) {
                isMenuPresented.toggle()
            }
        } label: {
            PhoneAddressMenuIdentityIcon(securityState: state)
                .equatable()
        }
        .buttonStyle(.plain)
        .disabled(tab == nil)
        .accessibilityLabel("Page menu")
        .accessibilityValue(state?.phoneAccessibilityDescription ?? "")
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

    /// The menu's width matches the capsule it grows out of.
    private var menuWidth: CGFloat {
        max(
            200,
            UIScreen.main.bounds.width
                - 14 * 2
                - navigationControlWidth
                - controlHeight
                - ActriumTheme.Metrics.iosControlSpacing * 2
        )
    }

    /// The page's actions, drawn downward from the capsule's position — bookmark,
    /// open in a new tab, copy the URL.
    private var pageMenuCapsule: some View {
        let isBookmarked = tab?.isBookmarked ?? false
        let hasPage = tab?.url != nil
        let securityState = displayedSecurityState
        let canOpenDiscovery = viewModel.canOpenDiscovery(for: tab)
        return VStack(spacing: 0) {
            if let securityState {
                if canOpenDiscovery, let tabId = tab?.id {
                    Button {
                        isMenuPresented = false
                        viewModel.openDiscovery(for: tabId)
                    } label: {
                        securityMenuRowContent(securityState, showChevron: true)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Connection security")
                    .accessibilityValue(securityState.phoneAccessibilityDescription)
                    .accessibilityHint("Opens ACTR Discovery")
                } else {
                    securityMenuRowContent(securityState, showChevron: false)
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel("Connection security")
                        .accessibilityValue(securityState.phoneAccessibilityDescription)
                }

                Divider()
            }

            menuRow(
                title: isBookmarked ? "Remove from Favorites" : "Add to Favorites",
                systemImage: isBookmarked ? "star.slash" : "star",
                enabled: tab?.supportsBookmark == true
            ) {
                if isBookmarked {
                    toggleBookmark()
                } else {
                    isAddBookmarkPresented = true
                }
                isMenuPresented = false
            }

            menuRow(
                title: "Open in New Tab",
                systemImage: "plus.square.on.square",
                enabled: hasPage
            ) {
                if let url = tab?.url {
                    viewModel.openHistoryEntry(url, inNewTab: true, groupId: tab?.groupId)
                }
                isMenuPresented = false
            }

            menuRow(
                title: "Copy URL",
                systemImage: "doc.on.doc",
                enabled: hasPage
            ) {
                if let url = tab?.url {
                    UIPasteboard.general.string = url.absoluteString
                }
                isMenuPresented = false
            }
        }
        .background(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .fill(.ultraThinMaterial)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .strokeBorder(ActriumTheme.separator, lineWidth: 0.5)
        )
        .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
    }

    private func securityMenuRowContent(_ state: TabSecurityState, showChevron: Bool) -> some View {
        HStack(spacing: 12) {
            Image(systemName: state.phoneIconName)
                .font(.system(size: 16, weight: .semibold))
                .foregroundStyle(state.phoneColor)
                .frame(width: 20)

            Text(state.phoneLabel)
                .font(.system(size: 16, weight: .medium))
                .foregroundStyle(state.phoneColor)

            Spacer()

            if showChevron {
                Image(systemName: "chevron.right")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(ActriumTheme.secondaryLabel)
            }
        }
        .padding(.horizontal, 16)
        .frame(height: 44)
        .contentShape(Rectangle())
    }

    private func menuRow(
        title: String,
        systemImage: String,
        enabled: Bool,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 8) {
                Image(systemName: systemImage)
                    .font(ActriumTheme.Typography.iosControlGlyph)
                    .frame(width: 22)
                Text(title)
                    .font(.system(size: 15))
                    .lineLimit(1)
                Spacer(minLength: 0)
            }
            .foregroundStyle(enabled ? ActriumTheme.label : ActriumTheme.secondaryLabel)
            .padding(.horizontal, 14)
            .frame(height: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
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

    private var displayTruncationMode: Text.TruncationMode {
        guard let tab else { return .tail }
        if tab.systemTabType != nil || tab.isWebPage || tab.title.isEmpty {
            return .middle
        }
        return .tail
    }

    private func beginEditingAddress() {
        isMenuPresented = false
        guard !isEditingAddress, let tab else { return }
        // A page with no address starts from an empty field so the placeholder shows.
        draftAddress = tab.url?.absoluteString ?? ""
        isEditingAddress = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) {
            if isEditingAddress {
                isAddressFocused = true
            }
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

// MARK: - Add bookmark sheet

/// The bookmark form, presented as a system sheet from the bottom: a close
/// button, the title, and Save across the top; the site's icon and its name
/// underneath. It focuses the address field as it appears, so the keyboard is
/// already up and waiting for a URL.
private struct PhoneAddBookmarkSheet: View {
    let initialTitle: String
    let initialAddress: String
    /// Writes the bookmark and reports whether the store accepted it.
    let onSave: (String, String) -> Bool

    @Environment(\.dismiss) private var dismiss
    @State private var title: String
    @State private var address: String
    @State private var errorMessage: String?
    @State private var icon: UIImage?
    @FocusState private var isAddressFocused: Bool

    init(
        initialTitle: String,
        initialAddress: String,
        onSave: @escaping (String, String) -> Bool
    ) {
        self.initialTitle = initialTitle
        self.initialAddress = initialAddress
        self.onSave = onSave
        _title = State(initialValue: initialTitle)
        _address = State(initialValue: initialAddress)
    }

    private var pageURL: URL? { URL(string: initialAddress) }

    var body: some View {
        NavigationStack {
            VStack(spacing: 18) {
                ZStack {
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .fill(Color(uiColor: .systemGray5))

                    if let icon {
                        Image(uiImage: icon)
                            .resizable()
                            .interpolation(.high)
                            .aspectRatio(contentMode: .fit)
                            .frame(width: 34, height: 34)
                    } else {
                        Image(systemName: "globe")
                            .font(.system(size: 28))
                            .foregroundStyle(ActriumTheme.secondaryLabel)
                    }
                }
                .frame(width: 64, height: 64)
                .padding(.top, 8)

                VStack(spacing: 10) {
                    TextField("Name", text: $title)
                        .textFieldStyle(.plain)
                        .font(.system(size: 16))
                        .padding(.horizontal, 14)
                        .padding(.vertical, 12)
                        .background(
                            RoundedRectangle(cornerRadius: 12, style: .continuous)
                                .fill(Color(uiColor: .systemGray6))
                        )

                    TextField("Address", text: $address)
                        .textFieldStyle(.plain)
                        .font(.system(size: 16))
                        .keyboardType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .focused($isAddressFocused)
                        .padding(.horizontal, 14)
                        .padding(.vertical, 12)
                        .background(
                            RoundedRectangle(cornerRadius: 12, style: .continuous)
                                .fill(Color(uiColor: .systemGray6))
                        )

                    if let errorMessage {
                        Text(errorMessage)
                            .font(.system(size: 13))
                            .foregroundStyle(.red)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                .onChange(of: address) { _, _ in errorMessage = nil }

                Spacer(minLength: 0)
            }
            .padding(.horizontal, 16)
            .navigationTitle("Add to Favorites")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button {
                        dismiss()
                    } label: {
                        Image(systemName: "xmark")
                    }
                    .accessibilityLabel("Close")
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        saveBookmark()
                    }
                    .disabled(address.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
        }
        // Active on arrival: the address field takes focus and the keyboard
        // comes up without an extra tap.
        .onAppear {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) {
                isAddressFocused = true
            }
        }
        .task {
            guard let pageURL else { return }
            icon = await PhoneFaviconCache.shared.image(for: pageURL)
        }
    }

    /// Validates the form and commits it through `onSave`, dismissing only
    /// when the store accepted the write. A rejected address or a failed write
    /// keeps the sheet open with the user's input and an error message.
    private func saveBookmark() {
        let trimmedTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedAddress = address.trimmingCharacters(in: .whitespacesAndNewlines)
        // One eligibility rule for the sheet, the tab actions and bulk add;
        // Realm entries go to the app-local store because the shared one
        // rejects actr://.
        guard let url = URL(string: trimmedAddress), Bookmark.canBookmark(url) else {
            errorMessage = "Enter a complete address, like https://example.com."
            return
        }
        guard onSave(trimmedTitle, trimmedAddress) else {
            errorMessage = "Couldn't add to Favorites. Try again."
            return
        }
        errorMessage = nil
        dismiss()
    }
}

private extension TabSecurityState {
    private static let phoneTrustedColor = Color(red: 0x09 / 255.0, green: 0x60 / 255.0, blue: 0x3E / 255.0)
    private static let phoneFairColor = Color(UIColor { traits in
        traits.userInterfaceStyle == .dark
            ? UIColor(red: 0x93 / 255.0, green: 0xD6 / 255.0, blue: 0x29 / 255.0, alpha: 1)
            : UIColor(red: 0x38 / 255.0, green: 0x60 / 255.0, blue: 0x09 / 255.0, alpha: 1)
    })
    private static let phoneAlertColor = Color(UIColor { traits in
        traits.userInterfaceStyle == .dark
            ? UIColor(red: 1.0, green: 0x6B / 255.0, blue: 0x6B / 255.0, alpha: 1)
            : UIColor(red: 0xC6 / 255.0, green: 0x28 / 255.0, blue: 0x28 / 255.0, alpha: 1)
    })
    private static let phoneNeutralColor = Color(red: 142 / 255.0, green: 142 / 255.0, blue: 147 / 255.0)

    var phoneColor: Color {
        switch self {
        case .trusted: Self.phoneTrustedColor
        case .fair: Self.phoneFairColor
        case .warning, .danger: Self.phoneAlertColor
        case .unavailable, .unknown: Self.phoneNeutralColor
        }
    }

    var phoneSymbol: String? {
        switch self {
        case .trusted: "✓"
        case .fair: "*"
        case .warning, .danger: "!"
        case .unavailable, .unknown: nil
        }
    }

    var phoneIconName: String {
        switch self {
        case .trusted: "checkmark.shield.fill"
        case .fair: "checkmark.shield"
        case .warning, .danger: "exclamationmark.shield.fill"
        case .unavailable, .unknown: "shield"
        }
    }

    var phoneLabel: String {
        switch self {
        case .trusted: "Sealed"
        case .fair: "Accepted"
        case .warning: "Broken"
        case .danger: "Danger"
        case .unavailable: "Unavailable"
        case .unknown: "Unknown"
        }
    }

    var phoneAccessibilityDescription: String {
        switch self {
        case .trusted: "Secure connection"
        case .fair: "Secure connection with insecure content"
        case .warning: "Not secure: plain HTTP"
        case .danger: "Danger"
        case .unavailable: "Unavailable"
        case .unknown: "Connection security not determined yet"
        }
    }
}

private struct PhoneAddressMenuIdentityIcon: View, Equatable {
    let securityState: TabSecurityState?

    var body: some View {
        HStack(spacing: 5) {
            iconContent
                .frame(width: 18, height: 18)

            if let securityState, let symbol = securityState.phoneSymbol {
                Text(symbol)
                    .font(.system(
                        size: securityState == .fair ? 11 : 8.5,
                        weight: .semibold
                    ))
                    .offset(y: securityState == .fair ? 1.5 : 0)
                    .foregroundStyle(
                        securityState == .trusted
                            ? Color.white
                            : (securityState == .fair ? securityState.phoneColor : securityState.phoneColor.opacity(0.85))
                    )
                    .padding(.horizontal, 4)
                    .frame(minWidth: 17, minHeight: 13, maxHeight: 13)
                    .background(
                        Capsule()
                            .fill(
                                securityState == .trusted
                                    ? securityState.phoneColor
                                    : securityState.phoneColor.opacity(0.11)
                            )
                    )
                    .fixedSize(horizontal: true, vertical: false)
            }
        }
        .frame(minWidth: 30, minHeight: 30)
        .contentShape(Rectangle())
    }

    @ViewBuilder
    private var iconContent: some View {
        Image(systemName: "line.3.horizontal")
            .font(ActriumTheme.Typography.iosControlGlyph)
            .foregroundStyle(ActriumTheme.secondaryLabel)
    }
}

/// Stabilizes transient `.unknown` dips for the same tab and app URL (e.g.
/// while an active topology change is being re-queried during streaming) so the
/// badge pill does not blink out and shift the address text horizontally. Tab
/// switches, in-place app/URL replacements, nil states, and any resolved
/// verdict apply immediately; sustained `.unknown` clears after
/// `unknownGraceDuration`.
@MainActor
final class PhoneSecurityBadgeStabilizer: ObservableObject {
    struct SourceKey: Equatable, Sendable {
        let tabId: UUID?
        let url: URL?
        let bindingId: UUID?

        init(tabId: UUID?, url: URL?, bindingId: UUID? = nil) {
            self.tabId = tabId
            self.url = url
            self.bindingId = bindingId
        }
    }

    @Published private(set) var displayed: TabSecurityState?
    private var trackedSource: SourceKey?
    private var generation: UInt64 = 0
    private var pendingUnknownTask: Task<Void, Never>?
    private let unknownGraceDuration: Duration

    init(unknownGraceDuration: Duration = .milliseconds(500)) {
        self.unknownGraceDuration = unknownGraceDuration
    }

    deinit {
        pendingUnknownTask?.cancel()
    }

    func displayedState(for source: SourceKey, liveState: TabSecurityState?) -> TabSecurityState? {
        guard source == trackedSource else { return liveState }
        return displayed
    }

    func update(source: SourceKey, state: TabSecurityState?) {
        if source != trackedSource {
            generation &+= 1
            pendingUnknownTask?.cancel()
            pendingUnknownTask = nil
            trackedSource = source
            displayed = state
            return
        }

        if state == .unknown, let current = displayed, current != .unknown, current != .unavailable {
            guard pendingUnknownTask == nil else { return }
            let expectedSource = source
            let expectedGeneration = generation
            let grace = unknownGraceDuration
            pendingUnknownTask = Task { [weak self] in
                do { try await Task.sleep(for: grace) } catch { return }
                guard !Task.isCancelled,
                      let self,
                      self.trackedSource == expectedSource,
                      self.generation == expectedGeneration
                else { return }
                self.pendingUnknownTask = nil
                self.displayed = .unknown
            }
            return
        }

        generation &+= 1
        pendingUnknownTask?.cancel()
        pendingUnknownTask = nil
        if displayed != state {
            displayed = state
        }
    }
}
