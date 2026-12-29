import AppKit
import SwiftUI
import Combine

// MARK: - Root View (layout-cycle traffic light correction)

/// Custom root view that repositions traffic lights in its `layout()` override.
///
/// AppKit's layout cycle is top-down: the window's theme-frame lays out
/// the NSTitlebarContainerView (which positions the standard window buttons
/// at their default location) **before** laying out this content view.
/// By calling `adjustTrafficLights()` in our `layout()`, we always run
/// after the system and override its positioning — within the same frame,
/// no deferred dispatch, no visual flash.
///
/// `viewDidMoveToWindow()` installs a KVO observation on `window.title`.
/// Setting `window.title` is the trigger that causes the system to
/// re-layout the titlebar; the KVO fires synchronously in the setter,
/// marks this view for layout, and the layout system does the rest.
private class MainWindowRootView: NSView {
    weak var controller: RootContentViewController?
    private var titleObservation: NSKeyValueObservation?

    func applyWindowChromeStyle(_ style: WindowChromeStyle) {
        wantsLayer = true
        // The chrome is deliberately opaque: the header and the window
        // background paint the style's own colour instead of blurring the
        // desktop behind the window. Anything that must sit flush with the
        // chrome — tab seams, fold contours — then uses the same colour and
        // matches it exactly, which no fixed colour could do against a live
        // translucent material.
        // Re-applied on appearance changes via `applyAppearanceColors`, so the
        // light/dark value stays current.
        layer?.backgroundColor = style.layeredTabSeparationColor.cgColor
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let window {
            titleObservation = window.observe(\.title, options: []) { [weak self] _, _ in
                self?.needsLayout = true
            }
        } else {
            titleObservation = nil
        }
    }

    override func layout() {
        super.layout()
        controller?.handleRootViewLayout()
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        controller?.applyAppearanceColors()
    }
}

/// One geometry contract shared by the SwiftUI header and the AppKit drag
/// mask. Keeping these values together prevents the draggable area from
/// drifting into the Tabs/Tabs Group container as the layout evolves.
enum CompactToolbarLayout {
    /// Head and tail surfaces own the large outer corners directly. Keeping
    /// that rule on each logical surface avoids coupling corner treatment to
    /// the ScrollView's clipping viewport.
    static let windowCornerRadius: CGFloat = 12
    static let toolbarHeight: CGFloat = 45
    static let tabStripContentPadding: CGFloat = 3
    static let tabStripHeight: CGFloat = 38
    /// Inset applied to each side of a Tab's surface. Two neighboring Tabs
    /// contribute one side each, so the visible gap between them is twice
    /// this value.
    static let tabSeparationWidth: CGFloat = 3
    static let layeredBoundaryCapWidth: CGFloat = 18
    static let edgeTabCornerRadius: CGFloat = 8
    static let tabCornerRadius: CGFloat = 6
    static let horizontalPadding: CGFloat = 8
    static let itemSpacing: CGFloat = 8
    static let buttonSize: CGFloat = 30
    static let compactTrafficLightReserve: CGFloat = 78
    static let fullScreenLeadingReserve: CGFloat = 4
    static let inactiveTabMinWidth: CGFloat = 88
    static let inactiveTabCompressedMinWidth: CGFloat = 68
    /// No Tab grows past this, however much horizontal room the strip has.
    static let tabMaxWidth: CGFloat = 230
    static let inactiveTabMaxWidth: CGFloat = tabMaxWidth
    static let activeTabMinWidth: CGFloat = 230
    static let activeTabCompressedMinWidth: CGFloat = 230
    static let activeTabMaxWidth: CGFloat = 310
    static let activeTabPreferredWidth: CGFloat = 310

    static let badgeSpacing: CGFloat = 5
    static let inactiveBadgeWidth: CGFloat = 17

    static func inactiveTabWidths(titleWidth: CGFloat, hasBadge: Bool) -> (preferred: CGFloat, minimum: CGFloat) {
        let badgeWidth = hasBadge ? badgeSpacing + inactiveBadgeWidth : 0
        let minimum = inactiveTabCompressedMinWidth + badgeWidth
        // Keep the existing allowance for padding, favicon and title spacing.
        let contentWidth = titleWidth + 46 + badgeWidth
        let preferred = min(inactiveTabMaxWidth, max(inactiveTabMinWidth, minimum, contentWidth))
        return (preferred, minimum)
    }

    static func showsAddressActions(tabHovered: Bool, badgeHovered: Bool, panelOpen: Bool) -> Bool {
        !badgeHovered && (tabHovered || panelOpen)
    }

    static func leadingReserve(isFullScreen: Bool) -> CGFloat {
        isFullScreen ? fullScreenLeadingReserve : compactTrafficLightReserve
    }

    static func maximumTabStripWidth(in toolbarWidth: CGFloat, isFullScreen: Bool) -> CGFloat {
        let actionCount = CGFloat(CompactToolbarAction.visibleActions.count)
        return max(
            0,
            toolbarWidth
                - horizontalPadding * 2
                - leadingReserve(isFullScreen: isFullScreen)
                // One space on each side of the strip, plus the gaps between buttons.
                - itemSpacing * (actionCount + 1)
                - buttonSize * actionCount
        )
    }

    static func tabStripFrame(
        in bounds: NSRect,
        isFullScreen: Bool,
        contentWidth: CGFloat
    ) -> NSRect {
        let minX = tabStripMinX(in: bounds, isFullScreen: isFullScreen)
        let width = min(
            max(0, contentWidth),
            maximumTabStripWidth(in: bounds.width, isFullScreen: isFullScreen)
        )
        return centeredRect(
            minX: minX,
            maxX: minX + width,
            height: tabStripHeight,
            in: bounds
        )
    }

    static func actionButtonFrames(in bounds: NSRect) -> [CompactToolbarAction: NSRect] {
        let step = buttonSize + itemSpacing
        return Dictionary(uniqueKeysWithValues: CompactToolbarAction.visibleActions.reversed().enumerated().map { index, action in
            let maxX = bounds.maxX - horizontalPadding - CGFloat(index) * step
            return (action, centeredRect(minX: maxX - buttonSize, maxX: maxX, height: buttonSize, in: bounds))
        })
    }

    private static func tabStripMinX(in bounds: NSRect, isFullScreen: Bool) -> CGFloat {
        bounds.minX
            + horizontalPadding
            + leadingReserve(isFullScreen: isFullScreen)
            + itemSpacing
    }

    private static func centeredRect(
        minX: CGFloat,
        maxX: CGFloat,
        height: CGFloat,
        in bounds: NSRect
    ) -> NSRect {
        NSRect(
            x: minX,
            y: bounds.midY - height / 2,
            width: max(0, maxX - minX),
            height: height
        )
    }
}

/// Root content view controller - manages 4px edge inset and contains toolbar + split view
/// macOS renderer for the canonical `MainWindow → Tabs + Workspace` tree.
/// Windowed and full-screen presentations retain the same two child entities.
final class RootContentViewController: NSViewController {

    // MARK: - Properties

    private let viewModel: BrowserViewModel
    private let historyVM: HistoryViewModel
    private let bookmarkVM: BookmarkViewModel
    private let toolbarInteraction: ToolbarTabInteractionCoordinator

    /// Edge inset (transparent border around content)
    private let edgeInset: CGFloat = 4

    /// Chrome-colored breathing room around the independently rounded Body.
    private let bodyInset: CGFloat = 4

    /// Corner radius for content area
    private let cornerRadius = CompactToolbarLayout.windowCornerRadius

    /// Toolbar height (further reduced by 1pt for optical centering)
    private let toolbarHeight = CompactToolbarLayout.toolbarHeight

    /// Traffic lights position (absolute, in our view's coordinates)
    private let trafficLightPosition = NSPoint(x: 15, y: 0)
    private let trafficLightSpacing: CGFloat = 9  // Gap between buttons (nudged by +1px)
    private let trafficLightTopInset: CGFloat = 15  // Distance from top (nudged up by 2pt)
    private let trafficLightButtonTypes: [NSWindow.ButtonType] = [.closeButton, .miniaturizeButton, .zoomButton]

    /// Keep original system superviews so fullscreen can restore native behavior.
    private var trafficLightOriginalSuperviews: [NSWindow.ButtonType: NSView] = [:]
    private var trafficLightConstraints: [NSWindow.ButtonType: [NSLayoutConstraint]] = [:]

    // Child views
    private var roundedContainer: NSView!
    private var toolbarHostingView: NSHostingView<AnyView>!
    private var windowDragRegion: CompactToolbarWindowDragRegion!
    private var contentViewController: ContentViewController!
    private var mouseUpMonitor: Any?
    private let sidebarLayoutState = SidebarLayoutState()
    private var layoutCancellables = Set<AnyCancellable>()

    // Mask layer for content clipping
    private var contentMaskLayer: CAShapeLayer?


    // MARK: - Initialization

    init(
        viewModel: BrowserViewModel,
        historyVM: HistoryViewModel,
        bookmarkVM: BookmarkViewModel,
        toolbarInteraction: ToolbarTabInteractionCoordinator
    ) {
        self.viewModel = viewModel
        self.historyVM = historyVM
        self.bookmarkVM = bookmarkVM
        self.toolbarInteraction = toolbarInteraction

        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    deinit {
        if let mouseUpMonitor {
            NSEvent.removeMonitor(mouseUpMonitor)
        }
    }

    // MARK: - Lifecycle

    override func loadView() {
        let rootView = MainWindowRootView()
        rootView.controller = self
        rootView.applyWindowChromeStyle(WindowChromeManager.shared.style)
        self.view = rootView
    }

    override func viewDidLoad() {
        super.viewDidLoad()

        setupRoundedContainer()
        setupToolbar()
        setupWindowDragRegion()
        setupContent()
        setupConstraints()
        observeWindowChromeStyle()
        observeDragCompletion()
        applyAppearanceColors()
    }

    private func observeDragCompletion() {
        mouseUpMonitor = NSEvent.addLocalMonitorForEvents(matching: .leftMouseUp) { [weak self] event in
            // SwiftUI can lose onEnded when a Tab moves between the grouped
            // and ungrouped ForEach trees. Let its handler run first, then
            // finish any drag still owned by this window.
            Task { @MainActor [weak self] in
                guard let self, self.toolbarInteraction.isDragging else { return }
                self.toolbarInteraction.pointerSequenceEnded(
                    activeTabID: self.viewModel.currentTabId
                )
            }
            return event
        }
    }

    fileprivate func applyAppearanceColors() {
        (view as? MainWindowRootView)?.applyWindowChromeStyle(WindowChromeManager.shared.style)
        // The Header renders directly on the (now opaque) chrome surface; it
        // no longer paints a solid color of its own.
        toolbarHostingView?.layer?.backgroundColor = NSColor.clear.cgColor
        contentViewController?.applyAppearanceColors()
        view.needsDisplay = true
    }

    private func observeWindowChromeStyle() {
        WindowChromeManager.shared.$style
            .removeDuplicates()
            .receive(on: RunLoop.main)
            .sink { [weak self] _ in
                self?.applyAppearanceColors()
            }
            .store(in: &layoutCancellables)
    }

    // MARK: - Setup

    private func setupRoundedContainer() {
        // Container that holds all content with rounded corners on all sides
        roundedContainer = NSView()
        roundedContainer.setAccessibilityIdentifier(
            "mainWindow"
        )
        roundedContainer.wantsLayer = true
        roundedContainer.layer?.backgroundColor = NSColor.clear.cgColor  // Transparent - content views provide their own background
        roundedContainer.translatesAutoresizingMaskIntoConstraints = false

        // Content mask for rounded corners (clip content but not debug border)
        let maskLayer = CAShapeLayer()
        roundedContainer.layer?.mask = maskLayer
        contentMaskLayer = maskLayer

        view.addSubview(roundedContainer)
    }

    private func setupToolbar() {
        // Create SwiftUI toolbar
        let toolbarView = MainWindowTabsView(
            viewModel: viewModel,
            historyVM: historyVM,
            bookmarkVM: bookmarkVM,
            layoutState: sidebarLayoutState,
            interaction: toolbarInteraction
        )

        toolbarHostingView = InteractiveToolbarHostingView(rootView: AnyView(toolbarView))
        toolbarHostingView.setAccessibilityIdentifier(
            "compactTabStrip"
        )
        toolbarHostingView.translatesAutoresizingMaskIntoConstraints = false
        toolbarHostingView.wantsLayer = true
        toolbarHostingView.layer?.backgroundColor = NSColor.clear.cgColor
        // Disable titlebar safe area — we manage our own toolbar layout;
        // the system titlebar is only meaningful in fullscreen.
        toolbarHostingView.safeAreaRegions = []
        roundedContainer.addSubview(toolbarHostingView)
    }

    private func setupWindowDragRegion() {
        windowDragRegion = CompactToolbarWindowDragRegion()
        windowDragRegion.translatesAutoresizingMaskIntoConstraints = false
        roundedContainer.addSubview(windowDragRegion)

        sidebarLayoutState.$tabStripWidth
            .removeDuplicates()
            .sink { [weak windowDragRegion] width in
                windowDragRegion?.tabStripWidth = width
            }
            .store(in: &layoutCancellables)
    }

    private func setupContent() {
        contentViewController = ContentViewController(
            viewModel: viewModel,
            historyVM: historyVM,
            bookmarkVM: bookmarkVM
        )

        addChild(contentViewController)

        let contentView = contentViewController.view
        contentView.setAccessibilityIdentifier(
            "workspace"
        )
        contentView.translatesAutoresizingMaskIntoConstraints = false
        roundedContainer.addSubview(contentView)
    }

    private func setupConstraints() {
        NSLayoutConstraint.activate([
            // Rounded container: 4px inset on all sides
            roundedContainer.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: edgeInset),
            roundedContainer.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -edgeInset),
            roundedContainer.topAnchor.constraint(equalTo: view.topAnchor, constant: edgeInset),
            roundedContainer.bottomAnchor.constraint(equalTo: view.bottomAnchor, constant: -edgeInset),

            // Toolbar: top of container, full width, fixed height
            toolbarHostingView.leadingAnchor.constraint(equalTo: roundedContainer.leadingAnchor),
            toolbarHostingView.trailingAnchor.constraint(equalTo: roundedContainer.trailingAnchor),
            toolbarHostingView.topAnchor.constraint(equalTo: roundedContainer.topAnchor),
            toolbarHostingView.heightAnchor.constraint(equalToConstant: toolbarHeight),

            // One full-header drag mask. Its hit test excludes the complete
            // Tabs/Tabs Group container and the two toolbar buttons.
            windowDragRegion.leadingAnchor.constraint(equalTo: roundedContainer.leadingAnchor),
            windowDragRegion.trailingAnchor.constraint(equalTo: roundedContainer.trailingAnchor),
            windowDragRegion.topAnchor.constraint(equalTo: roundedContainer.topAnchor),
            windowDragRegion.heightAnchor.constraint(equalToConstant: toolbarHeight),

            // Body: an independent rounded frame nested inside the window
            // chrome. The surrounding gutter reveals the same material as the
            // Header and replaces the former full-width separator line.
            contentViewController.view.leadingAnchor.constraint(
                equalTo: roundedContainer.leadingAnchor,
                constant: bodyInset
            ),
            contentViewController.view.trailingAnchor.constraint(
                equalTo: roundedContainer.trailingAnchor,
                constant: -bodyInset
            ),
            contentViewController.view.topAnchor.constraint(
                equalTo: toolbarHostingView.bottomAnchor,
                constant: bodyInset
            ),
            contentViewController.view.bottomAnchor.constraint(
                equalTo: roundedContainer.bottomAnchor,
                constant: -bodyInset
            ),
        ])
    }

    // MARK: - Layout Updates

    /// Called from `MainWindowRootView.layout()` — guaranteed to run
    /// after the system's titlebar layout in the same layout pass.
    fileprivate func handleRootViewLayout() {
        // Update content mask to match roundedContainer bounds
        if let maskLayer = contentMaskLayer {
            let bounds = roundedContainer.bounds
            let path = CGPath(roundedRect: bounds, cornerWidth: cornerRadius, cornerHeight: cornerRadius, transform: nil)
            maskLayer.path = path
        }

        adjustTrafficLights()
    }

    // MARK: - Traffic Lights

    private func adjustTrafficLights() {
        guard let window = view.window else { return }

        if window.styleMask.contains(.fullScreen) {
            // Fullscreen traffic lights are handled by MainWindowController.
            return
        }

        var xOffset: CGFloat = 0

        for buttonType in trafficLightButtonTypes {
            guard let button = window.standardWindowButton(buttonType) else { continue }

            if trafficLightOriginalSuperviews[buttonType] == nil, let original = button.superview {
                trafficLightOriginalSuperviews[buttonType] = original
            }

            let leadingConstant = trafficLightPosition.x + xOffset

            if button.superview != roundedContainer {
                button.removeFromSuperview()
                button.translatesAutoresizingMaskIntoConstraints = false
                roundedContainer.addSubview(button)

                let constraints = [
                    button.leadingAnchor.constraint(equalTo: roundedContainer.leadingAnchor, constant: leadingConstant),
                    button.topAnchor.constraint(equalTo: roundedContainer.topAnchor, constant: trafficLightTopInset)
                ]
                trafficLightConstraints[buttonType] = constraints
                NSLayoutConstraint.activate(constraints)
            } else if let constraints = trafficLightConstraints[buttonType], constraints.count == 2 {
                constraints[0].constant = leadingConstant
                constraints[1].constant = trafficLightTopInset
            }

            // Next button position: current position + button width + gap
            let buttonWidth = max(button.frame.width, button.fittingSize.width)
            xOffset += buttonWidth + trafficLightSpacing
        }
    }

    private func restoreTrafficLightsToSystemContainer(_ window: NSWindow) {
        for buttonType in trafficLightButtonTypes {
            guard let button = window.standardWindowButton(buttonType) else { continue }
            guard let originalSuperview = trafficLightOriginalSuperviews[buttonType] else { continue }

            if let constraints = trafficLightConstraints[buttonType] {
                NSLayoutConstraint.deactivate(constraints)
                trafficLightConstraints[buttonType] = nil
            }

            if button.superview != originalSuperview {
                button.removeFromSuperview()
                button.translatesAutoresizingMaskIntoConstraints = true
                originalSuperview.addSubview(button)
            }
        }
    }

    // MARK: - External Layout State

    func updateWindowFullScreenState(_ isFullScreen: Bool) {
        sidebarLayoutState.updateWindowFullScreen(isFullScreen)
        windowDragRegion?.isFullScreen = isFullScreen
        windowDragRegion?.isHidden = isFullScreen
    }
}

