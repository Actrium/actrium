package io.actrium.app.renderer;

import android.os.ParcelFileDescriptor;

/** Renderer -> host callbacks (guest lifecycle, capability requests). */
interface IRendererHost {
    void onGuestReady(String tabId);
    void onGuestError(String tabId, String message);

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
