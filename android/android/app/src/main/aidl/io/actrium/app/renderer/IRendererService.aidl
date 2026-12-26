package io.actrium.app.renderer;

import io.actrium.app.renderer.IRendererHost;
import io.actrium.app.renderer.IRendererCommitCallback;
import io.actrium.app.renderer.IRendererAdoptionCallback;

/**
 * Host -> renderer channel. One instance per renderer process slot.
 *
 * The host owns verification and trust; the renderer only ever receives
 * already-verified package bytes.
 *
 * Two guest presentation paths exist (see GuestPresentation):
 *  - API 33+: the tab is embedded in the host SurfaceView through
 *    SurfaceControlViewHost; attachTabEmbedded returns the renderer's
 *    SurfacePackage and the host calls setViewportEmbedded /
 *    surfaceRecreatedEmbedded.
 *  - below API 33: the tab lives in a window of the renderer process that
 *    belongs to the host Activity; the host calls attachTab, showTab,
 *    hideTab, setViewport, surfaceRecreated and setTabFocusable.
 */
interface IRendererService {
    /**
     * Creates (or reuses) the tab's view in this renderer (Activity window
     * path).
     *
     * @param x, y     Content-area position in host-window coordinates.
     * @param width, height Content-area size.
     * @param config carries "fingerprint" (publisher domain) and future
     *               per-origin settings.
     *         Blocking: the host must call this off its main thread.
     */
    void attachTab(String tabId, int x, int y, int width, int height, in Bundle config);

    /**
     * Creates (or reuses) the tab's view in an embedded
     * SurfaceControlViewHost (SurfacePackage path).
     *
     * @param hostToken The host SurfaceView's getHostToken().
     * @param config carries "fingerprint" (publisher domain) and future
     *               per-origin settings.
     * @return Bundle with "surfacePackage": SurfaceControlViewHost.SurfacePackage.
     *         Blocking: the host must call this off its main thread.
     */
    Bundle attachTabEmbedded(String tabId, IBinder hostToken, int width, int height, in Bundle config);

    /** Makes the tab's window visible at the given host-window position and
     *  size (Activity window path). [parentToken] is the host window's token
     *  (a View's getWindowToken() in the host Activity): the window is added
     *  as a child of that window. The host calls this on commit, after the
     *  attachment is current. */
    void showTab(String tabId, IBinder parentToken, int x, int y, int width, int height);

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

    /** Moves and resizes the tab's window to follow the host content area
     *  (layout changes, the keyboard). No-op for an unknown or hidden tab. */
    void setViewport(String tabId, int x, int y, int width, int height);

    /** Resizes the tab's embedded surface host (SurfacePackage path). */
    void setViewportEmbedded(String tabId, int width, int height);

    /** The host Activity was recreated and supplies its new window token: the
     *  renderer re-adds the tab's window to it. No-op for an unknown tab. */
    void surfaceRecreated(String tabId, IBinder parentToken, int x, int y, int width, int height);

    /** The host SurfaceView recreated its surface (SurfacePackage path): the
     *  tab's next settled Guest commit re-configures the embedded child. */
    oneway void surfaceRecreatedEmbedded(String tabId);

    /** Removes the tab's window (a blank tab, the start page or a WebView
     *  took over the content area). The Guest keeps running. */
    oneway void hideTab(String tabId);

    /** Whether the tab's window takes window focus and the IME. The host
     *  turns it off while one of its own fields (the address bar) is being
     *  edited, so those get the keyboard and the window keeps showing the
     *  Guest behind them. No-op for an unknown or hidden tab. */
    void setTabFocusable(String tabId, boolean focusable);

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
}