// MARK: - Interactive Toolbar Hosting View

/// SwiftUI content never falls through to implicit titlebar dragging. The
/// explicit drag mask above it decides which non-Tab header points move the
/// window.
private final class InteractiveToolbarHostingView: NSHostingView<AnyView> {
    override var mouseDownCanMoveWindow: Bool { false }
}

/// Covers the full compact header but only participates in hit testing outside
/// the Tabs/Tabs Group container and the actual action button bounds.
/// Everything else—leading chrome, header padding, vertical bands and gaps
/// around controls—is a deliberate window-drag region.
private final class CompactToolbarWindowDragRegion: NSView {
    var isFullScreen = false
    var tabStripWidth: CGFloat = 300

    override var mouseDownCanMoveWindow: Bool { false }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func hitTest(_ point: NSPoint) -> NSView? {
        // AppKit supplies `point` in this view's superview coordinate space.
        // The exclusion geometry is expressed in local bounds, so comparing
        // the raw point against `bounds` makes every top-aligned Header point
        // miss whenever this view's frame origin is non-zero.
        guard !isHidden, frame.contains(point) else { return nil }
        let localPoint = convert(point, from: superview)
        let frames = compactToolbarInteractionFrames(
            in: bounds, isFullScreen: isFullScreen, tabStripWidth: tabStripWidth
        )
        return frames.containsInteractivePoint(localPoint) ? nil : self
    }

    override func mouseDown(with event: NSEvent) {
        guard let window, !window.styleMask.contains(.fullScreen) else { return }

        if event.clickCount == 2 {
            performConfiguredDoubleClickAction(on: window)
            return
        }

        (window as? ActriumWindow)?.performExplicitWindowDrag(with: event)
    }

    private func performConfiguredDoubleClickAction(on window: NSWindow) {
        let action = UserDefaults.standard.string(forKey: "AppleActionOnDoubleClick") ?? "Maximize"
        switch action {
        case "Minimize":
            window.miniaturize(nil)
        case "None":
            break
        default:
            window.zoom(nil)
        }
    }
}

// MARK: - Self-Drawn Toolbar View

private enum ToolbarTabSectionID: Hashable {
    case group(UUID)
    case ungrouped(afterGroupID: UUID?)
}

private struct ToolbarTabSection: Identifiable {
    let id: ToolbarTabSectionID
    let group: TabGroup?
    let tabs: [Tab]

    init(group: TabGroup?, tabs: [Tab], precedingGroupID: UUID?) {
        self.group = group
        self.tabs = tabs
        self.id = group.map { .group($0.id) }
            ?? .ungrouped(afterGroupID: precedingGroupID)
    }
}

private enum ToolbarTabStripCoordinateSpace {
    static let name = "actrium.main-window.tabs-strip"
}

private struct ToolbarTabFramePreferenceKey: PreferenceKey {
    static var defaultValue: [UUID: CGRect] = [:]

    static func reduce(value: inout [UUID: CGRect], nextValue: () -> [UUID: CGRect]) {
        value.merge(nextValue(), uniquingKeysWith: { _, latest in latest })
    }
}

private struct ToolbarTabGroupFramePreferenceKey: PreferenceKey {
    static var defaultValue: [UUID: CGRect] = [:]

    static func reduce(value: inout [UUID: CGRect], nextValue: () -> [UUID: CGRect]) {
        value.merge(nextValue(), uniquingKeysWith: { _, latest in latest })
    }
}

private struct ToolbarTabGroupHeaderFramePreferenceKey: PreferenceKey {
    static var defaultValue: [UUID: CGRect] = [:]

    static func reduce(value: inout [UUID: CGRect], nextValue: () -> [UUID: CGRect]) {
        value.merge(nextValue(), uniquingKeysWith: { _, latest in latest })
    }
}

/// Owns address-bar panels whose arrows are anchored to hover-only controls.
/// The anchor controls must remain visible until AppKit confirms dismissal;
/// mouse hover alone is not a sufficient presentation state.
@MainActor
private final class AddressBarPanelPresentationCoordinator: NSObject, ObservableObject,
    NSSharingServicePickerDelegate
{
    @Published private(set) var presentedTabID: UUID?

    private var sharingServicePicker: NSSharingServicePicker?

    func isPresentingPanel(anchoredTo tabID: UUID) -> Bool {
        presentedTabID == tabID
    }

    func showSharePicker(for url: URL, anchoredTo tabID: UUID) {
        guard let window = NSApp.keyWindow,
              let contentView = window.contentView else { return }

        let windowPoint = window.convertPoint(fromScreen: NSEvent.mouseLocation)
        let contentPoint = contentView.convert(windowPoint, from: nil)
        let anchor = NSRect(origin: contentPoint, size: NSSize(width: 1, height: 1))
        let picker = NSSharingServicePicker(items: [url])

        picker.delegate = self
        sharingServicePicker = picker
        presentedTabID = tabID
        picker.show(relativeTo: anchor, of: contentView, preferredEdge: .minY)
    }

    func sharingServicePicker(
        _ sharingServicePicker: NSSharingServicePicker,
        didChoose service: NSSharingService?
    ) {
        guard self.sharingServicePicker === sharingServicePicker else { return }
        self.sharingServicePicker = nil
        presentedTabID = nil
    }
}

enum AddressEditingPresentationPhase: Equatable {
    case backgroundOnly
    case contents
    case focused

    var showsContents: Bool {
        self != .backgroundOnly
    }

    var showsFocusAffordances: Bool {
        self == .focused
    }
}

struct MainWindowTabsView: View {
    @ObservedObject var viewModel: BrowserViewModel
    @ObservedObject var historyVM: HistoryViewModel
    @ObservedObject var bookmarkVM: BookmarkViewModel
    @ObservedObject var layoutState: SidebarLayoutState
    @ObservedObject var interaction: ToolbarTabInteractionCoordinator
    @ObservedObject private var windowChrome = WindowChromeManager.shared
    @ObservedObject private var bindings = RealmServiceBindings.shared
    @Environment(\.colorScheme) private var colorScheme

    @State private var addressText: String = ""
    @State private var addressDrafts: [UUID: String] = [:]
    @State private var hasInputActivity: Bool = false
    /// True while an input method holds uncommitted (pre-edit) text in the
    /// address field. That text never reaches the binding, so the placeholder
    /// has to stand down on this signal instead of on the text.
    @State private var isAddressComposing = false
    @State private var editingGroupID: UUID?
    @State private var groupNameDraft: String = ""
    @State private var hoveredTabID: UUID?
    @State private var hoveredBadgeTabID: UUID?
    @State private var activeTabRevealTask: Task<Void, Never>?
    @State private var addressPresentationTask: Task<Void, Never>?
    @State private var addressPresentationPhase: AddressEditingPresentationPhase = .backgroundOnly
    @State private var addressEditingSessionID: UInt64 = 0
    @State private var isCurrentTabObscured = false
    @State private var tabStripContentOffsetX: CGFloat = 0
    @StateObject private var addressPanelPresentation = AddressBarPanelPresentationCoordinator()

    private let itemSpacing = CompactToolbarLayout.itemSpacing

    var body: some View {
        // Subscribe to colorScheme so AppColors / WindowChromeStyle values
        // backed by NSApp.effectiveAppearance re-evaluate immediately on
        // appearance changes without waiting for user interaction.
        let _ = colorScheme
        GeometryReader { geo in
            let resolvedTabStripWidth = tabStripWidth(in: geo.size.width)

            HStack(spacing: 0) {
                Color.clear
                    .frame(
                        width: CompactToolbarLayout.leadingReserve(
                            isFullScreen: layoutState.isWindowFullScreen
                        ),
                        height: 1
                    )

                Color.clear.frame(width: itemSpacing, height: 1)

                tabStrip
                    .frame(width: resolvedTabStripWidth)

                Spacer(minLength: itemSpacing)

                HStack(spacing: itemSpacing) {
                    ForEach(CompactToolbarAction.visibleActions, id: \.self) { action in
                        headerButton(for: action)
                    }
                }
            }
            .padding(.horizontal, CompactToolbarLayout.horizontalPadding)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
            // Transparent by design: Header and outer frame are one shared
            // NSVisualEffectView surface owned by MainWindowRootView.
            .background(Color.clear)
            .onAppear {
                layoutState.updateTabStripWidth(resolvedTabStripWidth)
            }
            .onChange(of: resolvedTabStripWidth) { _, width in
                layoutState.updateTabStripWidth(width)
            }
        }
        .onAppear {
            updateDisplayText()
            consumePendingAddressBarFocusRequest()
        }
        .onChange(of: viewModel.currentTab?.url) { _, _ in updateDisplayText() }
        .onChange(of: viewModel.currentTab?.title) { _, _ in updateDisplayText() }
        .onChange(of: viewModel.currentTabId) { oldTabID, newTabID in
            if interaction.isAddressEditing,
               let outgoingTabID = interaction.interactionTabID ?? oldTabID,
               outgoingTabID != newTabID {
                saveAddressDraftIfNeeded(for: outgoingTabID)
            }
            hoveredBadgeTabID = nil
            interaction.activeTabChanged(to: newTabID)
            updateDisplayText()
        }
        .onChange(of: viewModel.addressBarFocusRequestID) { _, _ in
            consumePendingAddressBarFocusRequest()
        }
        .onChange(of: viewModel.shouldAutoFocusAddressBar) { _, shouldFocus in
            if shouldFocus {
                consumePendingAddressBarFocusRequest()
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSNotification.Name("com.actro.dismissAddressBarFocus"))) { notification in
            if let sourceViewModel = notification.object as? BrowserViewModel,
               sourceViewModel !== viewModel {
                return
            }
            exitEditingMode()
        }
        .onDisappear {
            activeTabRevealTask?.cancel()
            addressPresentationTask?.cancel()
        }
    }

