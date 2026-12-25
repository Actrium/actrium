package io.actrium.app.renderer;

import io.actrium.app.renderer.IRendererHost;
import io.actrium.app.renderer.IRendererCommitCallback;
import io.actrium.app.renderer.IRendererAdoptionCallback;

/**
 * Host -> renderer channel. One instance per renderer process slot.
 *
 * The host owns verification and trust; the renderer only ever receives
 * already-verified package bytes. UI is embedded through
 * SurfaceControlViewHost: attachTab returns the renderer's SurfacePackage,
 * which the host attaches to its SurfaceView via setChildSurfacePackage.
 */
interface IRendererService {
    /**
     * Creates (or reuses) the tab's view in this renderer.
     *
     * @param hostToken SurfaceView.getHostToken() from the host's content area.
     * @param config carries "fingerprint" (publisher domain) and future
     *               per-origin settings.
     * @return Bundle with "surfacePackage": SurfaceControlViewHost.SurfacePackage.
     *         Blocking: the host must call this off its main thread.
     */
    Bundle attachTab(String tabId, IBinder hostToken, int width, int height, in Bundle config);

    /**
     * Feeds a verified .actr package to the tab. The fd is positioned at 0;
     * the renderer receives its own dup and closes it after reading. The
     * caller closes its descriptor once the call returns. Returns null after
     * the package is staged, or an error message before the tab is committed.
     * Staging does not replace the currently mounted Guest.
     */
    String loadPackage(String tabId, in ParcelFileDescriptor packageFd, String profileJson, String frontRevision, String attachmentId);

    /**
     * Stages a built-in system page (about:history, about:bookmarks, ...)
     * without a Guest package. The next commitPackage mounts ActriumGuestHost
     * with this profileJson so it can render the shared RN system component.
     */
    String stageSystemPage(String tabId, String profileJson, String frontRevision, String attachmentId);

    /** Commits only this attachment's staged package on the renderer main
     *  thread: the candidate Guest mounts in its own root view while the
     *  displayed view keeps running, so a superseded commit never disturbs
     *  the live Guest. Asynchronous: the result (null on success or an
     *  error) arrives through [callback], so the Host never blocks its own
     *  main thread on the renderer's mount work. */
    oneway void commitPackage(String tabId, String attachmentId, IRendererCommitCallback callback);

    /** Swaps the committed candidate into the tab's stable surface container
     *  and releases the previous view. The Host calls this only after the
     *  attachment has been validated as current. Asynchronous: [callback]
     *  confirms that this attachment's candidate is displayed, or reports the
     *  adoption error; the Host must keep the old owner until that reply. */
    oneway void adoptCommittedPackage(String tabId, String attachmentId, IRendererAdoptionCallback callback);

    /** Discards a staged replacement whose navigation was superseded. */
    oneway void discardPackage(String tabId, String attachmentId);

    void setViewport(String tabId, int width, int height);

    /**
     * The host's SurfaceView lost and recreated its surface (an overlay
     * Activity such as the file picker came and went). Marks the tab so the
     * Guest Host's settle repaint, or a bounded fallback, re-configures the
     * embedded child; see EmbeddedSurfaceRecovery. No-op for an unknown tab.
     */
    oneway void surfaceRecreated(String tabId);

    /**
     * Renders the tab's view hierarchy into a PNG thumbnail, downscaled to
     * at most maxWidth pixels wide. The host cannot screenshot the embedded
     * surface (PixelCopy misses cross-process child surfaces), so the
     * renderer draws its own view. Returns an fd with the PNG bytes (closed
     * by the host), or null when the tab is unknown or has no size yet.
     */
    ParcelFileDescriptor captureTab(String tabId, int maxWidth);

    void closeTab(String tabId);

    /** Synchronously closes a tab whose adoption outcome is uncertain. The
     *  Host calls this off its main thread before reporting INVALIDATED. */
    void invalidateTab(String tabId);

    void registerHost(IRendererHost host);

    /** Resolves a pending renderer Promise. The fd contains UTF-8 JSON on
     *  success or a UTF-8 error message on failure and is closed by renderer. */
    void resolveCapability(String requestId, boolean success, in ParcelFileDescriptor payloadFd);

    /** Emits an origin-scoped asynchronous event to renderer JS. The
     *  [frontRevision] scope is the host's currently committed revision for
     *  the tab; roots running another revision ignore the event, so a
     *  committed candidate and the still-displayed guest cannot both react
     *  to one broadcast. Empty when no revision committed yet (reaches every
     *  root). */
    void emitGuestEvent(String tabId, String frontRevision, String eventName, in ParcelFileDescriptor payloadFd);

    /**
     * Mirrors the Host IME proxy's editor state into the Guest's focused text
     * field. [sessionId] echoes the value carried by requestGuestImeProxy, so
     * a report that was in flight while focus moved to another field cannot
     * overwrite that field's text. The renderer applies the text and selection
     * to the native field, so the Guest's JS sees the same edits it would get
     * from its own keyboard. The IME's composing underline is host-local (the
     * public framework API cannot mark a sub-range as composing); the composed
     * text itself arrives as ordinary text.
     */
    oneway void applyGuestImeState(String tabId, int sessionId, String text, int selectionStart, int selectionEnd);

    /** Delivers the Host IME proxy's editor action (IME_ACTION_*) to the
     *  Guest's focused text field, driving onSubmitEditing and blur. */
    oneway void performGuestImeAction(String tabId, int sessionId, int actionId);

    /** Clears the Guest text-field focus when the Host proxy is dismissed, so
     *  the Guest's JS sees the same blur it would get from its own keyboard. */
    oneway void blurGuestTextInput(String tabId);

    /**
     * The Host just displayed [tabId]. A Guest field that auto-focused while
     * the tab was still off screen reported before the Host could accept it;
     * this asks the renderer to report it again if it still has focus.
     */
    oneway void refreshGuestImeOffer(String tabId);

    /**
     * The Host's native cursor color: the Activity theme's
     * colorControlActivated, the exact value the address bar's EditText uses
     * for its cursor. The renderer's self-drawn Guest caret paints with it so
     * the two carets match.
     */
    oneway void setGuestImeCaretColor(String tabId, int color);
}
