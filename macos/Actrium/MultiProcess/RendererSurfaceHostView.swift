import ActriumIPC
import AppKit
import QuartzCore
import SwiftUI

/// SwiftUI bridge for a remotely hosted CoreAnimation layer produced by an
/// ActriumRenderer process.
struct PersistentRendererProcessView: NSViewRepresentable {
    let tabId: UUID
    let fingerprint: String
    let coordinator: ViewBridgeCoordinator
    let size: CGSize
    let allowsHitTesting: Bool
    let isFocusedTab: Bool
    let config: [String: Any]

    func makeNSView(context: Context) -> RendererSurfaceHostView {
        let view = RendererSurfaceHostView(frame: NSRect(origin: .zero, size: size))
        view.tabId = tabId
        view.fingerprint = fingerprint
        view.allowsInput = allowsHitTesting
        view.isFocusedTab = isFocusedTab
        view.coordinator = coordinator
        coordinator.rendererHostView = view
        view.apply(size: size, isOverviewMode: coordinator.isOverviewMode)
        view.apply(config: config)
        return view
    }

    func updateNSView(_ view: RendererSurfaceHostView, context: Context) {
        view.tabId = tabId
        view.fingerprint = fingerprint
        view.coordinator = coordinator
        view.allowsInput = allowsHitTesting
        view.isFocusedTab = isFocusedTab
        coordinator.rendererHostView = view
        coordinator.currentViewportSize = size
        view.apply(size: size, isOverviewMode: coordinator.isOverviewMode)
        view.apply(config: config)
    }

    static func dismantleNSView(
        _ view: RendererSurfaceHostView,
        coordinator: ()
    ) {
        // The coordinator owns the Renderer lifecycle. SwiftUI may dismantle the
        // representable during transitions, so do not release the Tab here.
        view.prepareForReuse()
    }
}

final class RendererSurfaceHostView: NSView, NSMenuItemValidation {
    static let failureMessage = NSLocalizedString(
        "App temporarily unavailable. Please try again later.",
        comment: "Tab renderer failure"
    )
    private let rendererPool: RendererProcessPool
    weak var coordinator: ViewBridgeCoordinator?
    weak var nativePreview: GuestNativePreview?
    var tabId: UUID? {
        didSet {
            guard tabId != oldValue else { return }
            documentInteraction.reset()
            nativePreview?.detach()
        }
    }
    private lazy var documentInteraction = RendererDocumentInteraction(surface: self)
    var fingerprint = ""
    var allowsInput = true {
        didSet {
            guard allowsInput != oldValue else { return }
            nativePreview?.updateFrame(in: self)
            documentInteraction.updateOutsidePressMonitor()
            if allowsInput {
                scheduleKeyboardFocusRestore()
            } else if let window, let responder = window.firstResponder,
                      responder === self || responder === imeCompositionView {
                window.makeFirstResponder(nil)
                if responder === imeCompositionView { syncKeyboardFocus() }
            }
        }
    }

    /// Whether this tab currently owns the focus viewport. Only the focused
    /// tab tracks the window edge frame-by-frame; background tabs coalesce
    /// size updates so a window resize costs one guest layout per burst
    /// instead of one per mounted tab per frame.
    var isFocusedTab = false {
        didSet {
            nativePreview?.updateFrame(in: self)
            if !isFocusedTab { hideLoadingIndicator() }
            guard isFocusedTab, !oldValue else { return }
            if let tabId, rendererPool.isTabUnloaded(tabId) {
                lastConfiguredFingerprint = nil
            }
            viewportDebounceTimer?.invalidate()
            viewportDebounceTimer = nil
            if pendingViewportSize != nil {
                flushPendingViewport()
            }
        }
    }

    private var hostLayer: CALayer?
    private var restoresKeyboardFocus = false
    private var contextId: UInt32 = 0
    private var trackingAreaReference: NSTrackingArea?
    private var surfaceObserver: NSObjectProtocol?
    private var crashObserver: NSObjectProtocol?
    private var unloadObserver: NSObjectProtocol?
    private var configureTask: Task<Void, Never>?
    private(set) var lastConfig: [String: Any]?
    /// Change-detection identity of `lastConfig` with the size keys removed.
    /// Size flows through `apply(size:)` → `updateViewport`; a pure resize
    /// must not restart the prepareTab/loadContent sequence.
    private var lastConfigIdentity: RendererConfigIdentity?
    private var lastConfiguredFingerprint: String?
    private var lastSentSize: CGSize?
    private var recoveryAttempts = RendererRecoveryAttempts()
    private var failureLabel: NSTextField?
    private var crashId: String?
    private var loadingIndicator: NSProgressIndicator?