    // MARK: - Tabs

    private var tabStrip: some View {
        GeometryReader { geo in
            let sections = tabSections
            let strip = stripTabWidths(
                for: sections,
                viewportWidth: geo.size.width,
                contentOffsetX: tabStripContentOffsetX
            )
            let tabWidths = strip.slotWidths
            let accordionPresentations = accordionTabPresentations(
                for: sections,
                tabWidths: tabWidths,
                plateWidths: strip.plateWidths,
                viewportWidth: geo.size.width,
                contentOffsetX: tabStripContentOffsetX
            )
            let currentTabObscured = viewModel.currentTabId.flatMap {
                accordionPresentations[$0]?.isObscured
            } ?? false

            ZStack(alignment: .topLeading) {
                ScrollViewReader { proxy in
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 0) {
                            ForEach(sections) { section in
                                if let group = section.group {
                                    groupedTabs(
                                        group,
                                        tabs: section.tabs,
                                        tabWidths: tabWidths,
                                        plateWidths: strip.plateWidths,
                                        narrowingProgress: strip.narrowingProgress,
                                        accordionPresentations: accordionPresentations,
                                        onFoldedTabTap: { tabID, disposition in
                                            unfoldAccordionTab(
                                                tabID,
                                                disposition: disposition,
                                                in: proxy
                                            )
                                        }
                                    )
                                } else {
                                    HStack(spacing: 0) {
                                        ForEach(section.tabs) { tab in
                                            renderedTab(
                                                tab,
                                                width: tabWidths[tab.id]
                                                    ?? preferredTabWidth(for: tab),
                                                plateWidth: strip.plateWidths[tab.id]
                                                    ?? tabWidths[tab.id]
                                                    ?? preferredTabWidth(for: tab),
                                                narrowingProgress: tab.id == viewModel.currentTabId
                                                    ? strip.narrowingProgress
                                                    : 0,
                                                accordionPresentation: accordionPresentations[tab.id]
                                                    ?? .identity,
                                                onFoldedTabTap: { tabID, disposition in
                                                    unfoldAccordionTab(
                                                        tabID,
                                                        disposition: disposition,
                                                        in: proxy
                                                    )
                                                }
                                            )
                                        }
                                    }
                                }
                            }
                        }
                        .padding(CompactToolbarLayout.tabStripContentPadding)
                        .animation(ToolbarTabMotion.slide, value: viewModel.currentTabId)
                    }
                    .onScrollGeometryChange(for: CGFloat.self) { geometry in
                        geometry.contentOffset.x
                    } action: { _, offsetX in
                        tabStripContentOffsetX = offsetX
                    }
                    .onChange(of: viewModel.currentTabId) { _, tabID in
                        guard let tabID else { return }
                        scheduleActiveTabSelectionScroll(to: tabID, in: proxy)
                    }
                    .onReceive(NotificationCenter.default.publisher(for: .ensureActiveTabVisibleRequested)) { notification in
                        guard let sourceViewModel = notification.object as? BrowserViewModel,
                              sourceViewModel === viewModel else { return }
                        scheduleActiveTabReveal(in: proxy)
                    }
                }

                movingTabForeground
                movingGroupForeground(tabWidths: tabWidths)
            }
            .onAppear {
                interaction.updateTabStripWidth(geo.size.width)
                isCurrentTabObscured = currentTabObscured
            }
            .onChange(of: geo.size.width) { _, width in
                interaction.updateTabStripWidth(width)
            }
            .onChange(of: currentTabObscured) { _, obscured in
                isCurrentTabObscured = obscured
            }
        }
        .coordinateSpace(name: ToolbarTabStripCoordinateSpace.name)
        .onPreferenceChange(ToolbarTabFramePreferenceKey.self) {
            interaction.updateTabFrames($0)
        }
        .onPreferenceChange(ToolbarTabGroupFramePreferenceKey.self) {
            interaction.updateGroupFrames($0)
        }
        .onPreferenceChange(ToolbarTabGroupHeaderFramePreferenceKey.self) {
            interaction.updateGroupHeaderFrames($0)
        }
        .simultaneousGesture(tabReorderGesture)
        .frame(height: CompactToolbarLayout.tabStripHeight)
    }

    private func revealActiveTabIfNeeded(in proxy: ScrollViewProxy) {
        guard let tabID = viewModel.currentTabId else { return }

        withAnimation(ToolbarTabMotion.slide) {
            // An anchorless scroll is deliberately idempotent: SwiftUI moves
            // the smallest distance needed to expose a clipped item and does
            // nothing when it is already fully visible. Do not depend on the
            // preference geometry being refreshed by the preceding drag;
            // stale geometry was the reason body focus could miss the reveal.
            // A Tab wider than the viewport is the only case that needs an
            // explicit anchor because it can never be fully visible.
            if interaction.revealAlignment(for: tabID) == .center {
                proxy.scrollTo(tabID, anchor: .center)
            } else {
                proxy.scrollTo(tabID)
            }
        }
    }

    /// A folded edge slice is a reveal affordance, not the normal Tab target.
    /// Its first click only peels that Tab open; a later click on the complete
    /// Tab performs the ordinary selection/editing action.
    private func unfoldAccordionTab(
        _ tabID: UUID,
        disposition: ToolbarAccordionTabClickDisposition,
        in proxy: ScrollViewProxy
    ) {
        withAnimation(ToolbarTabMotion.slide) {
            switch disposition {
            case .unfoldLeading:
                proxy.scrollTo(tabID, anchor: .leading)
            case .unfoldTrailing:
                proxy.scrollTo(tabID, anchor: .trailing)
            case .activate:
                break
            }
        }
    }

    /// Scroll and drag animations report their final preference geometry on a
    /// later render pass. Check once on the next main-actor turn, then verify
    /// again after the toolbar's own slide animation has settled. A fully
    /// visible Tab remains a no-op on both passes.
    private func scheduleActiveTabReveal(in proxy: ScrollViewProxy) {
        activeTabRevealTask?.cancel()
        activeTabRevealTask = Task { @MainActor in
            await Task.yield()
            guard !Task.isCancelled else { return }
            revealActiveTabIfNeeded(in: proxy)

            try? await Task.sleep(nanoseconds: 210_000_000)
            guard !Task.isCancelled else { return }
            revealActiveTabIfNeeded(in: proxy)
        }
    }

    /// Ensures a newly selected or newly appended Tab scrolls completely past
    /// the accordion edge inset even when `currentTabId` changes before the
    /// ScrollView's document content size reflects the new active-Tab width.
    private func scheduleActiveTabSelectionScroll(
        to tabID: UUID,
        in proxy: ScrollViewProxy
    ) {
        withAnimation(ToolbarTabMotion.slide) {
            proxy.scrollTo(tabID, anchor: .center)
        }
        activeTabRevealTask?.cancel()
        activeTabRevealTask = Task { @MainActor in
            await Task.yield()
            guard !Task.isCancelled, viewModel.currentTabId == tabID else { return }
            withAnimation(ToolbarTabMotion.slide) {
                proxy.scrollTo(tabID, anchor: .center)
            }

            try? await Task.sleep(nanoseconds: 210_000_000)
            guard !Task.isCancelled,
                  viewModel.currentTabId == tabID,
                  isCurrentTabObscured else { return }
            withAnimation(ToolbarTabMotion.slide) {
                proxy.scrollTo(tabID, anchor: .center)
            }
        }
    }

    private var tabSections: [ToolbarTabSection] {
        var precedingGroupID: UUID?
        return viewModel.tabsOrganizedByGroups().map { section in
            let toolbarSection = ToolbarTabSection(
                group: section.group,
                tabs: section.tabs,
                precedingGroupID: precedingGroupID
            )
            if let groupID = section.group?.id {
                precedingGroupID = groupID
            }
            return toolbarSection
        }
    }

    /// Corners follow the logical order, rather than whatever happens to be
    /// touching the ScrollView viewport. A surface can own either outer edge,
    /// both outer edges, or neither.
    private func toolbarSurfaceShape(
        isLeadingEdge: Bool,
        isTrailingEdge: Bool
    ) -> UnevenRoundedRectangle {
        let leadingRadius = isLeadingEdge
            ? CompactToolbarLayout.edgeTabCornerRadius
            : CompactToolbarLayout.tabCornerRadius
        let trailingRadius = isTrailingEdge
            ? CompactToolbarLayout.edgeTabCornerRadius
            : CompactToolbarLayout.tabCornerRadius

        return UnevenRoundedRectangle(
            cornerRadii: .init(
                topLeading: leadingRadius,
                bottomLeading: leadingRadius,
                bottomTrailing: trailingRadius,
                topTrailing: trailingRadius
            ),
            style: .continuous
        )
    }

    private func tabShape(for tab: Tab) -> UnevenRoundedRectangle {
        let sections = tabSections
        let firstSection = sections.first
        let lastSection = sections.last

        // A leading group header precedes its member Tabs. An expanded last
        // group delegates the trailing outer corners to its final member Tab.
        let isLeadingEdge = firstSection?.group == nil
            && firstSection?.tabs.first?.id == tab.id
        let isTrailingEdge = lastSection?.group?.isCollapsed != true
            && lastSection?.tabs.last?.id == tab.id

        return toolbarSurfaceShape(
            isLeadingEdge: isLeadingEdge,
            isTrailingEdge: isTrailingEdge
        )
    }

    private func groupShape(for group: TabGroup) -> UnevenRoundedRectangle {
        let sections = tabSections
        return toolbarSurfaceShape(
            isLeadingEdge: sections.first?.group?.id == group.id,
            isTrailingEdge: sections.last?.group?.id == group.id
        )
    }

    /// Every Tab surface insets itself by the Tab separation on both sides, so
    /// a group's painted area has to inset by the same amount to keep the gap
    /// to a neighboring Tab identical to every other Tab seam.
    private func groupBorderInset(for group: TabGroup) -> CGFloat {
        group.isCollapsed ? 0 : CompactToolbarLayout.tabSeparationWidth
    }

    /// The group outline, stroked just *outside* the group area: the header
    /// and every member Tab keep their full height, and the line never
    /// composites over the group wash. Both edges end immediately outside
    /// the group's painted area, matching the inset Tab surfaces.
    private func groupBorderOutline(for group: TabGroup) -> some View {
        // A dragged Tab hovering the group marks it as the drop target by
        // deepening the outline.
        let isDropTarget = interaction.isDragging && interaction.hoveredGroupID == group.id
        return groupShape(for: group)
            .inset(by: -groupBorderWidth / 2)
            .stroke(
                group.color.swiftUIColor.opacity(
                    isDropTarget ? groupDropTargetBorderOpacity : groupTintOpacity
                ),
                lineWidth: groupBorderWidth
            )
            .padding(.horizontal, groupBorderInset(for: group))
            .animation(.easeOut(duration: 0.15), value: isDropTarget)
    }

    /// The custom name shown in the header: at most 10 characters, elided.
    private func groupDisplayName(_ group: TabGroup) -> String {
        group.name.count > 10 ? String(group.name.prefix(10)) + "…" : group.name
    }

    private func groupLabelWidth(_ group: TabGroup) -> CGFloat {
        // The frame below subtracts the reserved trailing separation, so the
        // width has to add it back or the last character gets clipped.
        let separation = group.isCollapsed
            ? 0 : CompactToolbarLayout.tabSeparationWidth
        let memberCount = viewModel.tabs.filter { $0.groupId == group.id }.count
        let countWidth = CGFloat(max(1, String(max(memberCount, 0)).count)) * 6

        // Unnamed header: chevron (16) + spacing (3) + count + padding (10).
        guard !group.name.isEmpty else {
            return 29 + countWidth + separation
        }

        // Named header: chevron (16) + spacing (3) + name + spacing (5) +
        // count + padding (10). Measure the name with the font it renders in
        // so wide glyphs (CJK, for example) are not clipped.
        let nameWidth = (groupDisplayName(group) as NSString).size(withAttributes: [
            .font: NSFont.systemFont(ofSize: 12, weight: .semibold)
        ]).width
        return min(176, max(82, 34 + ceil(nameWidth) + countWidth + separation + 2))
    }

    private func tabStripWidth(in toolbarWidth: CGFloat) -> CGFloat {
        let sections = tabSections
        let visibleTabs = sections.flatMap { section in
            section.group?.isCollapsed == true ? [] : section.tabs
        }
        let tabsWidth = visibleTabs.reduce(CGFloat.zero) { result, tab in
            result + preferredTabWidth(for: tab)
        }
        let groupHeaderWidth = sections.reduce(CGFloat.zero) { result, section in
            result + (section.group.map(groupLabelWidth) ?? 0)
        }
        let contentWidth = tabsWidth
            + groupHeaderWidth
            + CompactToolbarLayout.tabStripContentPadding * 2
        return min(
            contentWidth,
            CompactToolbarLayout.maximumTabStripWidth(
                in: toolbarWidth,
                isFullScreen: layoutState.isWindowFullScreen
            )
        )
    }

    private func preferredTabWidth(for tab: Tab) -> CGFloat {
        viewModel.currentTabId == tab.id
            ? activeTabWidth
            : inactiveTabWidths(for: tab).preferred
    }

    private var activeTabWidth: CGFloat {
        min(
            CompactToolbarLayout.activeTabMaxWidth,
            max(CompactToolbarLayout.activeTabMinWidth, CompactToolbarLayout.activeTabPreferredWidth)
        )
    }

    /// Preferred and compressed widths for the inactive presentation.
    private func inactiveTabWidths(for tab: Tab) -> (preferred: CGFloat, minimum: CGFloat) {
        let title = tab.title.isEmpty ? "New Tab" : tab.title
        let titleWidth = ceil(
            (title as NSString).size(
                withAttributes: [.font: NSFont.systemFont(ofSize: 12.5)]
            ).width
        )
        let state = tab.securityBadgeState(assurance: bindings.badges[tab.id])
        let hasBadge = tab.showsGuest && state.securitySymbol != nil
        return CompactToolbarLayout.inactiveTabWidths(titleWidth: titleWidth, hasBadge: hasBadge)
    }

    private func adaptiveTabWidths(
        for sections: [ToolbarTabSection],
        viewportWidth: CGFloat,
        treatingCurrentTabAsInactive: Bool = false
    ) -> [UUID: CGFloat] {
        let visibleTabs = sections.flatMap { section in
            section.group?.isCollapsed == true ? [] : section.tabs
        }
        let groupHeaderWidth = sections.reduce(CGFloat.zero) { result, section in
            result + (section.group.map(groupLabelWidth) ?? 0)
        }
        let availableTabWidth = max(
            0,
            viewportWidth
                - groupHeaderWidth
                - CompactToolbarLayout.tabStripContentPadding * 2
        )
        let inputs = visibleTabs.map { tab in
            let isCurrent = !treatingCurrentTabAsInactive && viewModel.currentTabId == tab.id
            let widths = isCurrent
                ? (preferred: activeTabWidth, minimum: CompactToolbarLayout.activeTabCompressedMinWidth)
                : inactiveTabWidths(for: tab)
            return ToolbarAdaptiveTabWidthInput(
                id: tab.id, preferredWidth: widths.preferred, minimumWidth: widths.minimum
            )
        }
        return toolbarAdaptiveTabWidths(
            inputs: inputs,
            availableWidth: availableTabWidth
        )
    }

    /// Resolves logical, pre-effect Tab frames from the same widths and gaps
    /// used by the HStacks. Scroll geometry supplies the one moving input, so
    /// presentation, opacity and hit testing cannot feed back from an already
    /// offset visual frame.
    /// Logical, pre-effect Tab frames from the same widths and gaps the HStacks
    /// use. Kept separate from `accordionTabPresentations` so the width pass can
    /// read a Tab's base frame before the accordion is applied.
    ///
    /// Order is significant: the accordion finds each edge Tab's incoming cover
    /// at `index ± 1`.
    private func logicalTabFrames(
        for sections: [ToolbarTabSection],
        tabWidths: [UUID: CGFloat],
        contentOffsetX: CGFloat
    ) -> [ToolbarAccordionTabLayoutInput] {
        var contentX = CompactToolbarLayout.tabStripContentPadding
        var inputs: [ToolbarAccordionTabLayoutInput] = []

        for section in sections {
            if let group = section.group {
                contentX += groupLabelWidth(group)
            }

            if section.group?.isCollapsed != true {
                for tab in section.tabs {
                    let width = tabWidths[tab.id] ?? preferredTabWidth(for: tab)
                    inputs.append(
                        ToolbarAccordionTabLayoutInput(
                            id: tab.id,
                            frame: CGRect(
                                x: contentX - contentOffsetX,
                                y: CompactToolbarLayout.tabStripContentPadding,
                                width: width,
                                height: 32
                            )
                        )
                    )
                    contentX += width
                }
            }
        }

        return inputs
    }

    /// Strip widths, plus how far the current Tab has been narrowed.
    ///
    /// `narrowingProgress` drives the current Tab's content as well as its width:
    /// at 0 it keeps the active layout, at 1 it reads as a normal Tab.
    private struct StripTabWidths {
        /// Laid-out slot widths. These stay put while a Tab narrows, so the
        /// strip's content length — and its scrollable range — never changes
        /// under the pointer.
        var slotWidths: [UUID: CGFloat]
        /// Width each Tab's plate actually paints. Only the narrowed current
        /// Tab differs from its slot.
        var plateWidths: [UUID: CGFloat]
        var narrowingProgress: CGFloat
    }

    /// Strip widths, with the folded current Tab pushed down to the width a
    /// normal Tab would take.
    ///
    /// The progress is the incoming neighbour's advance, not the clipped
    /// overflow: the neighbour starts pushing the moment it reaches the edge
    /// Tab's far edge, and the shrink completes exactly when it reaches the
    /// narrowed width. From there the neighbour keeps advancing and the
    /// accordion's overlap takes over, so a plate narrows first and is covered
    /// afterwards — on both edges.
    ///
    /// Every term is read from the *base* frames, never from the interpolated
    /// ones, so this stays a pure function of (scroll offset, tabs, viewport)
    /// and cannot oscillate with the geometry it produces. The target width
    /// comes from the same compression run with the current Tab measured as
    /// inactive, so a narrowed plate matches its neighbours exactly.
    private func stripTabWidths(
        for sections: [ToolbarTabSection],
        viewportWidth: CGFloat,
        contentOffsetX: CGFloat
    ) -> StripTabWidths {
        let baseWidths = adaptiveTabWidths(for: sections, viewportWidth: viewportWidth)
        let unchanged = StripTabWidths(
            slotWidths: baseWidths,
            plateWidths: baseWidths,
            narrowingProgress: 0
        )
        guard let currentTabId = viewModel.currentTabId,
              let baseWidth = baseWidths[currentTabId] else {
            return unchanged
        }

        let baseFrames = logicalTabFrames(
            for: sections,
            tabWidths: baseWidths,
            contentOffsetX: contentOffsetX
        )
        // Use the accordion's own edge assignment: only the Tab that actually
        // owns the edge (and therefore gets covered) narrows.
        let basePresentations = toolbarAccordionTabPresentations(
            inputs: baseFrames,
            viewportWidth: viewportWidth
        )
        guard let edge = basePresentations[currentTabId]?.edge,
              let index = baseFrames.firstIndex(where: { $0.id == currentTabId }) else {
            return unchanged
        }

        let inactiveWidths = adaptiveTabWidths(
            for: sections,
            viewportWidth: viewportWidth,
            treatingCurrentTabAsInactive: true
        )
        guard let targetWidth = inactiveWidths[currentTabId] else { return unchanged }

        let shrinkable = baseWidth - targetWidth
        guard shrinkable > 0 else { return unchanged }

        // Matches the accordion's default `edgeInset`.
        let edgeInset: CGFloat = 2
        let push: CGFloat
        switch edge {
        case .leading:
            guard baseFrames.indices.contains(index + 1) else { return unchanged }
            let coverMinX = baseFrames[index + 1].frame.minX
            push = (edgeInset + baseWidth - coverMinX) / shrinkable
        case .trailing:
            guard index > 0 else { return unchanged }
            let coverMaxX = baseFrames[index - 1].frame.maxX
            let pinnedMaxX = max(edgeInset, viewportWidth - edgeInset)
            push = (coverMaxX - (pinnedMaxX - baseWidth)) / shrinkable
        }

        let progress = min(1, max(0, push))
        var plateWidths = baseWidths
        plateWidths[currentTabId] = baseWidth - shrinkable * progress
        return StripTabWidths(
            slotWidths: baseWidths,
            plateWidths: plateWidths,
            narrowingProgress: progress
        )
    }

    private func accordionTabPresentations(
        for sections: [ToolbarTabSection],
        tabWidths: [UUID: CGFloat],
        plateWidths: [UUID: CGFloat],
        viewportWidth: CGFloat,
        contentOffsetX: CGFloat
    ) -> [UUID: ToolbarAccordionTabPresentation] {
        let frames = logicalTabFrames(
            for: sections,
            tabWidths: tabWidths,
            contentOffsetX: contentOffsetX
        )
        // Slots keep their laid-out width; only the plate a Tab actually paints
        // rides along, so the cover starts overlapping exactly when it reaches
        // the narrowed plate.
        let inputs = frames.map { input -> ToolbarAccordionTabLayoutInput in
            guard let plateWidth = plateWidths[input.id],
                  plateWidth != input.frame.width else {
                return input
            }
            var narrowed = input
            narrowed.pinnedWidth = plateWidth
            return narrowed
        }
        return toolbarAccordionTabPresentations(
            inputs: inputs,
            viewportWidth: viewportWidth
        )
    }

    @ViewBuilder
    private func renderedTab(
        _ tab: Tab,
        width: CGFloat,
        plateWidth: CGFloat,
        narrowingProgress: CGFloat,
        accordionPresentation: ToolbarAccordionTabPresentation,
        onFoldedTabTap: @escaping (UUID, ToolbarAccordionTabClickDisposition) -> Void
    ) -> some View {
        let isMoving = interaction.isMovingTab(tab.id)
        let shouldDismissObscuredAddressFocus = toolbarShouldDismissObscuredAddressFocus(
            presentation: accordionPresentation,
            isCurrentTab: tab.id == viewModel.currentTabId,
            isAddressEditing: interaction.isAddressEditing,
            showsFocusAffordances: addressPresentationPhase.showsFocusAffordances
        )
        let tabContainer = ZStack {
            if isMoving {
                Color.clear
            } else {
                tabLabel(
                    tab,
                    accordionPresentation: accordionPresentation,
                    narrowingProgress: narrowingProgress
                )
                    .frame(width: plateWidth)
                    .mask {
                        accordionCoverMask(accordionPresentation)
                    }
                    // The Safari-style focus ring deliberately extends past
                    // the Tab surface, so it must be drawn after the accordion
                    // content mask instead of being clipped inside the label.
                    .overlay {
                        addressFocusRing(
                            for: tab,
                            isVisible: !accordionPresentation.isObscured
                        )
                    }
                    .overlay {
                        edgeStackIndicator(
                            for: tab,
                            presentation: accordionPresentation
                        )
                    }
                    // Only an incoming cover needs a painted boundary. Flat
                    // Tabs expose the real Header through their inset plate.
                    .overlay {
                        layeredTabBoundary(
                            for: tab,
                            edge: accordionPresentation.coverEdge,
                            isVisible: accordionPresentation.isOverlapCover
                        )
                    }
                    .allowsHitTesting(!accordionPresentation.isFolded)
            }
        }
        // The slot swaps between its label and a transparent placeholder
        // instantly. Only the slot's geometry participates in reordering.
        .transaction { transaction in
            transaction.animation = nil
        }
        // The slot keeps its laid-out width; the plate inside is pinned to the
        // edge it is folding against.
        .frame(
            width: width,
            height: 32,
            alignment: accordionPresentation.edge == .trailing ? .trailing : .leading
        )
        .background {
            GeometryReader { proxy in
                Color.clear.preference(
                    key: ToolbarTabFramePreferenceKey.self,
                    value: [
                        tab.id: proxy.frame(in: .named(ToolbarTabStripCoordinateSpace.name))
                    ]
                )
            }
        }
        .contentShape(tabShape(for: tab))
        .overlay {
            if accordionPresentation.isFolded, !isMoving {
                Color.clear
                    .contentShape(tabShape(for: tab))
                    .onTapGesture {
                        onFoldedTabTap(
                            tab.id,
                            accordionPresentation.clickDisposition
                        )
                    }
                    .help("Reveal Tab")
                    .accessibilityLabel(
                        "Reveal \(tab.title.isEmpty ? "New Tab" : tab.title)"
                    )
                    .accessibilityAddTraits(.isButton)
            }
        }
        .id(tab.id)
        // Move the real Tab rather than drawing a decorative proxy above the
        // ScrollView. Its layout slot remains unchanged, preserving native
        // scrolling and scrollTo semantics while rendering, hit testing and
        // accessibility all follow the same accordion presentation.
        .offset(x: accordionPresentation.offsetX)
        // The edge Tab stays underneath; only the incoming neighbour draws
        // above it and can reveal its directional head. Active state never
        // changes order.
        .zIndex(accordionPresentation.stackingZIndex)
        .onChange(of: shouldDismissObscuredAddressFocus) { _, shouldDismiss in
            guard shouldDismiss else { return }

            // An obscured lower Tab no longer presents itself as an editable
            // field. End the real first-responder state as well as removing
            // the ring/caret, so unfolding cannot silently resume text entry.
            exitEditingMode()
        }
        // A Tab can migrate between two nested ForEach containers when it
        // crosses a Tabs Group boundary. Never let SwiftUI turn that logical
        // move into its default remove/insert opacity transition.
        .transition(.identity)

        tabContainer
    }

    /// Accordion depth is local to the incoming edge. The complete Tab stays
    /// opaque until 70% overlap; during the final 30%, only its first 30%
    /// transitions from transparent at the pushing edge to opaque inside.
    @ViewBuilder
    private func accordionCoverMask(
        _ presentation: ToolbarAccordionTabPresentation
    ) -> some View {
        let edgeOpacity = presentation.coverHeadEdgeOpacity

        switch presentation.coverEdge {
        case .leading:
            LinearGradient(
                stops: [
                    .init(color: .white.opacity(edgeOpacity), location: 0),
                    .init(color: .white, location: 0.3),
                    .init(color: .white, location: 1),
                ],
                startPoint: .leading,
                endPoint: .trailing
            )
        case .trailing:
            LinearGradient(
                stops: [
                    .init(color: .white, location: 0),
                    .init(color: .white, location: 0.7),
                    .init(color: .white.opacity(edgeOpacity), location: 1),
                ],
                startPoint: .leading,
                endPoint: .trailing
            )
        case nil:
            Color.white
        }
    }

    /// A single stable foreground instance follows the pointer for the whole
    /// drag. It lives above every Tabs/Tabs Group subtree, so model reordering
    /// cannot remove, insert, cross-fade, or clip the moving Tab.
    @ViewBuilder
    private var movingTabForeground: some View {
        if let tabID = interaction.movingTabID,
           let tab = viewModel.tabs.first(where: { $0.id == tabID }),
           let frame = interaction.movingTabFrame(for: tabID) {
            // The lifted Tab keeps the current-page appearance (without the
            // resting-state glass rim) and adds a shadow. Its plate is drawn
            // edge to edge on an opaque fill: at rest the plate leaves side
            // insets and a vertical gap, which would otherwise let the
            // translucent toolbar show through once the Tab floats.
            ZStack {
                tabShape(for: tab)
                    .fill(AppColors.windowChromeActiveTabPlateColor)

                tabLabel(tab, showsGlassReflection: false)
                    .frame(width: frame.width, height: frame.height)
            }
            .frame(width: frame.width, height: frame.height)
            .overlay { layeredTabBoundary(for: tab, edge: nil, isVisible: true) }
            .shadow(color: movingTabShadowColor, radius: 2, x: 0, y: 1)
            .position(x: frame.midX, y: frame.midY)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
                .zIndex(1_000)
                .id(tabID)
                .transition(.identity)
                // Pointer tracking must be direct and the foreground surface
                // must never inherit a sibling-slot animation transaction.
                .transaction { transaction in
                    transaction.animation = nil
                }
        }
    }

    /// Chrome drags a group header and all of its Tabs as one foreground block.
    /// The original subtree remains as a transparent layout placeholder until
    /// its new model position has been laid out.
    @ViewBuilder
    private func movingGroupForeground(tabWidths: [UUID: CGFloat]) -> some View {
        if let groupID = interaction.movingGroupID,
           let group = viewModel.tabGroups.first(where: { $0.id == groupID }),
           let frame = interaction.movingGroupFrame(for: groupID) {
            let tabs = viewModel.tabs.filter { $0.groupId == groupID }

            HStack(spacing: 0) {
                groupHeader(group, tabCount: tabs.count)

                if !group.isCollapsed {
                    HStack(spacing: 0) {
                        ForEach(tabs) { tab in
                            let width = tabWidths[tab.id] ?? preferredTabWidth(for: tab)
                            tabLabel(tab, showsGlassReflection: false)
                                .frame(width: width, height: 32)
                                .overlay {
                                    layeredTabBoundary(for: tab, edge: nil, isVisible: true)
                                }
                        }
                    }
                }
            }
            .frame(width: frame.width, height: frame.height)
            .background {
                groupSurface(for: group, isMoving: true)
            }
            .overlay {
                // A collapsed group is header-only; the header chip carries
                // the identity, so it draws no border.
                if !group.isCollapsed {
                    groupBorderOutline(for: group)
                }
            }
            .shadow(color: movingTabShadowColor, radius: 2, x: 0, y: 1)
            .position(x: frame.midX, y: frame.midY)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
            .zIndex(1_000)
            .id(groupID)
            .transition(.identity)
            .transaction { transaction in
                transaction.animation = nil
            }
        }
    }

    private func interactionState(for tab: Tab) -> ToolbarTabInteractionPhase {
        interaction.phase(for: tab.id, activeTabID: viewModel.currentTabId)
    }

    /// A dragged Tab (or group) lifts off the strip, so its foreground casts
    /// a soft shadow onto the surface underneath.
    private var movingTabShadowColor: Color {
        Color.black.opacity(AppColors.usesDarkAppearance ? 0.28 : 0.10)
    }

    /// One tint for every group surface — the header chip, the group
    /// background wash and the border — so a group reads as a single color
    /// at a single opacity.
    private var groupTintOpacity: Double {
        0.2
    }

    /// Outline opacity while a dragged Tab hovers this group.
    private var groupDropTargetBorderOpacity: Double {
        0.5
    }

    /// Width of the group border stroke, also used to keep the group wash
    /// clear of the hairline so the two never composite over each other.
    private var groupBorderWidth: CGFloat {
        2
    }

    private var tabReorderGesture: some Gesture {
        DragGesture(
            minimumDistance: 6,
            coordinateSpace: .named(ToolbarTabStripCoordinateSpace.name)
        )
        .onChanged { value in
            interaction.updateInPlaceDrag(
                startLocationX: value.startLocation.x,
                locationX: value.location.x,
                activeTabID: viewModel.currentTabId,
                viewModel: viewModel
            )
        }
        .onEnded { _ in
            interaction.finishDrag(activeTabID: viewModel.currentTabId)
        }
    }

    @ViewBuilder
    private func groupedTabs(
        _ group: TabGroup,
        tabs: [Tab],
        tabWidths: [UUID: CGFloat],
        plateWidths: [UUID: CGFloat],
        narrowingProgress: CGFloat,
        accordionPresentations: [UUID: ToolbarAccordionTabPresentation],
        onFoldedTabTap: @escaping (UUID, ToolbarAccordionTabClickDisposition) -> Void
    ) -> some View {
        let isMoving = interaction.isMovingGroup(group.id)
        let content = HStack(spacing: 0) {
            groupHeader(group, tabCount: tabs.count)
                .background {
                    GeometryReader { proxy in
                        Color.clear.preference(
                            key: ToolbarTabGroupHeaderFramePreferenceKey.self,
                            value: [
                                group.id: proxy.frame(
                                    in: .named(ToolbarTabStripCoordinateSpace.name)
                                )
                            ]
                        )
                    }
                }

            if !group.isCollapsed {
                HStack(spacing: 0) {
                    ForEach(tabs) { tab in
                        renderedTab(
                            tab,
                            width: tabWidths[tab.id] ?? preferredTabWidth(for: tab),
                            plateWidth: plateWidths[tab.id]
                                ?? tabWidths[tab.id]
                                ?? preferredTabWidth(for: tab),
                            narrowingProgress: tab.id == viewModel.currentTabId
                                ? narrowingProgress
                                : 0,
                            accordionPresentation: accordionPresentations[tab.id] ?? .identity,
                            onFoldedTabTap: onFoldedTabTap
                        )
                    }
                }
            }
        }
        .frame(height: 32)
        .background {
            groupSurface(for: group, isMoving: false)
        }
        .background {
            GeometryReader { proxy in
                Color.clear.preference(
                    key: ToolbarTabGroupFramePreferenceKey.self,
                    value: [
                        group.id: proxy.frame(in: .named(ToolbarTabStripCoordinateSpace.name))
                    ]
                )
            }
        }
        .overlay {
            // A collapsed group is header-only; the header chip carries the
            // identity, so it draws no border.
            if !group.isCollapsed {
                groupBorderOutline(for: group)
            }
        }
        .opacity(isMoving ? 0 : 1)
        .transition(.identity)
        .transaction { transaction in
            transaction.animation = nil
        }

        content
    }

    /// Static groups keep the toolbar's translucent tint. While the group is
    /// moving, Chrome treats the header and every member Tab as one foreground
    /// surface, so the same tint is composited over an opaque toolbar-colored
    /// plate. Nothing underneath the dragged group can bleed through.
    private func groupSurface(for group: TabGroup, isMoving: Bool) -> some View {
        let shape = groupShape(for: group)

        return ZStack {
            // Keep both layers in one non-animated surface. This matches the
            // moving Tab plate and prevents a transient opacity interpolation
            // when the group first leaves its layout slot. The drag plate
            // stays edge to edge so nothing underneath can bleed through.
            if isMoving {
                shape.fill(AppColors.windowChromeDragPlateColor)
            }
            // The wash spans the group area edge to edge — the border is
            // stroked outside it, so header, background and border each show
            // the same single layer of tint.
            shape.fill(group.color.swiftUIColor.opacity(groupTintOpacity))
        }
        // At rest the wash stops where the border starts on both sides, so the
        // gap to the neighboring Tab matches every other Tab seam. While the
        // group is moving the plate keeps its full width so nothing underneath
        // can show through the seam.
        .padding(.horizontal, isMoving ? 0 : groupBorderInset(for: group))
        .transaction { transaction in
            transaction.animation = nil
        }
    }

    private func groupHeader(_ group: TabGroup, tabCount: Int) -> some View {
        let trailingSeparation = group.isCollapsed
            ? 0 : CompactToolbarLayout.tabSeparationWidth
        // Custom names show at most 10 characters; the rest is elided.
        let displayName = groupDisplayName(group)

        return HStack(spacing: 3) {
            Button {
                exitEditingMode()
                withAnimation(ToolbarTabMotion.slide) {
                    viewModel.toggleGroupCollapsed(groupId: group.id)
                }
            } label: {
                Image(systemName: group.isCollapsed ? "chevron.right" : "chevron.down")
                    .font(.system(size: 9, weight: .bold))
                    .frame(width: 16, height: 22)
            }
            .buttonStyle(.plain)
            .help(group.isCollapsed ? "Expand Group" : "Collapse Group")

            // Unnamed groups show no label at all — the chevron (and the
            // member count) identify the header. Renaming stays available
            // through the header context menu.
            if !group.name.isEmpty {
                Button {
                    exitEditingMode()
                    groupNameDraft = group.name
                    editingGroupID = group.id
                } label: {
                    HStack(spacing: 5) {
                        Text(displayName)
                            .font(.system(size: 12, weight: .semibold))
                            .lineLimit(1)

                        Text("\(tabCount)")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(.secondary)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.plain)
                .help("Edit Tab Group")
            } else {
                Text("\(tabCount)")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(.horizontal, 5)
        // Leading alignment pins the chevron in place whether the group is
        // expanded or collapsed.
        .frame(
            width: groupLabelWidth(group) - trailingSeparation,
            height: 30,
            alignment: .leading
        )
        // No chip fill of its own: the group wash already covers the header
        // area, and a second fill would composite into a darker patch.
        // The editor popover anchors to the whole header so it presents even
        // for unnamed groups, whose label button is not rendered.
        .popover(isPresented: groupEditorBinding(for: group), arrowEdge: .bottom) {
            groupEditor(group)
        }
        // The next Tab already contributes its leading half of the seam.
        // Reserve the same trailing half that every Tab surface contributes.
        .padding(.trailing, trailingSeparation)
        .contextMenu {
            Button("Edit Group…") {
                groupNameDraft = group.name
                editingGroupID = group.id
            }
            Button("New Tab in Group") { addNewTab(to: group) }
            Button(group.isCollapsed ? "Expand Group" : "Collapse Group") {
                viewModel.toggleGroupCollapsed(groupId: group.id)
            }
            Divider()
            Button("Ungroup") { viewModel.deleteGroup(groupId: group.id) }
            Button("Close Group", role: .destructive) {
                viewModel.closeGroup(groupId: group.id, historyVM: historyVM)
            }
        }
        .accessibilityLabel(
            group.name.isEmpty ? "\(tabCount) tabs" : "\(group.name), \(tabCount) tabs"
        )
    }

    private func groupEditorBinding(for group: TabGroup) -> Binding<Bool> {
        Binding(
            get: { editingGroupID == group.id },
            set: { isPresented in
                if !isPresented, editingGroupID == group.id {
                    commitGroupName(group)
                    editingGroupID = nil
                }
            }
        )
    }

    private func groupEditor(_ group: TabGroup) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            TextField("Group name", text: $groupNameDraft)
                .textFieldStyle(.roundedBorder)
                .frame(width: 224)
                .onSubmit {
                    commitGroupName(group)
                    editingGroupID = nil
                }

            HStack(spacing: 7) {
                ForEach(TabGroupColor.allCases, id: \.self) { color in
                    Button {
                        viewModel.updateGroup(groupId: group.id, color: color)
                    } label: {
                        Circle()
                            .fill(color.swiftUIColor)
                            .frame(width: 18, height: 18)
                            .overlay {
                                Circle()
                                    .strokeBorder(Color.primary, lineWidth: group.color == color ? 2 : 0)
                                    .padding(-3)
                            }
                    }
                    .buttonStyle(.plain)
                    .help(color.displayName)
                }
            }

            Divider()

            groupEditorButton("plus.rectangle", title: "New Tab in Group") {
                commitGroupName(group)
                addNewTab(to: group)
            }
            groupEditorButton("rectangle.badge.minus", title: "Ungroup") {
                editingGroupID = nil
                viewModel.deleteGroup(groupId: group.id)
            }
            groupEditorButton("xmark.rectangle", title: "Close Group", role: .destructive) {
                editingGroupID = nil
                viewModel.closeGroup(groupId: group.id, historyVM: historyVM)
            }
        }
        .padding(16)
    }

    private func groupEditorButton(
        _ symbol: String,
        title: String,
        role: ButtonRole? = nil,
        action: @escaping () -> Void
    ) -> some View {
        Button(role: role, action: action) {
            Label(title, systemImage: symbol)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .buttonStyle(.plain)
    }

    private func commitGroupName(_ group: TabGroup) {
        let name = groupNameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        if name != group.name {
            viewModel.updateGroup(groupId: group.id, name: name)
        }
    }

    private func addNewTab(to group: TabGroup) {
        let newTab = viewModel.addNewTab()
        viewModel.addTabToGroup(tabId: newTab.id, groupId: group.id)
        viewModel.updateGroup(groupId: group.id, isCollapsed: false)
    }

    /// Maps the narrowing progress onto the content swap.
    ///
    /// The plate narrows first; its bar only starts fading into the compact
    /// layout once the narrowing is under way, and completes at full width.
    /// Raise `contentSwapStart` to hold the active bar longer.
    private static func contentTransitionProgress(_ narrowing: CGFloat) -> CGFloat {
        let contentSwapStart: CGFloat = 0.28
        guard narrowing > contentSwapStart else { return 0 }
        return min(1, (narrowing - contentSwapStart) / (1 - contentSwapStart))
    }

    @ViewBuilder
    private func tabLabel(
        _ tab: Tab,
        accordionPresentation: ToolbarAccordionTabPresentation = .identity,
        showsGlassReflection: Bool = true,
        narrowingProgress: CGFloat = 0
    ) -> some View {
        if accordionPresentation.isObscured, tab.id != viewModel.currentTabId {
            // Only the lower, actually obscured Tab loses its editing
            // affordances. The incoming Tab above it remains fully usable.
            // The active Tab is exempt: folding at a scroll edge must never
            // swap its presentation, so its style stays identical while the
            // strip scrolls.
            inactiveTab(tab, accordionPresentation: accordionPresentation)
                .transition(.identity)
        } else {
            switch interactionState(for: tab) {
            case .inactive:
                inactiveTab(tab, accordionPresentation: accordionPresentation)
                    .transition(.identity)
            case .active:
                if narrowingProgress > 0 {
                    // A Tab that is being pushed at an edge narrows its own
                    // width; its content follows by reading as a normal Tab once
                    // it is narrow, rather than showing a sliced active bar.
                    // The swap trails the width change a little.
                    let contentProgress = Self.contentTransitionProgress(narrowingProgress)
                    ZStack {
                        activeTab(tab, showsGlassReflection: showsGlassReflection)
                            .opacity(1 - contentProgress)
                        inactiveTab(tab, accordionPresentation: accordionPresentation)
                            .opacity(contentProgress)
                    }
                    .transition(.identity)
                } else {
                    activeTab(tab, showsGlassReflection: showsGlassReflection)
                        .transition(.identity)
                }
            case .addressEditing:
                addressEditingTab(tab)
                    .transition(.identity)
            case .draggingInactive:
                inactiveTab(tab, accordionPresentation: accordionPresentation)
                    .transition(.identity)
            case .draggingActive:
                activeTab(tab, showsGlassReflection: showsGlassReflection)
                    .transition(.identity)
            }
        }
    }

    private func inactiveTab(
        _ tab: Tab,
        accordionPresentation: ToolbarAccordionTabPresentation
    ) -> some View {
        HStack(spacing: 7) {
            tabIdentityIcon(for: tab, expanded: false)

            Text(tab.title.isEmpty ? "New Tab" : tab.title)
                .font(.system(size: 12.5))
                .lineLimit(1)
                .truncationMode(.tail)
                .opacity(accordionPresentation.titleOpacity)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, 10)
        .frame(height: 32)
        .background {
            tabSurface(for: tab, isActive: false)
        }
        .contentShape(tabShape(for: tab))
        .onTapGesture {
            exitEditingMode()
            viewModel.switchToTab(id: tab.id)
        }
        .contextMenu { tabContextMenu(for: tab) }
        .accessibilityLabel(tab.title.isEmpty ? "New Tab" : tab.title)
    }

    private func activeTab(_ tab: Tab, showsGlassReflection: Bool = true) -> some View {
        HStack(spacing: 3) {
            tabToolbarButton("chevron.left", help: "Back", disabled: !viewModel.canGoBack) {
                viewModel.goBack()
            }
            .fixedSize()
            tabToolbarButton("chevron.right", help: "Forward", disabled: !viewModel.canGoForward) {
                viewModel.goForward()
            }
            .fixedSize()

            Rectangle()
                .fill(Color.primary.opacity(AppColors.usesDarkAppearance ? 0.24 : 0.16))
                .frame(width: 1, height: 18)
                // The chevron has more optical whitespace than the favicon.
                // Shift the divider within the same 5pt allocation so both
                // visible glyphs, rather than their frames, feel equidistant.
                .padding(.leading, 0)
                .padding(.trailing, 4)
                .allowsHitTesting(false)

            activeAddressRegion(for: tab)
        }
        .padding(.horizontal, 6)
        .frame(height: 32)
        .background {
            tabSurface(
                for: tab,
                isActive: true,
                showsGlassReflection: showsGlassReflection
            )
        }
        .contentShape(tabShape(for: tab))
        .onHover { isInside in
            hoveredTabID = isInside ? tab.id : nil
        }
        .contextMenu { tabContextMenu(for: tab) }
        .accessibilityLabel(tab.title.isEmpty ? "New Tab" : tab.title)
        .accessibilityAddTraits(.isSelected)
    }

    /// The plate is inset only horizontally inside its zero-spacing slot. Two
    /// touching 1.5pt side insets expose a 3pt live-Header separator, while the
    /// top and bottom remain visually continuous with the Tab surface.
    private func tabSurface(
        for tab: Tab,
        isActive: Bool,
        isEditing: Bool = false,
        showsGlassReflection: Bool = true
    ) -> some View {
        let shape = tabShape(for: tab)

        return ZStack {
            shape.fill(
                isActive
                    ? AppColors.windowChromeActiveTabPlateColor
                    : AppColors.windowChromeTabPlateColor
            )
            if isActive && showsGlassReflection {
                // Glass edge reflection: a specular gradient tracing the plate
                // border — bright along the top edge, fading toward the bottom,
                // the way light catches the rim of a glass surface.
                shape.stroke(
                    LinearGradient(
                        stops: [
                            .init(color: .white.opacity(AppColors.activeTabEdgeReflectionTopOpacity), location: 0),
                            .init(color: .white.opacity(AppColors.activeTabEdgeReflectionMidOpacity), location: 0.4),
                            .init(color: .white.opacity(AppColors.activeTabEdgeReflectionBottomOpacity), location: 1),
                        ],
                        startPoint: .top,
                        endPoint: .bottom
                    ),
                    lineWidth: 1
                )
                .allowsHitTesting(false)
            }
            if isEditing {
                shape.fill(AppColors.addressEditingSurfaceColor)
            }
        }
        .padding(.horizontal, CompactToolbarLayout.tabSeparationWidth)
        // Reordering still animates the Tab's geometry, but never its surface.
        .transaction { transaction in
            transaction.animation = nil
        }
    }

    /// A moving or accordion-cover Tab cannot leave its seam transparent: the
    /// lower Tab would show through. Paint the approximation only for that
    /// short layered state; ordinary seams always expose the real Header.
    private func layeredTabBoundary(
        for tab: Tab,
        edge: ToolbarAccordionEdge?,
        isVisible: Bool
    ) -> some View {
        let isFocusedAddressTab = tab.id == viewModel.currentTabId
            && interaction.isAddressEditing
            && addressPresentationPhase.showsFocusAffordances

        // Half the stroke falls outside the path, so offsetting the path by half
        // the line width puts the boundary's inner edge exactly on the Tab's own
        // edge. The Tab then reads as having grown the outline, instead of being
        // painted over by it — strokeBorder drew the whole line inside, which ate
        // that much of the Tab's own surface.
        let boundaryWidth = CompactToolbarLayout.tabSeparationWidth
        return tabShape(for: tab)
            .inset(by: -boundaryWidth / 2)
            .stroke(
                Color(nsColor: windowChrome.style.layeredTabSeparationColor),
                lineWidth: boundaryWidth
            )
            // The stroke reaches half a line width past the path, and a mask only
            // covers the masked view's own bounds — so the mask is what needs the
            // room, not the shape. Widening the shape instead re-fits its path and
            // pushes the boundary out of the cap altogether.
            .mask {
                layeredTabBoundaryMask(edge: edge)
                    .padding(-boundaryWidth)
            }
            .opacity(isVisible && !isFocusedAddressTab ? 1 : 0)
            .allowsHitTesting(false)
    }

    /// An accordion cover only needs to occlude the lower surface at the one
    /// edge that is actually overlapping. Fading the short cap prevents that
    /// transient protection from reading as a special outline around the Tab.
    @ViewBuilder
    private func layeredTabBoundaryMask(edge: ToolbarAccordionEdge?) -> some View {
        switch edge {
        case .leading:
            HStack(spacing: 0) {
                LinearGradient(
                    colors: [.black, .black, .clear],
                    startPoint: .leading,
                    endPoint: .trailing
                )
                .frame(width: CompactToolbarLayout.layeredBoundaryCapWidth)
                Spacer(minLength: 0)
            }
        case .trailing:
            HStack(spacing: 0) {
                Spacer(minLength: 0)
                LinearGradient(
                    colors: [.clear, .black, .black],
                    startPoint: .leading,
                    endPoint: .trailing
                )
                .frame(width: CompactToolbarLayout.layeredBoundaryCapWidth)
            }
        case nil:
            Color.black
        }
    }

    /// Only the nearest folded Tab owns visible content. Tabs accumulated
    /// behind it contribute one side contour apiece: one-point spacing through
    /// five layers, then uniform subpixel compression inside the same 5pt span.
    @ViewBuilder
    private func edgeStackIndicator(
        for tab: Tab,
        presentation: ToolbarAccordionTabPresentation
    ) -> some View {
        if let edge = presentation.edge, presentation.stackDepth > 0,
           tab.id != viewModel.currentTabId {
            let offsets = toolbarAccordionStackOffsets(
                stackDepth: presentation.stackDepth
            )
            let shape = tabShape(for: tab)
            // The chrome itself now paints `layeredTabSeparationColor` opaque,
            // so the contour uses the identical colour and blends into the
            // background exactly.
            let color = Color(nsColor: windowChrome.style.layeredTabSeparationColor)

            Canvas { context, size in
                for offset in offsets {
                    var rect = CGRect(origin: .zero, size: size)
                    rect.origin.x += edge == .leading ? offset : -offset
                    context.stroke(
                        shape.path(in: rect),
                        with: .color(color),
                        lineWidth: 1
                    )
                }
            }
            .mask { layeredTabBoundaryMask(edge: edge) }
            .allowsHitTesting(false)
        }
    }

    /// The ring extends beyond the Tab and overlaps its edge, so the colored
    /// contour stays continuous above a group's translucent background.
    private func addressFocusRing(for tab: Tab, isVisible: Bool) -> some View {
        let showsFocusRing = isVisible
            && tab.id == viewModel.currentTabId
            && interaction.isAddressEditing
            && addressPresentationPhase.showsFocusAffordances
        let surfaceShape = tabShape(for: tab)

        return ZStack {
            surfaceShape
                .inset(by: -2.5)
                .strokeBorder(
                    AppColors.softenedAddressFocusAccentColor.opacity(0.88),
                    lineWidth: 4
                )
                .shadow(
                    color: AppColors.softenedAddressFocusAccentColor.opacity(0.12),
                    radius: 2
                )

            surfaceShape
                .inset(by: 1.5)
                .strokeBorder(
                    AppColors.addressFocusInnerHighlightColor,
                    lineWidth: 0.5
                )
        }
        .padding(.horizontal, CompactToolbarLayout.tabSeparationWidth)
        .opacity(showsFocusRing ? 1 : 0)
        .allowsHitTesting(false)
    }

    private func addressEditingTab(_ tab: Tab) -> some View {
        let editingTabID = tab.id
        let editingSessionID = addressEditingSessionID
        return ZStack {
            if addressPresentationPhase.showsContents {
                HStack(spacing: 7) {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(.secondary)
                        .frame(width: 15)

                    ZStack(alignment: .leading) {
                        if addressText.isEmpty && !hasInputActivity && !isAddressComposing {
                            Text("Search or enter website name")
                                .font(.system(size: 13))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .truncationMode(.tail)
                                .allowsHitTesting(false)
                        }

                        SelfDrawnAddressInputField(
                            tabID: editingTabID,
                            text: $addressText,
                            requestsFirstResponder: addressPresentationPhase.showsFocusAffordances,
                            onSubmit: submitAddress,
                            onBlur: {
                                handleAddressFieldBlur(
                                    for: editingTabID,
                                    sessionID: editingSessionID
                                )
                            },
                            onInputActivity: { hasInputActivity = true },
                            isComposing: $isAddressComposing
                        )
                    }
                    .frame(maxWidth: .infinity)
                }
                .padding(.horizontal, 10)
                .transition(.identity)
            }
        }
        .frame(maxWidth: .infinity, minHeight: 32, maxHeight: 32)
        .background {
            tabSurface(for: tab, isActive: true, isEditing: true)
        }
        .contentShape(tabShape(for: tab))
        .accessibilityLabel("Address for \(tab.title.isEmpty ? "New Tab" : tab.title)")
        .accessibilityAddTraits(.isSelected)
    }

    @ViewBuilder
    private func tabContextMenu(for tab: Tab) -> some View {
        if tab.groupId != nil {
            Button("Remove from Group") {
                viewModel.removeTabFromGroup(tabId: tab.id)
            }
        }

        Button("Add to New Group") {
            let group = viewModel.createGroup(name: "", color: .blue)
            viewModel.addTabToGroup(tabId: tab.id, groupId: group.id)
            DispatchQueue.main.async {
                groupNameDraft = ""
                editingGroupID = group.id
            }
        }

        if !viewModel.tabGroups.filter({ $0.id != tab.groupId }).isEmpty {
            Menu(tab.groupId == nil ? "Add to Group" : "Move to Group") {
                ForEach(viewModel.tabGroups.filter { $0.id != tab.groupId }) { group in
                    Button(group.name.isEmpty ? "Tab Group" : group.name) {
                        viewModel.addTabToGroup(tabId: tab.id, groupId: group.id)
                        viewModel.updateGroup(groupId: group.id, isCollapsed: false)
                    }
                }
            }
        }

        Divider()
        Button("Close Tab") { viewModel.closeTab(id: tab.id) }
        Button("Close Other Tabs") {
            let otherIDs = viewModel.tabs.map(\.id).filter { $0 != tab.id }
            viewModel.switchToTab(id: tab.id)
            otherIDs.forEach { viewModel.closeTab(id: $0) }
        }
    }

    private func tabFallbackIcon(for tab: Tab) -> String {
        if let appIcon = tab.appIcon { return appIcon }
        if let systemType = tab.systemTabType { return systemType.icon }
        if case .web = tab.contentType { return "globe" }
        return "doc.text"
    }

    private func tabIdentityIcon(for tab: Tab, expanded: Bool) -> some View {
        let isCurrent = viewModel.currentTabId == tab.id
        return TabIdentityIcon(
            tab: tab,
            isCurrent: isCurrent,
            isExpanded: expanded,
            isLoading: viewModel.isCurrentTabLoading && isCurrent,
            fallbackSymbol: tabFallbackIcon(for: tab),
            securityState: tab.securityBadgeState(assurance: bindings.badges[tab.id])
        )
    }

    // MARK: - Address Bar

    private func activeAddressRegion(for tab: Tab) -> some View {
        HStack(spacing: 7) {
            Group {
                if viewModel.canOpenDiscovery(for: tab) {
                    Button { viewModel.openDiscovery(for: tab.id) } label: {
                        tabIdentityIcon(for: tab, expanded: true)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Open ACTR Discovery")
                } else {
                    tabIdentityIcon(for: tab, expanded: true)
                }
            }
            .onHover { inside in
                if inside { hoveredBadgeTabID = tab.id }
                else if hoveredBadgeTabID == tab.id { hoveredBadgeTabID = nil }
            }

            TabAddressField(
                addressText: addressText,
                actions: showsAddressActions(for: tab) ? addressActions(for: tab) : nil,
                edit: { enterEditingMode() }
            )
        }
        .frame(maxWidth: .infinity)
        .contentShape(Rectangle())
    }

    private func addressActions(for tab: Tab) -> TabAddressActions {
        TabAddressActions(
            isBookmarked: isBookmarked,
            canBookmark: viewModel.bookmarkableTab != nil,
            reload: { viewModel.reloadCurrentTab() },
            bookmark: toggleBookmark,
            share: tab.url.map { url in
                { addressPanelPresentation.showSharePicker(for: url, anchoredTo: tab.id) }
            },
            close: { viewModel.closeTab(id: tab.id) }
        )
    }

    private func showsAddressActions(for tab: Tab) -> Bool {
        CompactToolbarLayout.showsAddressActions(
            tabHovered: hoveredTabID == tab.id,
            badgeHovered: hoveredBadgeTabID == tab.id,
            panelOpen: addressPanelPresentation.isPresentingPanel(anchoredTo: tab.id)
        )
    }

    // MARK: - Address Bar Helpers

    private func displayText(for tab: Tab?) -> String {
        guard let tab = tab else { return "" }
        if let systemType = tab.systemTabType {
            if systemType == .startPage { return "" }
            return (tab.url ?? systemType.aboutURL).absoluteString
        }
        if case .web = tab.contentType, let url = tab.url {
            let host = url.host ?? url.absoluteString
            return host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
        }
        return tab.title
    }

    private func editingText(for tab: Tab?) -> String {
        guard let tab = tab else { return "" }
        if let draft = addressDrafts[tab.id], !draft.isEmpty {
            return draft
        }
        if let systemType = tab.systemTabType {
            if systemType == .startPage { return "" }
            return (tab.url ?? systemType.aboutURL).absoluteString
        }
        if let url = tab.url {
            return url.absoluteString
        }
        return displayText(for: tab)
    }

    private func consumePendingAddressBarFocusRequest() {
        guard viewModel.shouldAutoFocusAddressBar else { return }
        let presentation = viewModel.addressBarFocusPresentation
        viewModel.shouldAutoFocusAddressBar = false
        focusAddressBar(presentation: presentation)
    }

    private func enterEditingMode(
        presentationPhase: AddressEditingPresentationPhase = .focused
    ) {
        guard let currentTabID = viewModel.currentTabId else { return }

        if interaction.isAddressEditing,
           let outgoingTabID = interaction.interactionTabID,
           outgoingTabID != currentTabID {
            saveAddressDraftIfNeeded(for: outgoingTabID)
        }

        // Ensure stale address-editing ownership from a previous Tab is
        // released even if SwiftUI evaluates the focus request before
        // `.onChange(of: viewModel.currentTabId)`.
        interaction.activeTabChanged(to: currentTabID)

        if interaction.isAddressEditing,
           interaction.interactionTabID == currentTabID {
            addressEditingSessionID &+= 1
            addressPresentationPhase = presentationPhase
            hasInputActivity = false
            isAddressComposing = false
            addressText = editingText(for: viewModel.currentTab)
            return
        }

        guard interaction.beginAddressEditing(
                  tabID: currentTabID,
                  activeTabID: currentTabID
              ) else { return }
        addressEditingSessionID &+= 1
        addressPresentationPhase = presentationPhase
        hasInputActivity = false
        isAddressComposing = false
        addressText = editingText(for: viewModel.currentTab)
    }

    private func focusAddressBar(
        presentation: BrowserViewModel.AddressBarFocusPresentation
    ) {
        addressPresentationTask?.cancel()

        switch presentation {
        case .immediate:
            enterEditingMode()
        case .afterTabStripSettles:
            guard let requestedTabID = viewModel.currentTabId else { return }

            // Stage 1: reserve the complete active-Tab surface, but allow only
            // its background to participate in compression and scrolling.
            enterEditingMode(presentationPhase: .backgroundOnly)
            guard interaction.isAddressEditing,
                  interaction.interactionTabID == requestedTabID else { return }
            let sessionID = addressEditingSessionID
            addressPresentationTask = Task { @MainActor in
                try? await Task.sleep(
                    nanoseconds: ToolbarTabMotion.addressContentsDelayNanoseconds
                )
                guard !Task.isCancelled,
                      addressEditingSessionID == sessionID,
                      viewModel.currentTabId == requestedTabID,
                      interaction.isAddressEditing else { return }

                // Stage 2: mount the complete editor contents without asking
                // AppKit for first responder, so neither ring nor caret leaks
                // into the content reveal.
                addressPresentationPhase = .contents

                try? await Task.sleep(
                    nanoseconds: ToolbarTabMotion.addressFocusDelayNanoseconds
                )
                guard !Task.isCancelled,
                      addressEditingSessionID == sessionID,
                      viewModel.currentTabId == requestedTabID,
                      interaction.isAddressEditing else { return }

                // When rapid `+` clicks overflow the strip, wait briefly for
                // the scroll reveal to unfold the new trailing Tab before
                // exposing focus affordances (otherwise the obscured-focus
                // guard immediately dismisses editing mid-scroll).
                var settleAttempts = 0
                while isCurrentTabObscured, settleAttempts < 12 {
                    settleAttempts += 1
                    try? await Task.sleep(nanoseconds: 25_000_000)
                    guard !Task.isCancelled,
                          addressEditingSessionID == sessionID,
                          viewModel.currentTabId == requestedTabID,
                          interaction.isAddressEditing else { return }
                }

                // Stage 3: the existing NSTextField takes first responder in
                // the same update that exposes the complete focus ring.
                addressPresentationPhase = .focused
            }
        }
    }

    private func saveAddressDraftIfNeeded(for tabID: UUID) {
        let committedURL = viewModel.tabs.first(where: { $0.id == tabID })?.url?.absoluteString ?? ""
        let trimmed = addressText.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty && addressText != committedURL {
            addressDrafts[tabID] = addressText
        } else {
            addressDrafts.removeValue(forKey: tabID)
        }
    }

    private func handleAddressFieldBlur(for tabID: UUID, sessionID: UInt64) {
        guard sessionID == addressEditingSessionID,
              interaction.isAddressEditing,
              interaction.interactionTabID == tabID,
              viewModel.currentTabId == tabID else {
            return
        }
        exitEditingMode()
    }

    private func exitEditingMode(commit: Bool = false) {
        let wasEditing = interaction.isAddressEditing
        let editingTabID = interaction.interactionTabID ?? viewModel.currentTabId
        if wasEditing, let editingTabID {
            if commit {
                addressDrafts.removeValue(forKey: editingTabID)
            } else {
                saveAddressDraftIfNeeded(for: editingTabID)
            }
        }
        addressPresentationTask?.cancel()
        addressEditingSessionID &+= 1
        addressPresentationPhase = .backgroundOnly
        interaction.endAddressEditing(activeTabID: viewModel.currentTabId)
        hasInputActivity = false
        isAddressComposing = false
        updateDisplayText()
    }

    private func submitAddress() {
        let input = addressText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !input.isEmpty else { return }
        viewModel.navigateCurrentTab(to: input, fromAddressBar: true)
        exitEditingMode(commit: true)
    }

    private func updateDisplayText() {
        guard !interaction.isAddressEditing else { return }
        if let tabID = viewModel.currentTabId, let draft = addressDrafts[tabID], !draft.isEmpty {
            addressText = draft
        } else {
            addressText = displayText(for: viewModel.currentTab)
        }
    }

    // MARK: - Actions

    private var isBookmarked: Bool {
        guard let url = viewModel.currentTab?.url else { return false }
        return bookmarkVM.bookmarks.contains(where: { $0.appURL == url })
    }

    private func toggleOverview() {
        // Scoped to this window's view model; every workspace subscribes to
        // this notification and only the sender's window may toggle.
        NotificationCenter.default.post(name: .toggleFocusOverviewRequested, object: viewModel)
    }

    private func toggleBookmark() {
        guard let tab = viewModel.bookmarkableTab else { return }

        if isBookmarked {
            if let url = tab.url,
               let bookmark = bookmarkVM.bookmarks.first(where: { $0.appURL == url }) {
                bookmarkVM.removeBookmark(id: bookmark.id)
            }
        } else {
            bookmarkVM.addBookmark(from: tab)
        }
    }

    // MARK: - Buttons

    @ViewBuilder
    private func headerButton(for action: CompactToolbarAction) -> some View {
        switch action {
        case .newTab: newTabButton
        case .history: systemTabButton(.history)
        case .bookmarks: systemTabButton(.bookmarks)
        case .overview: overviewButton
        }
    }

    private func systemTabButton(_ type: SystemTabType) -> some View {
        toolbarButton(type.icon, help: type.title) {
            exitEditingMode()
            viewModel.openSystemTab(type)
        }
    }

    private var newTabButton: some View {
        toolbarButton("plus", help: "New Tab") {
            exitEditingMode()
            _ = viewModel.addNewTab()
        }
    }

    private var overviewButton: some View {
        toolbarButton("square.on.square", help: "Tab Overview") {
            exitEditingMode()
            toggleOverview()
        }
    }

    private func tabToolbarButton(
        _ symbol: String,
        help: String,
        disabled: Bool = false,
        action: @escaping () -> Void
    ) -> some View {
        HoverIconButton(
            symbol: symbol,
            help: help,
            disabled: disabled,
            action: action
        )
    }

    private func toolbarButton(
        _ symbol: String,
        help: String,
        disabled: Bool = false,
        action: @escaping () -> Void
    ) -> some View {
        HoverIconButton(
            symbol: symbol,
            help: help,
            metrics: .header,
            disabled: disabled,
            action: action
        )
    }
}

enum HoverIconButtonMetrics {
    case tabEmbedded
    case header

    var glyphSize: CGFloat {
        switch self {
        case .tabEmbedded: return 12
        case .header: return 16
        }
    }

    var controlSize: CGFloat {
        switch self {
        case .tabEmbedded: return 24
        case .header: return CompactToolbarLayout.buttonSize
        }
    }
}

/// Shared line-only hover treatment for Header and Tab actions. Metrics are
/// selected by semantic role so adjacent controls cannot drift in size.
struct HoverIconButton: View {
    let symbol: String
    let help: String
    var metrics: HoverIconButtonMetrics = .tabEmbedded
    var disabled = false
    let action: () -> Void

    @Environment(\.colorScheme) private var colorScheme
    @State private var isHovered = false

    var body: some View {
        let _ = colorScheme
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: metrics.glyphSize, weight: .medium))
                .frame(
                    minWidth: metrics == .tabEmbedded ? 0 : metrics.controlSize,
                    idealWidth: metrics.controlSize, maxWidth: metrics.controlSize,
                    minHeight: metrics.controlSize, maxHeight: metrics.controlSize
                )
                .foregroundStyle(
                    isHovered && !disabled
                        ? AppColors.tabSecondaryInteractiveHoverColor
                        : Color.secondary
                )
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .disabled(disabled)
        .opacity(disabled ? 0.35 : 1)
        .onHover { isInside in
            isHovered = isInside && !disabled
        }
        .help(help)
        .accessibilityLabel(help)
    }
}

