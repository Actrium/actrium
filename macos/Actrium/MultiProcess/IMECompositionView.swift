import ActriumIPC
import AppKit

/// Invisible NSTextInputClient that hosts system IME composition for a
/// remotely rendered surface. TSM only engages in a regular, active
/// application, so while a Realm text input holds focus in the Renderer,
/// this sibling view takes over first responder in the Host window: real key
/// events compose against the Host's input context (candidate window and
/// all), and the resulting marked/committed text is mirrored to the
/// Renderer, which applies it to the native RN text control there.
///
/// A plain NSView conforms to NSTextInputClient only through a category, and
/// AppKit does not establish a real IME session for it — keystrokes vanish.
/// Subclassing NSTextView (a first-class text client) makes TSM engage; all
/// mutations are intercepted and forwarded instead of applied locally.
final class IMECompositionView: NSTextView {
    weak var surfaceView: RendererSurfaceHostView?

    private var forwardingMarkedText: String = ""

    /// Set while `cancelCompositionForEditingCommand` bounces the input
    /// context: TSM ends the abandoned session by committing its marked text
    /// into the client, which the cancel swallows instead of forwarding.
    private var swallowingCompositionCommit = false
    private var forwardingMarkedSelection: NSRange = NSRange(location: 0, length: 0)
    private var interpretingModifiers: NSEvent.ModifierFlags = []