    /// Latest size not yet handed to the renderer. Window animations deliver a
    /// size per display frame for EVERY mounted tab; without coalescing the
    /// renderer drowns in viewport updates and the visible tab's resize is
    /// processed late (content visibly lags behind the window).
    private var pendingViewportSize: CGSize?
    private var viewportThrottleTimer: Timer?
    private var viewportDebounceTimer: Timer?
    /// Last time a focused-tab viewport was actually handed to the pool. The
    /// throttle is driven by this timestamp rather than by the timer: AppKit
    /// tracks a live window resize in event-tracking mode, where a run-loop
    /// timer (even one registered in `.common` modes) does not fire, so a
    /// timer-gated window would swallow every intermediate frame and only
    /// flush on mouse-up. Checking elapsed time on each geometry callback
    /// keeps the ~30fps cadence throughout the drag.
    private var lastViewportSendTime: Date = .distantPast
    private var accessibilityObserver: NSObjectProtocol?
    private var caretObserver: NSObjectProtocol?
    private var focusObserver: NSObjectProtocol?
    /// True after real user input (mouse/key) reached this surface. Host-side
    /// IME composition only engages for user-driven focus: a programmatic
    /// autoFocus at launch must not steal first responder from Host UI.
    private var hasUserInteraction = false {
        didSet {
            guard hasUserInteraction, !oldValue, tabId != nil else { return }
            // The Renderer dedupes focus reports. A field focused
            // programmatically before this gate opened already reported
            // (and the Host dropped) state it will never repeat, so ask for
            // a forced re-report; the click/key that opened the gate can then
            // activate IME on that field.
            sendIMEPayload(name: "com.actrium.textInputFocusReset", payload: [:])
        }
    }
    /// Last remote caret rect in view coordinates; anchors the IME candidate
    /// window through `caretScreenRect()`.
    private var lastCaretRect: CGRect?
    /// Last text-input focus state reported by the Renderer. The Renderer
    /// dedupes identical reports, so a click that re-activates an already
    /// focused input produces no new message; this latch lets the IME
    /// client restore itself in that case (see `resignFirstResponder`).
    private var lastRendererTextFocus = false
    private var accessibilityElements: [RemoteAccessibilityElement] = []
    private var accessibilityById: [UInt64: RemoteAccessibilityElement] = [:]
    private var accessibilityTree = Actrium_Ipc_AccessibilityTree()

    private static let layerHostClass: AnyClass? = NSClassFromString("CALayerHost")

    init(frame frameRect: NSRect, rendererPool: RendererProcessPool = .shared) {
        self.rendererPool = rendererPool
        super.init(frame: frameRect)
        setup()
    }

    required init?(coder: NSCoder) {
        rendererPool = .shared
        super.init(coder: coder)
        setup()
    }

    deinit {
        configureTask?.cancel()
        viewportThrottleTimer?.invalidate()
        viewportDebounceTimer?.invalidate()
        if let surfaceObserver {
            NotificationCenter.default.removeObserver(surfaceObserver)
        }
        if let crashObserver {
            NotificationCenter.default.removeObserver(crashObserver)
        }
        if let unloadObserver {
            NotificationCenter.default.removeObserver(unloadObserver)
        }
        if let accessibilityObserver {
            NotificationCenter.default.removeObserver(accessibilityObserver)
        }
        if let caretObserver {
            NotificationCenter.default.removeObserver(caretObserver)
        }
        if let focusObserver {
            NotificationCenter.default.removeObserver(focusObserver)
        }
    }

    private func setup() {
        wantsLayer = true
        layer?.backgroundColor = AppColors.workspaceBackground.cgColor
        layer?.masksToBounds = true
        caretObserver = NotificationCenter.default.addObserver(
            forName: .rendererCaretUpdated, object: nil, queue: .main
        ) { [weak self] notification in
            guard let self, let tabId = self.tabId, notification.userInfo?["tabId"] as? UUID == tabId else { return }
            guard let rect = notification.userInfo?["rect"] as? CGRect else {
                self.lastCaretRect = nil
                return
            }
            self.lastCaretRect = rect
        }

        focusObserver = NotificationCenter.default.addObserver(
            forName: .rendererTextInputFocusChanged,
            object: nil,
            queue: .main
        ) { [weak self] notification in
            guard let self,
                  let tabId = self.tabId,
                  notification.userInfo?["tabId"] as? UUID == tabId,
                  let focused = notification.userInfo?["focused"] as? Bool
            else { return }
            if focused {
                self.lastRendererTextFocus = true
                self.documentInteraction.clearSelection()
                // Re-activate after focus churn: SwiftUI may reclaim first
                // responder once when the click event settles, which resigns
                // the IME client and blurs the remote input; a later
                // focus=true must be able to take it back. The user-interaction
                // gate only excludes the pre-interaction startup autoFocus.
                if self.hasUserInteraction {
                    self.activateIMEComposition()
                }
            } else {
                self.lastRendererTextFocus = false
                if self.window?.firstResponder === self.imeCompositionView {
                    self.window?.makeFirstResponder(self)
                }
            }
        }

        surfaceObserver = NotificationCenter.default.addObserver(
            forName: .rendererSurfaceUpdated,
            object: nil,
            queue: .main
        ) { [weak self] notification in
            guard let self,
                  let tabId = notification.userInfo?["tabId"] as? UUID,
                  tabId == self.tabId,
                  let contextId = notification.userInfo?["contextId"] as? UInt32 else {
                return
            }
            self.installContext(contextId)
        }

        accessibilityObserver = NotificationCenter.default.addObserver(
            forName: .rendererAccessibilityUpdated,
            object: nil,
            queue: .main
        ) { [weak self] notification in
            guard let self,
                  let tabId = notification.userInfo?["tabId"] as? UUID,
                  tabId == self.tabId,
                  let tree = notification.userInfo?["tree"] as? Actrium_Ipc_AccessibilityTree else {
                return
            }
            self.applyAccessibilityTree(tree)
        }

        unloadObserver = NotificationCenter.default.addObserver(
            forName: .rendererProcessUnloaded, object: nil, queue: .main
        ) { [weak self] notification in
            guard let self, let tabId = self.tabId,
                  notification.userInfo?["tabId"] as? UUID == tabId else { return }
            self.configureTask?.cancel()
            self.lastConfigIdentity = nil
            self.lastConfiguredFingerprint = nil
            self.coordinator?.allocatedServiceId = nil
            self.coordinator?.hasConnection = false
            self.coordinator?.xpcServiceReady = false
            self.lastRendererTextFocus = false
            self.hasUserInteraction = false
            self.failureLabel?.isHidden = true
            self.showPlaceholder()
            self.applyAccessibilityTree(Actrium_Ipc_AccessibilityTree())
        }

        crashObserver = NotificationCenter.default.addObserver(
            forName: .rendererProcessCrashed,
            object: nil,
            queue: .main
        ) { [weak self] notification in
            guard let self,
                  let tabId = notification.userInfo?["tabId"] as? UUID,
                  tabId == self.tabId else {
                return
            }
            self.showPlaceholder()
            self.coordinator?.hasConnection = false
            self.coordinator?.xpcServiceReady = false
            self.coordinator?.allocatedServiceId = nil
            // The replacement Renderer starts with no focused text input and
            // dedupes its (false) initial state, so it will never correct a
            // stale latch; a leftover true would let the next surface click
            // pull first responder back to the IME client and swallow keys.
            self.lastRendererTextFocus = false
            self.crashId = DiagnosticLog.shared.record(
                code: "GUEST_ROOT_CRASHED", message: notification.userInfo?["reason"] as? String ?? "Renderer exited",
                address: self.lastConfig?["appUrl"] as? String ?? ""
            )
            self.recoverRendererAfterCrash()
        }
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        layer?.backgroundColor = AppColors.workspaceBackground.cgColor
    }