/// One visual identity for a Tab across active and inactive Header states.
/// Web Tabs show their favicon; while loading, Chrome-style progress rotates
/// around the favicon instead of occupying the Tab's bottom border.
/// Transport-security badge drawn ahead of the current tab's icon. The artwork
/// uses the same four security colors as the tab ring.
private struct TabSecurityBadge: View {
    let state: TabSecurityState

    /// Decoded once from the vector source below; template rendering supplies
    /// the state tint, so the artwork stays a single black-on-alpha glyph.
    private static let glyph: NSImage? = {
        guard let data = tabSecurityBadgeSVG.data(using: .utf8),
              let image = NSImage(data: data) else { return nil }
        image.isTemplate = true
        return image
    }()

    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let _ = colorScheme
        Group {
            if let glyph = Self.glyph {
                Image(nsImage: glyph)
                    .renderingMode(.template)
                    .resizable()
                    .interpolation(.high)
                    .aspectRatio(contentMode: .fit)
            } else {
                // Keeps the badge meaningful if the vector source ever fails
                // to decode.
                Image(systemName: "checkmark.shield")
                    .font(.system(size: 12, weight: .medium))
            }
        }
        .frame(width: 14, height: 14)
        .foregroundStyle(AppColors.securityBadgeColor(for: state))
        .accessibilityLabel(title)
        .help(title)
    }

    private var title: String {
        switch state {
        case .trusted: "Secure connection"
        case .fair: "Secure connection with insecure content"
        case .warning: "Not secure: plain HTTP"
        case .danger: "Danger"
        case .unavailable: "Unavailable"
        case .unknown: "Connection security not determined yet"
        }
    }
}

