package io.actrium.app.renderer;

import android.os.Bundle;
import android.os.ParcelFileDescriptor;

/** Renderer -> host callbacks (guest lifecycle, capability requests). */
interface IRendererHost {
    void onGuestReady(String tabId);
    void onGuestError(String tabId, String message);

    /**
     * A Guest text field gained focus and asked its own (embedded) IME path
     * to show the keyboard. Some ROMs bind the request but never put the
     * keyboard on screen; the Host checks its window insets and, when the IME
     * really stayed away, serves the field from an invisible editor in the
     * Activity window instead, mirroring edits back through
     * IRendererService.applyGuestImeState.
     *
     * config carries the focused field's inputType, imeOptions, singleLine,
     * text, selectionStart, selectionEnd and sessionId. The Host echoes the
     * sessionId on every applyGuestImeState/performGuestImeAction reply so a
     * report racing a focus move in the Guest cannot edit the wrong field.
     */
    oneway void requestGuestImeProxy(String tabId, in Bundle config);

    /** The Guest's text field lost focus; dismiss the Host editor and the
     *  keyboard. No-op when this tab does not own the proxy. */
    oneway void dismissGuestImeProxy(String tabId);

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