    func apply(config: [String: Any]) {
        guard let tabId, !fingerprint.isEmpty,
              isFocusedTab || !self.rendererPool.isTabUnloaded(tabId) else { return }

        // Viewport updates already carry live geometry. A size-only change must
        // neither reload the Guest nor override a newer viewport during a resize.
        guard let identity = RendererConfigIdentity(config) else { return }

        let requestedFingerprint = fingerprint
        let identityUnchanged = identity == lastConfigIdentity
            && requestedFingerprint == lastConfiguredFingerprint

        let isNewLoad = requestedFingerprint != lastConfiguredFingerprint
            || (config["reloadKey"] as? Int) != (lastConfig?["reloadKey"] as? Int)
        // Keep the full config (size included) current even when the identity
        // matches, so replay paths (left-panel toggle, crash recovery) always
        // hand off the latest size.
        lastConfig = config
        if isNewLoad {
            crashId = nil
            recoveryAttempts = RendererRecoveryAttempts()
            failureLabel?.isHidden = true
        } else if failureLabel?.isHidden == false {
            return
        }
        if contextId == 0 && isFocusedTab { showLoadingIndicator() }
        guard !identityUnchanged else { return }
        lastConfigIdentity = identity
        lastConfiguredFingerprint = requestedFingerprint

        configureTask?.cancel()
        configureTask = Task { @MainActor [weak self] in
            guard let self, !Task.isCancelled,
                  self.tabId == tabId, self.fingerprint == requestedFingerprint else { return }
            do {
                // An existing NSView can navigate to a different Renderer identity.
                let previousRendererId = self.coordinator?.allocatedServiceId
                let rendererId = try self.rendererPool.allocateRenderer(
                    for: tabId,
                    fingerprint: requestedFingerprint
                )
                if previousRendererId != nil, previousRendererId != rendererId {
                    self.showPlaceholder()
                    if self.isFocusedTab { self.showLoadingIndicator() }
                    self.coordinator?.xpcServiceReady = false
                    self.coordinator?.hasConnection = false
                }
                self.coordinator?.allocatedServiceId = rendererId

                let contextId = try await self.rendererPool.prepareTab(
                    tabId: tabId,
                    config: config
                )
                guard !Task.isCancelled,
                      self.tabId == tabId,
                      self.fingerprint == requestedFingerprint else {
                    return
                }
                self.installContext(contextId)
                self.rendererPool.requestAccessibilityTree(for: tabId)
                self.sendViewport(size: self.bounds.size)
                self.coordinator?.xpcServiceReady = true
                self.coordinator?.hasConnection = true
                // Do not call onConnectionEstablished here. This runs after
                // every successful config apply, and its persistent closure
                // captures the tab from the first SwiftUI render, so it would
                // resend stale unifiedScript/reloadKey over the new config.
            } catch RendererProcessPoolError.tabUnloaded {
                self.lastConfigIdentity = nil
                self.hideLoadingIndicator()
            } catch is CancellationError {
                return
            } catch {
                guard !Task.isCancelled,
                      self.tabId == tabId,
                      self.fingerprint == requestedFingerprint else { return }
                NSLog(
                    "Renderer configuration failed for %@: %@",
                    tabId.uuidString,
                    error.localizedDescription
                )
                self.coordinator?.xpcServiceReady = false
                if self.recoveryAttempts.count > 0 {
                    self.recoverRendererAfterCrash()
                } else {
                    self.showRendererFailure(error)
                }
            }
        }
    }

    func apply(size: CGSize, isOverviewMode: Bool) {
        guard size.width > 0, size.height > 0 else { return }
        setFrameSize(size)
        nativePreview?.updateFrame(in: self)
        hostLayer?.frame = bounds
        guard size != lastSentSize, tabId != nil else { return }
        lastSentSize = size
        if isFocusedTab {
            // Timestamp throttle: send immediately whenever at least
            // `viewportThrottleInterval` has elapsed since the last send, so
            // the first change of a burst goes out at once and subsequent
            // frames keep a ~30fps cadence. Intermediate changes inside the
            // interval only update `pendingViewportSize` (newest wins); the
            // throttle timer's trailing flush delivers the final size at
            // mouse-up. The cadence must NOT be gated on the timer: during a
            // live resize the timer does not fire, so a timer-gated window
            // would swallow every intermediate frame.
            if Date().timeIntervalSince(lastViewportSendTime) >= Self.viewportThrottleInterval {
                // A size sent now supersedes anything still queued (e.g. a
                // background debounce that has not fired yet).
                pendingViewportSize = nil
                lastViewportSendTime = Date()
                sendViewport(size: size)
            } else {
                pendingViewportSize = size
            }
            scheduleThrottleTimer()
        } else {
            // Background tabs: coalesce the whole burst. The trailing timer
            // fires once the size stops changing, so the tab always ends at
            // the final size without paying a guest layout per animation frame.
            pendingViewportSize = size
            viewportDebounceTimer?.invalidate()
            viewportDebounceTimer = makeViewportTimer(interval: Self.viewportDebounceInterval)
        }
    }