/// Shield-with-check artwork, kept as the design's vector source (viewBox
/// 28.35) so the badge scales cleanly at any size.
private let tabSecurityBadgeSVG = """
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 28.35 28.35"><path d="M20.71,4.82c-.13.15-1.47,1.13-1.63,1.16-.33.06-1.01-.28-1.34-.42-.53-.24-1.1-.54-1.62-.81-.49-.26-1.44-.93-1.87-1.07-.13-.04-.25-.08-.39-.05-2.63,1.56-5.43,2.88-8.42,3.61l-.37.4c0,4.28.57,8.45,3.04,12.03,1.25,1.82,3.55,4.13,5.39,5.35.45.3.45.31.91.03,2.37-1.49,5.37-4.83,6.6-7.34.96-1.95,1.1-3.42,1.58-5.46.22-.92,1.54-1.92,2.13-2.67.22-.05.16.47.16.61-.29,7.21-3.72,12.64-9.51,16.71-1.04.73-1.17,1.08-2.34.32-2.93-1.9-6.15-5.19-7.75-8.3s-2.17-6.75-2.27-10.26c-.02-.61-.08-1.86.03-2.4.05-.25.28-.53.5-.65.59-.31,2.04-.51,2.78-.74,1.54-.48,3.2-1.21,4.62-1.97.81-.43,1.79-1.19,2.55-1.54.35-.16.67-.16,1.02,0,.52.25,1.21.81,1.75,1.12.65.37,1.39.75,2.07,1.07.81.38,1.68.66,2.45,1.07,0,.07-.03.14-.08.2Z"/><path d="M26.6,3.42c.07.05-.32.5-.38.56-1.29,1.37-2.77,2.61-4.05,4.02-3.15,3.47-4.95,6.58-7.02,10.62-.61,1.19-1.36,1.51-2.24.32-1.54-2.07-2.79-4.57-4.27-6.7-.11-.45.06-.76.5-.96.34-.16,1.49-.57,1.82-.55s.61.17.81.41c.68.81,1.19,2.1,1.87,2.87.08.09.18.23.32.17.58-.62,1.06-1.34,1.62-1.98,2.65-3.03,6.18-6.15,9.78-8.2.18-.1,1.13-.66,1.24-.59Z"/></svg>
"""