    init() {
        super.init(frame: NSRect(x: 0, y: 0, width: 1, height: 1), textContainer: nil)
        isEditable = true
        isSelectable = true
        string = ""
        backgroundColor = .clear
        drawsBackground = false
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect, textContainer: nil)
        isEditable = true
        isSelectable = true
        string = ""
        backgroundColor = .clear
        drawsBackground = false
    }

    override var acceptsFirstResponder: Bool { true }
    override var canBecomeKeyView: Bool { false }
    override func becomeFirstResponder() -> Bool { true }

    // MARK: Key delivery

    /// Command-key equivalents (copy/paste/select-all/undo/redo, ...) belong
    /// to the focused text input inside the Renderer. They are pure key
    /// equivalents: AppKit does not route them through interpretKeyEvents,
    /// so forwarding raw events leaves the Renderer unable to map them.
    /// Resolve the command here and forward it as a named action instead.
    /// Returning true stops the local NSTextView from consuming them against
    /// its empty storage. Unmapped command keys return false so they fall
    /// through to keyDown and are forwarded as raw events like any other
    /// modified key.
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        // performKeyEquivalent reaches every view in the window hierarchy,
        // not just the first responder: an IME view left in a recycled or
        // inactive surface must not consume command keys meant elsewhere.
        guard window?.firstResponder === self,
              surfaceView?.allowsInput == true,
              event.modifierFlags.contains(.command),
              let command = Self.commandEquivalent(
                characters: event.characters,
                shift: event.modifierFlags.contains(.shift)
              ) else { return false }
        surfaceView?.sendTextCommand(command)
        return true
    }

    /// Maps a command-key event to a named editing action, or nil when it is
    /// not one of the equivalents this client forwards.
    static func commandEquivalent(characters: String?, shift: Bool) -> String? {
        switch (characters?.lowercased(), shift) {
        case ("a", false): return "selectAll"
        case ("c", false): return "copy"
        case ("x", false): return "cut"
        case ("v", false): return "paste"
        case ("z", false): return "undo"
        case ("z", true): return "redo"
        default: return nil
        }
    }

    override func keyDown(with event: NSEvent) {
        // Named command equivalents (copy/paste/select-all/undo/redo) travel
        // as actions. Modified FUNCTION keys (Shift/Cmd+arrows, Home/End, ...)
        // are forwarded raw so the Renderer reproduces the exact editing
        // command — the same path that handled them before Host-side IME
        // composition existed. Character keys (Shift+A, Caps Lock text,
        // Option+Delete, Shift+Return, ...) must stay on the
        // interpretKeyEvents path so the Host IME composes them.
        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        if flags.contains(.command),
           let command = Self.commandEquivalent(
                characters: event.characters,
                shift: flags.contains(.shift)
           ) {
            surfaceView?.sendTextCommand(command)
            return
        }
        // Modified function keys forward raw only OUTSIDE composition. While
        // marked text is active the Input Method owns these keys (Backspace
        // erases pinyin, Cmd+Backspace cancels the composition, arrows move
        // in the candidate window): routing them to the Renderer edits the
        // remote marked text without TSM knowing, leaving the candidate
        // window stranded after the pinyin is gone.
        if !flags.isEmpty, Self.isFunctionKey(event), forwardingMarkedText.isEmpty {
            surfaceView?.forwardKey(event, type: .keyDown)
            surfaceView?.forwardKey(event, type: .keyUp)
            return
        }
        let previousModifiers = interpretingModifiers
        interpretingModifiers = flags
        defer { interpretingModifiers = previousModifiers }
        interpretKeyEvents([event])
    }

    /// True when the event's characters identify a navigation/editing
    /// function key (arrows, Home/End, PageUp/Down, F1-F12, and the
    /// backspace/delete character) rather than a text character.
    static func isFunctionKey(_ event: NSEvent) -> Bool {
        guard let value = event.characters?.unicodeScalars.first?.value else { return false }
        // 0x7F is the backspace/delete character (NSDeleteCharacter); it is
        // not in the NSFunctionKey range but is an editing key (e.g.
        // Option+Delete removes the previous word when forwarded raw).
        if value == UInt32(NSDeleteCharacter) { return true }
        return (Int(NSUpArrowFunctionKey)...Int(NSMenuFunctionKey)).contains(Int(value))
    }

    /// interpretKeyEvents turns unhandled keys into editing commands; map the
    /// common ones to raw key codes and forward them to the Renderer so RN
    /// keeps working (enter to send, arrows to move, backspace, ...).
    override func doCommand(by aSelector: Selector) {
        let keyCodes: [Selector: (keyCode: UInt32, modifiers: NSEvent.ModifierFlags)] = [
            #selector(NSResponder.deleteBackward(_:)): (51, []),
            #selector(NSResponder.deleteForward(_:)): (117, []),
            #selector(NSResponder.moveLeft(_:)): (123, []),
            #selector(NSResponder.moveRight(_:)): (124, []),
            #selector(NSResponder.moveUp(_:)): (126, []),
            #selector(NSResponder.moveDown(_:)): (125, []),
            #selector(NSResponder.moveLeftAndModifySelection(_:)): (123, .shift),
            #selector(NSResponder.moveRightAndModifySelection(_:)): (124, .shift),
            #selector(NSResponder.moveUpAndModifySelection(_:)): (126, .shift),
            #selector(NSResponder.moveDownAndModifySelection(_:)): (125, .shift),
            #selector(NSResponder.moveToBeginningOfLine(_:)): (115, []),
            #selector(NSResponder.moveToEndOfLine(_:)): (119, []),
            #selector(NSResponder.moveToBeginningOfDocument(_:)): (115, []),
            #selector(NSResponder.moveToEndOfDocument(_:)): (119, []),
            #selector(NSResponder.pageUp(_:)): (116, []),
            #selector(NSResponder.pageDown(_:)): (121, []),
            #selector(NSResponder.insertNewline(_:)): (36, []),
            #selector(NSResponder.insertTab(_:)): (48, []),
            #selector(NSResponder.insertBacktab(_:)): (48, []),
            #selector(NSResponder.cancelOperation(_:)): (53, []),
        ]
        if let command = keyCodes[aSelector] {
            // With no active composition, Esc means nothing here; forwarding
            // it blurs the remote input and flashes the surface. While
            // composing, TSM consumes Esc itself (it never reaches this
            // command), so this only guards the no-candidate case.
            if aSelector == #selector(NSResponder.cancelOperation(_:)),
               forwardingMarkedText.isEmpty {
                return
            }
            // The renderer distinguishes Return from Shift-Return using the
            // original modifiers, which the table cannot express.
            let modifiers = command.keyCode == 36
                ? interpretingModifiers
                : command.modifiers
            surfaceView?.sendCommandKey(keyCode: command.keyCode, modifiers: modifiers)
            return
        }
        super.doCommand(by: aSelector)
    }

    // MARK: Editing actions (menu key equivalents)

    // The Host menu bar owns Cmd+C/V/X/A/Z/Shift-Z key equivalents and
    // dispatches these selectors to the first responder (this view). Route
    // them to the real text input inside the Renderer.
    override func copy(_ sender: Any?) { surfaceView?.sendTextCommand("copy") }
    override func cut(_ sender: Any?) { surfaceView?.sendTextCommand("cut") }
    override func paste(_ sender: Any?) { surfaceView?.sendTextCommand("paste") }
    override func selectAll(_ sender: Any?) { surfaceView?.sendTextCommand("selectAll") }
    // `undo:`/`redo:` are not visible to Swift as overridable NSTextView API;
    // plain @objc methods with the same selectors still win at runtime.
    @objc func undo(_ sender: Any?) { surfaceView?.sendTextCommand("undo") }
    @objc func redo(_ sender: Any?) { surfaceView?.sendTextCommand("redo") }

    override func resignFirstResponder() -> Bool {
        // Defer the handoff until the successor is known. A click that
        // lands on our own surface view resigns this IME view in favour of
        // the surface itself. Two cases:
        //  - The remote text input stays focused (e.g. Shift+click after a
        //    drag selection): the Renderer sees no focus change and never
        //    re-reports, so nobody would give this IME view its first
        //    responder status back — restore it here, otherwise TSM goes
        //    silent and Chinese input stops until the window re-keys.
        //    Sending blurRequest instead would restore IME the same way,
        //    but only by blurring the Renderer first, which destroys the
        //    drag-built selection (NSTextField's becomeFirstResponder
        //    selectText runs on refocus).
        //  - The click blurs the remote input: the Renderer reports
        //    focus=false and the observer moves first responder to the
        //    surface; nothing to do here.
        // A handoff to a foreign control (address bar, another tab) needs
        // an explicit remote blur.
        guard super.resignFirstResponder() else { return false }
        DispatchQueue.main.async { [weak self] in
            guard let self, let successor = self.window?.firstResponder else { return }
            if successor === self {
                // No handoff: the focus observer already restored this view
                // between resign and this check. Treating it as a foreign
                // handoff would blur the input the user just focused.
                return
            }
            if successor === self.surfaceView {
                self.surfaceView?.imeCompositionDidHandoffToSurface()
            } else {
                self.forwardingMarkedText = ""
                self.surfaceView?.imeCompositionDidResign()
            }
        }
        return true
    }

    // MARK: NSTextInputClient (forwarding overrides)
    //
    // Every mutation is intercepted and mirrored to the Renderer; the local
    // text storage stays empty so the view remains invisible.

    override func insertText(_ string: Any, replacementRange: NSRange) {
        let text = (string as? NSAttributedString)?.string ?? (string as? String) ?? ""
        if swallowingCompositionCommit {
            // TSM commits the abandoned composition into the client while
            // the input context bounces; the cancel path drops it instead
            // of forwarding it as an insertion.
            forwardingMarkedText = ""
            forwardingMarkedSelection = NSRange(location: 0, length: 0)
            return
        }
        let hadMarkedText = !forwardingMarkedText.isEmpty
        forwardingMarkedText = ""
        // WeChat IME sometimes leaks the space that selected the candidate
        // into the committed string (a leading U+0020 before the candidate
        // text). A commit that ends an active composition never legitimately
        // starts with an ASCII space — Sogou and system Pinyin consume the
        // selection key — so drop it.
        if hadMarkedText, text.hasPrefix(" "), text.count > 1 {
            surfaceView?.sendInsertText(String(text.dropFirst()))
            return
        }
        surfaceView?.sendInsertText(text)
    }

    override func setMarkedText(
        _ string: Any,
        selectedRange selRange: NSRange,
        replacementRange: NSRange
    ) {
        let text = (string as? NSAttributedString)?.string ?? (string as? String) ?? ""
        forwardingMarkedText = text
        forwardingMarkedSelection = selRange
        surfaceView?.sendMarkedText(text, selectedRange: selRange)
    }

    override func unmarkText() {
        // Cancel composition remotely too; otherwise the Renderer keeps
        // showing the previously mirrored marked range.
        surfaceView?.sendMarkedText("", selectedRange: NSRange(location: 0, length: 0))
        forwardingMarkedText = ""
        forwardingMarkedSelection = NSRange(location: 0, length: 0)
    }

    /// Whether a system IME composition is currently in flight.
    var forwardingMarkedTextActive: Bool { !forwardingMarkedText.isEmpty }

    /// Aborts the in-flight TSM composition. Discarding the local marked
    /// state does not dismiss TSM's own session (synthetic Escape events go
    /// through `doCommand` instead of the input context, and would forward a
    /// spurious cancel to the Renderer), so tear the session down for real by
    /// bouncing the input context. Deactivation COMMITS the session into the
    /// client, which the cancel path swallows — the command's semantics are
    /// "discard the composition", not "commit it".
    func cancelCompositionForEditingCommand() {
        guard !forwardingMarkedText.isEmpty else { return }
        if let context = NSTextInputContext.current {
            swallowingCompositionCommit = true
            context.deactivate()
            context.activate()
            swallowingCompositionCommit = false
        }
        unmarkText()
    }

    override func selectedRange() -> NSRange {
        forwardingMarkedSelection
    }

    override func markedRange() -> NSRange {
        forwardingMarkedText.isEmpty
            ? NSRange(location: NSNotFound, length: 0)
            : NSRange(location: 0, length: (forwardingMarkedText as NSString).length)
    }

    override func hasMarkedText() -> Bool {
        !forwardingMarkedText.isEmpty
    }

    override func attributedSubstring(
        forProposedRange range: NSRange,
        actualRange: NSRangePointer?
    ) -> NSAttributedString? {
        guard !forwardingMarkedText.isEmpty, range.location != NSNotFound,
              let subrange = Range(
                NSRange(location: range.location, length: min(range.length, (forwardingMarkedText as NSString).length - range.location)),
                in: forwardingMarkedText
              )
        else {
            return nil
        }
        return NSAttributedString(string: String(forwardingMarkedText[subrange]))
    }

    override func validAttributesForMarkedText() -> [NSAttributedString.Key] {
        []
    }

    /// Anchors the candidate window at the remote caret's on-screen rect.
    override func firstRect(
        forCharacterRange range: NSRange,
        actualRange: NSRangePointer?
    ) -> NSRect {
        surfaceView?.caretScreenRect() ?? super.firstRect(forCharacterRange: range, actualRange: actualRange)
    }

    override func characterIndex(for point: NSPoint) -> Int {
        NSNotFound
    }
}
