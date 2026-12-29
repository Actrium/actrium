package io.actrium.app.renderer;

import android.os.ParcelFileDescriptor;

/** Renderer -> host callbacks (guest lifecycle, capability requests). */
interface IRendererHost {
    void onGuestReady(String tabId);
    void onGuestError(String tabId, String message);

    /** The user touched the tab's window. The host uses it to leave states
     *  in which the Guest's window is kept from taking focus, such as editing
     *  the address bar, so that the touch reaches the Guest as expected.
     *  Asynchronous: sent once per touch, when it goes down. */
    oneway void onGuestWindowTouched(String tabId);

    /** The user pressed Back while the tab's window held window focus. The
     *  Guest's window is its own window, so the system hands Back to it
     *  rather than to the host; the host runs its normal Back handling
     *  (history, closing the app) in response. Asynchronous. */
    oneway void onGuestWindowBack(String tabId);

    /** The fd contains a UTF-8 JSON input and is closed by the host. */
    void onCapabilityRequest(
        String tabId,
        String frontRevision,
        String requestId,
        String moduleId,
        String method,
        in ParcelFileDescriptor payloadFd
    );
}