private extension TabSecurityState {
    var securitySymbol: String? {
        switch self {
        case .trusted: "✓"
        case .fair: "*"
        case .warning, .danger: "!"
        case .unavailable, .unknown: nil
        }
    }
}

struct TabIdentityIcon: View {
    let tab: Tab
    let isCurrent: Bool
    let isExpanded: Bool
    let isLoading: Bool
    let fallbackSymbol: String
    let securityState: TabSecurityState

    @State private var loadedFavicon: NSImage?
    @State private var badgeRevealed: Bool

    init(
        tab: Tab, isCurrent: Bool, isExpanded: Bool, isLoading: Bool,
        fallbackSymbol: String, securityState: TabSecurityState
    ) {
        self.tab = tab
        self.isCurrent = isCurrent
        self.isExpanded = isExpanded
        self.isLoading = isLoading
        self.fallbackSymbol = fallbackSymbol
        self.securityState = securityState
        _badgeRevealed = State(initialValue: securityState != .unknown)
    }

    private var badgeColor: Color {
        switch securityState {
        case .trusted: Color(red: 0x09 / 255.0, green: 0x60 / 255.0, blue: 0x3E / 255.0)
        case .fair: Color(red: 0x93 / 255.0, green: 0xD6 / 255.0, blue: 0x29 / 255.0)
        case .warning, .danger: Color(red: 0.85, green: 0.18, blue: 0.18)
        case .unavailable, .unknown: AppColors.securityBadgeColor(for: securityState)
        }
    }