    /// Time between viewport sends during a continuous resize burst.
    /// ~30fps keeps the guest tracking the window smoothly while cutting the
    /// per-frame message volume (one per mounted tab) several-fold.
    private static let viewportThrottleInterval: TimeInterval = 0.033

    /// How long a background tab waits for the resize burst to settle before
    /// applying the coalesced size.
    private static let viewportDebounceInterval: TimeInterval = 0.25

    /// Arms the throttle window unless one is already open.
    private func scheduleThrottleTimer() {
        guard viewportThrottleTimer == nil else { return }
        viewportThrottleTimer = makeViewportTimer(interval: Self.viewportThrottleInterval)
    }

    /// Viewport timers must run in `.common` modes: AppKit tracks a live
    /// window resize in event-tracking mode, where a default-mode timer
    /// never fires — the throttle window would only close at mouse-up and
    /// the focused tab would freeze for the whole drag.
    private func makeViewportTimer(interval: TimeInterval) -> Timer {
        let timer = Timer(timeInterval: interval, repeats: false) { [weak self] _ in
            self?.flushPendingViewport()
        }
        RunLoop.main.add(timer, forMode: .common)
        return timer
    }

    private func flushPendingViewport() {
        viewportThrottleTimer?.invalidate()
        viewportThrottleTimer = nil
        viewportDebounceTimer?.invalidate()
        viewportDebounceTimer = nil
        guard let size = pendingViewportSize, tabId != nil else { return }
        pendingViewportSize = nil
        lastViewportSendTime = Date()
        sendViewport(size: size)
        // Re-arm the trailing timer so a final size queued just after this
        // flush still gets delivered once the burst settles.
        if isFocusedTab {
            scheduleThrottleTimer()
        }
    }

    override func prepareForReuse() {
        nativePreview?.detach()
        hideLoadingIndicator()
        documentInteraction.reset()
        allowsInput = false
        viewportThrottleTimer?.invalidate()
        viewportThrottleTimer = nil
        viewportDebounceTimer?.invalidate()
        viewportDebounceTimer = nil
        pendingViewportSize = nil
        super.prepareForReuse()
        configureTask?.cancel()
        configureTask = nil
        // Drop per-tab interaction/IME state so the recycled surface cannot
        // leak it into the next tab (the gate exists to stop programmatic
        // autoFocus from stealing first responder).
        hasUserInteraction = false
        lastCaretRect = nil
        lastRendererTextFocus = false
        if window?.firstResponder === imeCompositionView {
            window?.makeFirstResponder(nil)
        }
        imeCompositionView?.removeFromSuperview()
        imeCompositionView = nil
    }

    private func sendViewport(size: CGSize) {
        guard let tabId, size.width > 0, size.height > 0 else { return }
        let sent = self.rendererPool.updateViewport(
            tabId: tabId,
            size: size,
            isOverviewMode: coordinator?.isOverviewMode ?? false
        ) { [weak self] in
            // The frame was accepted but its write timed out before the first
            // byte; the connection survived and nothing was delivered. Retry
            // only when this size is still the newest request — a newer send
            // or a queued pending size already supersedes it.
            guard let self, self.tabId == tabId,
                  self.lastSentSize == size,
                  self.pendingViewportSize == nil else { return }
            self.pendingViewportSize = size
            self.scheduleThrottleTimer()
        }
        if !sent {
            // The IPC queue is saturated. Keep the unsent size and retry when
            // capacity returns: `lastSentSize` already advanced, so without
            // this the final size of a resize would be silently lost and no
            // later SwiftUI update would resend it.
            pendingViewportSize = size
            scheduleThrottleTimer()
        }
    }

    func captureSnapshot() -> NSImage? {
        guard bounds.width > 0, bounds.height > 0,
              let bitmap = bitmapImageRepForCachingDisplay(in: bounds) else {
            return nil
        }
        cacheDisplay(in: bounds, to: bitmap)
        let image = NSImage(size: bounds.size)
        image.addRepresentation(bitmap)
        return image
    }

    private func installContext(_ newContextId: UInt32) {
        guard newContextId != 0, newContextId != contextId else { return }
        guard let layerHostClass = Self.layerHostClass,
              let newLayer = layerHostClass.alloc() as? CALayer else {
            NSLog("CALayerHost is unavailable")
            return
        }

        hostLayer?.removeFromSuperlayer()
        _ = newLayer.perform(NSSelectorFromString("init"))
        newLayer.setValue(NSNumber(value: newContextId), forKey: "contextId")
        newLayer.anchorPoint = .zero
        newLayer.frame = bounds
        newLayer.contentsScale = window?.backingScaleFactor
            ?? NSScreen.main?.backingScaleFactor
            ?? 2
        newLayer.masksToBounds = true
        newLayer.actions = [
            "bounds": NSNull(),
            "position": NSNull(),
            "contents": NSNull(),
            "sublayers": NSNull(),
            "transform": NSNull()
        ]
        layer?.addSublayer(newLayer)
        hostLayer = newLayer
        if let tabId { rendererPool.nativePreview(for: tabId)?.attach(to: self) }
        contextId = newContextId
        hideLoadingIndicator()
        recoveryAttempts.recordReady()
        failureLabel?.isHidden = true
        // The host may have gained focus before the new surface became ready.
        syncKeyboardFocus()
        if let tabId {
            NSLog(
                "Renderer surface installed: tab=%@ context=%u",
                tabId.uuidString,
                newContextId
            )
        }
    }