    private var securityLabel: String {
        switch securityState {
        case .trusted: "Sealed"
        case .fair: "Accepted"
        case .warning: "Broken"
        case .danger: "Danger"
        case .unavailable: "Unavailable"
        case .unknown: "Unknown"
        }
    }

    private var securityAccessibilityDescription: String {
        guard case .web = tab.contentType else { return securityLabel }
        return switch securityState {
        case .trusted: "Secure connection"
        case .fair: "Secure connection with insecure content"
        case .warning: "Not secure: plain HTTP"
        case .unknown: "Connection security not determined yet"
        case .danger, .unavailable: securityLabel
        }
    }

    private var webURL: URL? {
        guard case .web(let url) = tab.contentType else { return nil }
        return url
    }

    private var favicon: NSImage? {
        if let loadedFavicon { return loadedFavicon }
        guard let webURL else { return nil }
        return FaviconCache.shared.getSync(for: webURL)
    }

    var body: some View {
        let hasResolvedSecurity = securityState != .unknown
        let showsBadge = tab.showsGuest && hasResolvedSecurity
        let exposesSecurity = isCurrent && showsBadge
        HStack(spacing: CompactToolbarLayout.badgeSpacing) {
            ZStack {
                if let favicon {
                    Image(nsImage: favicon)
                        .resizable()
                        .interpolation(.high)
                        .scaledToFill()
                        .frame(
                            width: isLoading ? 10 : 14,
                            height: isLoading ? 10 : 14
                        )
                        .clipShape(Circle())
                } else {
                    Image(systemName: fallbackSymbol)
                        .font(.system(size: isLoading ? 9 : 12, weight: .medium))
                        .foregroundStyle(.secondary)
                }

                if isLoading {
                    ChromeTabLoadingRing()
                }
            }
            .frame(width: 16, height: 16)

            if showsBadge && (isExpanded || securityState.securitySymbol != nil) {
                HStack(spacing: 2) {
                    if let symbol = securityState.securitySymbol {
                        Text(symbol)
                            .font(.system(
                                size: securityState == .fair ? 11 : 8.5,
                                weight: .semibold
                            ))
                            .offset(y: securityState == .fair ? 1.5 : 0)
                    }
                    if isExpanded {
                        Text(securityLabel)
                            .font(.system(size: 8.5, weight: .medium))
                    }
                }
                .foregroundStyle(
                    securityState == .trusted
                        ? Color.white
                        : (securityState == .fair ? badgeColor : badgeColor.opacity(0.85))
                )
                .padding(.horizontal, isExpanded ? 3.5 : 4)
                .frame(minWidth: isExpanded ? nil : CompactToolbarLayout.inactiveBadgeWidth, minHeight: 13, maxHeight: 13)
                .fixedSize(horizontal: true, vertical: false)
                .frame(width: badgeRevealed ? nil : 13, height: 13, alignment: .leading)
                .background(
                    Capsule()
                        .fill(
                            securityState == .trusted
                                ? badgeColor
                                : badgeColor.opacity(0.11)
                        )
                )
                .clipShape(Capsule())
                .transition(.opacity)
            }
        }
        .onAppear {
            badgeRevealed = hasResolvedSecurity
        }
        .onChange(of: securityState) { oldState, newState in
            if newState == .unknown {
                badgeRevealed = false
            } else if oldState == .unknown {
                badgeRevealed = false
                withAnimation(.spring(response: 0.28, dampingFraction: 0.82)) {
                    badgeRevealed = true
                }
            } else {
                badgeRevealed = true
            }
        }
        .task(id: webURL?.host) {
            guard let webURL else {
                loadedFavicon = nil
                return
            }
            loadedFavicon = await FaviconCache.shared.image(for: webURL)
        }
        .help(exposesSecurity ? securityAccessibilityDescription : "")
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Connection security")
        .accessibilityValue(securityAccessibilityDescription)
        .accessibilityHidden(!exposesSecurity)
    }
}

private struct ChromeTabLoadingRing: View {
    @State private var rotation = 0.0

    var body: some View {
        ZStack {
            Circle()
                .stroke(Color.secondary.opacity(0.22), lineWidth: 1.5)

            Circle()
                .trim(from: 0.08, to: 0.72)
                .stroke(
                    Color.accentColor,
                    style: StrokeStyle(lineWidth: 1.5, lineCap: .round)
                )
                .rotationEffect(.degrees(rotation))
        }
        .frame(width: 16, height: 16)
        .onAppear {
            withAnimation(.linear(duration: 0.72).repeatForever(autoreverses: false)) {
                rotation = 360
            }
        }
        .allowsHitTesting(false)
    }
}

// MARK: - Address Input Field (NSViewRepresentable)

private struct SelfDrawnAddressInputField: NSViewRepresentable {
    let tabID: UUID
    @Binding var text: String
    var requestsFirstResponder: Bool
    var onSubmit: () -> Void
    var onBlur: () -> Void
    var onInputActivity: (() -> Void)?
    /// Reports whether an input method is holding pre-edit text right now.
    @Binding var isComposing: Bool

    func makeNSView(context: Context) -> NSTextField {
        let textField = NSTextField()
        textField.setAccessibilityIdentifier("addressInputField-\(tabID.uuidString)")
        textField.font = .systemFont(ofSize: 13)
        textField.isBordered = false
        textField.drawsBackground = false
        textField.focusRingType = .none
        textField.delegate = context.coordinator
        textField.alignment = .left
        textField.lineBreakMode = .byTruncatingTail
        textField.maximumNumberOfLines = 1
        textField.cell?.isScrollable = true
        textField.cell?.wraps = false
        textField.usesSingleLineMode = true
        textField.isAutomaticTextCompletionEnabled = false
        textField.stringValue = text
        context.coordinator.textField = textField
        context.coordinator.parent = self

        if requestsFirstResponder {
            context.coordinator.requestFirstResponder(remainingDeferredAttempts: 30)
        }

        return textField
    }

    func updateNSView(_ nsView: NSTextField, context: Context) {
        nsView.setAccessibilityIdentifier("addressInputField-\(tabID.uuidString)")
        context.coordinator.parent = self
        if requestsFirstResponder {
            context.coordinator.requestFirstResponder(remainingDeferredAttempts: 30)
        } else {
            context.coordinator.resetFirstResponderRequest()
        }
    }

    static func dismantleNSView(_ nsView: NSTextField, coordinator: Coordinator) {
        coordinator.invalidate()
        nsView.delegate = nil
    }

    func makeCoordinator() -> Coordinator {
        Coordinator(self)
    }

    class Coordinator: NSObject, NSTextFieldDelegate {
        var parent: SelfDrawnAddressInputField
        weak var textField: NSTextField?
        private var firstResponderObservation: NSKeyValueObservation?
        private var didRequestFirstResponder = false
        private var isFocusRetryScheduled = false
        private var isActiveSession = true
        private var compositionObservers: [NSObjectProtocol] = []

        init(_ parent: SelfDrawnAddressInputField) {
            self.parent = parent
            super.init()
        }

        deinit {
            invalidate()
        }

        func invalidate() {
            isActiveSession = false
            isFocusRetryScheduled = false
            stopObservingFirstResponder()
            stopObservingComposition()
        }

        func resetFirstResponderRequest() {
            didRequestFirstResponder = false
            isFocusRetryScheduled = false
        }

        private func isCurrentFirstResponder(in window: NSWindow, textField: NSTextField) -> Bool {
            let firstResponder = window.firstResponder
            return firstResponder === textField
                || (firstResponder as? NSTextView)?.delegate === textField
        }

        private func scheduleDeferredFirstResponderAttempt(remaining: Int) {
            guard remaining > 0, !isFocusRetryScheduled else { return }
            isFocusRetryScheduled = true
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.isFocusRetryScheduled = false
                self.requestFirstResponder(remainingDeferredAttempts: remaining - 1)
            }
        }

        func requestFirstResponder(remainingDeferredAttempts: Int) {
            guard isActiveSession,
                  parent.requestsFirstResponder,
                  !didRequestFirstResponder,
                  let textField else { return }

            // SwiftUI mounts NSViews into ScrollView/HStack subtrees during layout,
            // which can trail behind state updates across multiple runloop turns
            // during rapid tab creation. Retry until attached and focused.
            guard let window = textField.window else {
                scheduleDeferredFirstResponderAttempt(remaining: remainingDeferredAttempts)
                return
            }

            if isCurrentFirstResponder(in: window, textField: textField) {
                didRequestFirstResponder = true
                textField.currentEditor()?.selectAll(nil)
                startObservingFirstResponder()
                return
            }

            window.makeFirstResponder(textField)
            if isCurrentFirstResponder(in: window, textField: textField) {
                didRequestFirstResponder = true
                textField.currentEditor()?.selectAll(nil)
                startObservingFirstResponder()
            } else {
                scheduleDeferredFirstResponderAttempt(remaining: remainingDeferredAttempts)
            }
        }

        func startObservingFirstResponder() {
            guard isActiveSession,
                  firstResponderObservation == nil,
                  let window = textField?.window else { return }
            firstResponderObservation = window.observe(\.firstResponder, options: [.new]) { [weak self] _, _ in
                self?.checkFirstResponder()
            }
        }

        func stopObservingFirstResponder() {
            firstResponderObservation?.invalidate()
            firstResponderObservation = nil
        }

        private func checkFirstResponder() {
            guard isActiveSession,
                  let textField = textField,
                  let window = textField.window else { return }

            if !isCurrentFirstResponder(in: window, textField: textField) {
                DispatchQueue.main.async { [weak self] in
                    guard let self, self.isActiveSession else { return }
                    self.parent.onBlur()
                }
            }
        }

        func controlTextDidEndEditing(_ obj: Notification) {
            stopObservingFirstResponder()
            stopObservingComposition()
            guard isActiveSession else { return }
            reportComposition(false)
            parent.onBlur()
        }

        func controlTextDidBeginEditing(_ obj: Notification) {
            startObservingFirstResponder()
            observeComposition()
        }

        func controlTextDidChange(_ obj: Notification) {
            guard let tf = obj.object as? NSTextField else { return }
            parent.text = tf.stringValue
            parent.onInputActivity?()
            reportComposition()
        }

        /// Pre-edit text from an input method lives only in the field editor
        /// until the user commits a candidate. It never reaches `parent.text`,
        /// so the placeholder — which is driven by that binding — used to sit
        /// underneath the composing characters. Watch the editor itself instead.
        private func observeComposition() {
            guard compositionObservers.isEmpty,
                  let editor = textField?.currentEditor() as? NSTextView else { return }
            let center = NotificationCenter.default
            compositionObservers = [
                center.addObserver(
                    forName: NSText.didChangeNotification,
                    object: editor,
                    queue: .main
                ) { [weak self] _ in self?.reportComposition() },
                center.addObserver(
                    forName: NSTextView.didChangeSelectionNotification,
                    object: editor,
                    queue: .main
                ) { [weak self] _ in self?.reportComposition() }
            ]
        }

        private func stopObservingComposition() {
            compositionObservers.forEach(NotificationCenter.default.removeObserver)
            compositionObservers.removeAll()
        }

        private func reportComposition(_ composing: Bool? = nil) {
            let isComposing = composing
                ?? ((textField?.currentEditor() as? NSTextView)?.hasMarkedText() ?? false)
            if parent.isComposing != isComposing {
                parent.isComposing = isComposing
            }
        }

        func control(_ control: NSControl, textView: NSTextView, doCommandBy commandSelector: Selector) -> Bool {
            if commandSelector == #selector(NSResponder.insertNewline(_:)) {
                parent.onSubmit()
                textField?.window?.makeFirstResponder(nil)
                return true
            }
            if commandSelector == #selector(NSResponder.cancelOperation(_:)) {
                textField?.window?.makeFirstResponder(nil)
                return true
            }
            return false
        }
    }
}