    private func showLoadingIndicator() {
        if loadingIndicator == nil {
            loadingIndicator = .rendererLoadingIndicator(in: self)
        }
        loadingIndicator?.isHidden = false
        loadingIndicator?.startAnimation(nil)
    }

    private func hideLoadingIndicator() {
        loadingIndicator?.stopAnimation(nil)
        loadingIndicator?.isHidden = true
    }

    private func showPlaceholder() {
        nativePreview?.detach()
        hideLoadingIndicator()
        documentInteraction.reset()
        viewportThrottleTimer?.invalidate()
        viewportThrottleTimer = nil
        pendingViewportSize = nil
        contextId = 0
        hostLayer?.removeFromSuperlayer()
        hostLayer = nil
    }

    private func showRendererFailure(_ error: Error? = nil) {
        showPlaceholder()
        let message: String
        if let poolError = error as? RendererProcessPoolError, case .poolExhausted = poolError {
            message = NSLocalizedString(
                "Wait for a background task to finish or close all tabs for another Front, then reload this tab (⌘R).",
                comment: "No renderer is available for this Front"
            )
        } else {
            let id = crashId ?? DiagnosticLog.shared.record(
                code: "GUEST_START_FAILED", message: error?.localizedDescription ?? "Renderer recovery failed",
                address: lastConfig?["appUrl"] as? String ?? ""
            )
            message = Self.failureMessage + " " + id
        }
        if let failureLabel {
            failureLabel.stringValue = message
            failureLabel.isHidden = false
            return
        }
        let label = NSTextField(wrappingLabelWithString: message)
        label.alignment = .center
        label.translatesAutoresizingMaskIntoConstraints = false
        addSubview(label)
        NSLayoutConstraint.activate([
            label.centerXAnchor.constraint(equalTo: centerXAnchor),
            label.centerYAnchor.constraint(equalTo: centerYAnchor),
            label.leadingAnchor.constraint(greaterThanOrEqualTo: leadingAnchor, constant: 16),
            label.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -16)
        ])
        failureLabel = label
    }

    private func recoverRendererAfterCrash() {
        guard let tabId,
              !fingerprint.isEmpty,
              lastConfig != nil,
              let attempt = recoveryAttempts.begin() else {
            showRendererFailure()
            return
        }

        failureLabel?.isHidden = true
        configureTask?.cancel()
        configureTask = Task { @MainActor [weak self] in
            guard let self else { return }
            if attempt > 1 {
                try? await Task.sleep(for: .milliseconds(200 * attempt))
            }
            guard !Task.isCancelled, self.tabId == tabId, let config = self.lastConfig else { return }

            do {
                let rendererId = try self.rendererPool.allocateRenderer(
                    for: tabId,
                    fingerprint: self.fingerprint
                )
                self.coordinator?.allocatedServiceId = rendererId
                self.lastConfigIdentity = nil
                self.apply(config: config)
                NSLog(
                    "Renderer recovery scheduled: tab=%@ attempt=%d renderer=%@",
                    tabId.uuidString,
                    attempt,
                    rendererId
                )
            } catch {
                NSLog(
                    "Renderer recovery failed: tab=%@ attempt=%d error=%@",
                    tabId.uuidString,
                    attempt,
                    error.localizedDescription
                )
                self.recoverRendererAfterCrash()
            }
        }
    }

    override func layout() {
        super.layout()
        hostLayer?.frame = bounds
        nativePreview?.updateFrame(in: self)
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let trackingAreaReference {
            removeTrackingArea(trackingAreaReference)
        }
        let area = NSTrackingArea(
            rect: bounds,
            options: [
                .mouseEnteredAndExited,
                .mouseMoved,
                .cursorUpdate,
                .activeInKeyWindow,
                .inVisibleRect
            ],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingAreaReference = area
    }

    override var acceptsFirstResponder: Bool { allowsInput }

    override func becomeFirstResponder() -> Bool {
        guard allowsInput, super.becomeFirstResponder() else { return false }
        restoresKeyboardFocus = true
        sendKeyboardFocus(window?.isKeyWindow == true)
        return true
    }

    override func resignFirstResponder() -> Bool {
        guard super.resignFirstResponder() else { return false }
        // The next first responder is only known once AppKit finishes the
        // handoff. Resigning in favour of the internal IMECompositionView is
        // an internal transfer and must NOT drop keyboard focus; resync on
        // the next main-queue turn so syncKeyboardFocus can inspect the
        // actual successor (IME view keeps focus, address bar drops it).
        DispatchQueue.main.async { [weak self] in
            self?.syncKeyboardFocus()
        }
        return true
    }

    override func viewWillMove(toWindow newWindow: NSWindow?) {
        if let window, window !== newWindow {
            documentInteraction.removeOutsidePressMonitor()
            if window.firstResponder === self { sendKeyboardFocus(false) }
            let center = NotificationCenter.default
            center.removeObserver(self, name: NSWindow.didBecomeKeyNotification, object: window)
            center.removeObserver(self, name: NSWindow.didResignKeyNotification, object: window)
        }
        super.viewWillMove(toWindow: newWindow)
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        guard let window else { return }
        documentInteraction.updateOutsidePressMonitor()
        let center = NotificationCenter.default
        for name in [NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification] {
            center.addObserver(self, selector: #selector(windowKeyStatusChanged(_:)), name: name, object: window)
        }
        syncKeyboardFocus()
        scheduleKeyboardFocusRestore()
    }

    @objc private func windowKeyStatusChanged(_ notification: Notification) {
        guard window?.firstResponder === self else { return }
        syncKeyboardFocus()
    }

    private func syncKeyboardFocus() {
        let responder = window?.firstResponder
        let ownsInput = responder === self || (responder as? IMECompositionView)?.surfaceView === self
        sendKeyboardFocus(allowsInput && window?.isKeyWindow == true && ownsInput)
    }

    private func sendKeyboardFocus(_ focused: Bool) {
        guard let tabId else { return }
        self.rendererPool.setKeyboardFocus(focused, for: tabId)
    }

    private func scheduleKeyboardFocusRestore() {
        guard restoresKeyboardFocus else { return }
        // SwiftUI can update the incoming Tab before it disables the outgoing
        // Tab. Wait for both updates and recheck eligibility before claiming focus.
        DispatchQueue.main.async { [weak self] in
            self?.restoreKeyboardFocus()
        }
    }

    private func restoreKeyboardFocus() {
        guard allowsInput, let window, !isHiddenOrHasHiddenAncestor else { return }
        let responder = window.firstResponder
        // An ancestor can be the default responder after AppKit removes the
        // old surface. Leave explicit responders such as the address editor alone.
        let ancestorHasFocus = (responder as? NSView).map { isDescendant(of: $0) } ?? false
        guard responder == nil || responder === window || ancestorHasFocus else { return }
        window.makeFirstResponder(self)
    }

    override var isFlipped: Bool { true }

    override func isAccessibilityElement() -> Bool { true }

    override func accessibilityRole() -> NSAccessibility.Role { .group }

    override func accessibilityLabel() -> String? {
        let title = coordinator?.tabConfig?.title ?? ""
        return title.isEmpty ? "Application content" : title
    }

    override func accessibilityChildren() -> [Any]? {
        if let failureLabel, !failureLabel.isHidden { return [failureLabel] }
        if let loadingIndicator, !loadingIndicator.isHidden { return [loadingIndicator] }
        if let nativePreview, !nativePreview.isHidden { return (accessibilityElements as [Any]) + [nativePreview] }
        return accessibilityElements
    }

    override func accessibilityHitTest(_ point: NSPoint) -> Any? {
        guard let window else { return self }
        let inWindow = window.convertFromScreen(NSRect(origin: point, size: .zero)).origin
        let local = convert(inWindow, from: nil)
        if let nativePreview, !nativePreview.isHidden, nativePreview.frame.contains(local) {
            return nativePreview.accessibilityHitTest(point)
        }
        if let nodeId = RemoteAccessibilitySnapshot.hitTest(accessibilityTree, point: local),
           let element = accessibilityById[nodeId] {
            return element
        }
        return self
    }

    override var accessibilityFocusedUIElement: Any? {
        if accessibilityTree.focusedID != 0 {
            return accessibilityById[accessibilityTree.focusedID]
        }
        return self
    }

    func performRemoteAccessibilityAction(_ action: String, nodeId: UInt64) -> Bool {
        guard let tabId else { return false }
        return self.rendererPool.performAccessibilityAction(
            tabId: tabId,
            nodeId: nodeId,
            action: action
        )
    }

    private func applyAccessibilityTree(_ tree: Actrium_Ipc_AccessibilityTree) {
        accessibilityTree = tree
        var byId: [UInt64: RemoteAccessibilityElement] = [:]
        for node in tree.nodes {
            let element = RemoteAccessibilityElement(node: node, host: self)
            byId[node.nodeID] = element
        }
        for node in tree.nodes {
            guard let element = byId[node.nodeID] else { continue }
            element.setChildren(node.childIds.compactMap { byId[$0] })
        }
        let roots = tree.nodes.filter { $0.parentID == 0 }
        let hostChildren: [RemoteAccessibilityElement]
        if roots.count == 1, let root = roots.first, !root.childIds.isEmpty {
            hostChildren = root.childIds.compactMap { byId[$0] }
        } else {
            hostChildren = roots.compactMap { byId[$0.nodeID] }
        }
        for element in hostChildren {
            element.setAccessibilityParent(self)
        }
        accessibilityElements = hostChildren
        accessibilityById = byId
        NSAccessibility.post(element: self, notification: .layoutChanged)
        if tree.focusedID != 0, let focused = byId[tree.focusedID] {
            NSAccessibility.post(element: focused, notification: .focusedUIElementChanged)
        }
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        guard allowsInput, let hit = super.hitTest(point) else { return nil }
        if let nativePreview, hit === nativePreview || hit.isDescendant(of: nativePreview) { return hit }
        return self
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool {
        allowsInput
    }

    override func mouseDown(with event: NSEvent) {
        hasUserInteraction = true
        let focused = window?.makeFirstResponder(self) == true
        #if DEBUG
        if let tabId {
            let point = convert(event.locationInWindow, from: nil)
            NSLog("Renderer mouse down: tab=%@ x=%.0f y=%.0f focused=%d",
                  tabId.uuidString, point.x, point.y, focused ? 1 : 0)
        }
        #endif
        forwardMouse(event, type: .mouseDown)
    }

    override func mouseUp(with event: NSEvent) {
        forwardMouse(event, type: .mouseUp)
    }

    override func rightMouseDown(with event: NSEvent) {
        forwardMouse(event, type: .mouseDown, button: 1)
    }

    override func rightMouseUp(with event: NSEvent) {
        forwardMouse(event, type: .mouseUp, button: 1)
    }

    override func otherMouseDown(with event: NSEvent) {
        forwardMouse(event, type: .mouseDown, button: 2)
    }

    override func otherMouseUp(with event: NSEvent) {
        forwardMouse(event, type: .mouseUp, button: 2)
    }

    override func mouseMoved(with event: NSEvent) {
        forwardMouse(event, type: .mouseMove)
    }

    override func mouseDragged(with event: NSEvent) {
        forwardMouse(event, type: .mouseDragged)
    }

    override func rightMouseDragged(with event: NSEvent) {
        forwardMouse(event, type: .mouseDragged, button: 1)
    }

    override func otherMouseDragged(with event: NSEvent) {
        forwardMouse(event, type: .mouseDragged, button: 2)
    }

    override func mouseEntered(with event: NSEvent) {
        forwardMouse(event, type: .mouseEntered)
    }

    override func mouseExited(with event: NSEvent) {
        documentInteraction.mouseExited()
        forwardMouse(event, type: .mouseExited)
    }

    override func cursorUpdate(with event: NSEvent) {
        (allowsInput ? documentInteraction.cursor.appKitCursor : NSCursor.arrow).set()
    }

    private var canCopyDocumentSelection: Bool {
        allowsInput && window?.firstResponder === self && documentInteraction.hasSelection
    }

    func validateMenuItem(_ menuItem: NSMenuItem) -> Bool {
        if menuItem.action == #selector(NSText.copy(_:)) { return canCopyDocumentSelection }
        return menuItem.action.map { responds(to: $0) } ?? false
    }

    @objc func copy(_ sender: Any?) {
        if canCopyDocumentSelection {
            sendIMEPayload(name: "com.actrium.documentSelectionCommand", payload: ["command": "copy"])
        }
    }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        let modifiers = event.modifierFlags.intersection([.command, .control, .option, .shift])
        if window?.isKeyWindow == true, canCopyDocumentSelection, modifiers == .command,
           event.charactersIgnoringModifiers?.lowercased() == "c" {
            copy(nil)
            return true
        }
        return super.performKeyEquivalent(with: event)
    }

    func clearDocumentSelection() {
        guard documentInteraction.hasSelection else { return }
        sendIMEPayload(name: "com.actrium.documentSelectionCommand", payload: ["command": "clear"])
    }

    override func scrollWheel(with event: NSEvent) {
        guard let tabId else { return }
        let point = convert(event.locationInWindow, from: nil)
        var input = Actrium_Ipc_InputEvent()
        input.type = .scroll
        input.x = point.x
        input.y = point.y
        input.scrollDeltaX = event.scrollingDeltaX
        input.scrollDeltaY = event.scrollingDeltaY
        input.modifiers = encodedModifiers(event.modifierFlags)
        self.rendererPool.sendInput(input, to: tabId)
    }

    override func keyDown(with event: NSEvent) {
        hasUserInteraction = true
        forwardKey(event, type: .keyDown)
    }

    override func keyUp(with event: NSEvent) {
        forwardKey(event, type: .keyUp)
    }

    private func forwardMouse(
        _ event: NSEvent,
        type: Actrium_Ipc_InputEvent.EventType,
        button: UInt32 = 0
    ) {
        guard allowsInput, let tabId else { return }
        let point = convert(event.locationInWindow, from: nil)
        var input = Actrium_Ipc_InputEvent()
        input.type = type
        input.x = point.x
        input.y = point.y
        input.button = button
        input.modifiers = encodedModifiers(event.modifierFlags)
        if type == .mouseDown || type == .mouseUp || type == .mouseDragged {
            input.clickCount = UInt32(clamping: event.clickCount)
            input.eventNumber = Int64(event.eventNumber)
        }
        self.rendererPool.sendInput(input, to: tabId)
    }

    /// IMECompositionView forwards its own key events here once it
    /// owns first responder.
    func forwardKey(
        _ event: NSEvent,
        type: Actrium_Ipc_InputEvent.EventType
    ) {
        guard allowsInput, let window, window.isKeyWindow, let tabId,
              window.firstResponder === self
                  || window.firstResponder === imeCompositionView else {
            return
        }
        var input = Actrium_Ipc_InputEvent()
        input.type = type
        input.keyCode = UInt32(event.keyCode)
        input.characters = event.characters ?? ""
        input.modifiers = encodedModifiers(event.modifierFlags)
        self.rendererPool.sendInput(input, to: tabId)
    }

    // MARK: - Host-side IME composition
    //
    // TSM only engages in a regular, active application, so keystrokes for a
    // focused Realm text input are composed HERE: this view's invisible
    // NSTextInputClient sibling becomes first responder, the system IME runs
    // against it, and marked/committed text is mirrored to the Renderer.

    /// The invisible text client that hosts IME composition for this surface.
    /// Created lazily on first activation; optional so first-responder checks
    /// do not force its instantiation.
    private var imeCompositionView: IMECompositionView?

    private func makeIMECompositionView() -> IMECompositionView {
        let view = IMECompositionView()
        view.surfaceView = self
        // Non-zero frame: AppKit treats zero-frame views as non-participating
        // in some first-responder validation paths.
        view.frame = NSRect(x: 0, y: 0, width: 1, height: 1)
        view.alphaValue = 0
        window?.contentView?.addSubview(view)
        imeCompositionView = view
        return view
    }

    /// Makes the IME client first responder so real key events compose here.
    func activateIMEComposition() {
        guard allowsInput, window?.isKeyWindow == true else { return }
        let view = imeCompositionView ?? makeIMECompositionView()
        if view.superview == nil {
            window?.contentView?.addSubview(view)
        }
        window?.makeFirstResponder(view)
    }

    /// Screen rect of the remote caret; anchors the IME candidate window.
    func caretScreenRect() -> CGRect? {
        guard let rect = lastCaretRect, let window else { return nil }
        return window.convertToScreen(convert(rect, to: nil))
    }

    private func sendIMEPayload(name: String, payload: [String: Any]) {
        guard let tabId,
              JSONSerialization.isValidJSONObject(payload),
              let data = try? JSONSerialization.data(withJSONObject: payload),
              let json = String(data: data, encoding: .utf8)
        else { return }
        try? self.rendererPool.sendHostEvent(name: name, userInfoJSON: json, to: tabId)
    }

    func sendMarkedText(_ text: String, selectedRange: NSRange) {
        sendIMEPayload(
            name: "com.actrium.imeMarkedText",
            payload: ["text": text, "loc": selectedRange.location, "len": selectedRange.length]
        )
    }

    func sendInsertText(_ text: String) {
        // loc/len are required by the decoder (Swift's synthesized Codable
        // ignores property default values), so always send them.
        sendIMEPayload(name: "com.actrium.imeInsertText", payload: ["text": text, "loc": 0, "len": 0])
    }

    /// Forwards a non-text key (arrow, enter, backspace, ...) to the Renderer.
    /// `modifiers` restores flags that interpretKeyEvents discarded when it
    /// reduced the key event to a selector (e.g. Shift for selection-extending
    /// movement or Shift-Return); without them the Renderer rebuilds a plain
    /// caret move / unmodified Return.
    func sendCommandKey(keyCode: UInt32, modifiers: NSEvent.ModifierFlags = []) {
        guard let tabId else { return }
        // interpretKeyEvents on the render side derives editing commands from
        // the event's characters; an empty string produces no command.
        let characters: [UInt32: String] = [
            36: "\r",
            48: "\t",
            51: "\u{7F}",
            53: "\u{1B}",
            115: String(Unicode.Scalar(NSHomeFunctionKey)!),
            116: String(Unicode.Scalar(NSPageUpFunctionKey)!),
            117: String(Unicode.Scalar(NSDeleteFunctionKey)!),
            119: String(Unicode.Scalar(NSEndFunctionKey)!),
            121: String(Unicode.Scalar(NSPageDownFunctionKey)!),
            123: String(Unicode.Scalar(NSLeftArrowFunctionKey)!),
            124: String(Unicode.Scalar(NSRightArrowFunctionKey)!),
            125: String(Unicode.Scalar(NSDownArrowFunctionKey)!),
            126: String(Unicode.Scalar(NSUpArrowFunctionKey)!),
        ]
        var down = Actrium_Ipc_InputEvent()
        down.type = .keyDown
        down.keyCode = keyCode
        down.modifiers = encodedModifiers(modifiers)
        if let chars = characters[keyCode] {
            down.characters = chars
        }
        self.rendererPool.sendInput(down, to: tabId)
        var up = down
        up.type = .keyUp
        self.rendererPool.sendInput(up, to: tabId)
    }

    /// Forwards a standard editing action (copy/paste/select-all/undo/redo)
    /// to the Renderer's focused text input. The Host's menu bar captures the
    /// corresponding command-key equivalents before any key event reaches
    /// this view, so these actions arrive as selector dispatches on this
    /// (empty) text view instead of as key events; executing them against
    /// the local storage would do nothing.
    ///
    /// While an IME composition is active, mutating commands follow the
    /// system text field's semantics instead of forwarding:
    /// - undo cancels the composition first (the marked text is not an
    ///   edit, and undoing "through" it would strand the native field and JS
    ///   on different values). The keystroke is consumed by the cancel; the
    ///   same command pressed again applies to the settled text — TextEdit's
    ///   two-stage behavior.
    /// - redo/cut/paste/select-all are swallowed with no effect, exactly as
    ///   a system text field ignores them while the candidate window is up.
    func sendTextCommand(_ command: String) {
        guard imeCompositionView?.forwardingMarkedTextActive == true else {
            sendIMEPayload(name: "com.actrium.textCommand", payload: ["command": command])
            return
        }
        switch command {
        case "undo":
            imeCompositionView?.cancelCompositionForEditingCommand()
        case "redo", "cut", "paste", "selectAll":
            break
        default:
            sendIMEPayload(name: "com.actrium.textCommand", payload: ["command": command])
        }
    }

    /// The IME client lost first responder (user focused another Host
    /// control); ask the Renderer to blur its text input as well.
    func imeCompositionDidResign() {
        sendIMEPayload(name: "com.actrium.textInputBlurRequest", payload: [:])
    }

    /// A mouse click handed first responder from the IME client to this
    /// surface while the Renderer may still be focused on its text input.
    /// The Renderer dedupes identical focus reports, so it will not ask for
    /// the IME client back; restore it directly, otherwise TSM goes silent
    /// and IME stops until the window re-keys. If the click actually blurs
    /// the remote input, the pending focus=false report hands first
    /// responder back here through the focus observer.
    func imeCompositionDidHandoffToSurface() {
        guard allowsInput, hasUserInteraction, lastRendererTextFocus else { return }
        window?.makeFirstResponder(imeCompositionView)
    }

    private func encodedModifiers(_ flags: NSEvent.ModifierFlags) -> UInt32 {
        var value: UInt32 = 0
        if flags.contains(.shift) { value |= 1 }
        if flags.contains(.control) { value |= 2 }
        if flags.contains(.option) { value |= 4 }
        if flags.contains(.command) { value |= 8 }
        if flags.contains(.capsLock) { value |= 16 }
        return value
    }
}
