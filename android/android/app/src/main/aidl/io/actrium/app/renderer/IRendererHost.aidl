package io.actrium.app.renderer;

/** Renderer -> host callbacks (guest lifecycle, capability requests). */
interface IRendererHost {
    void onGuestReady(String tabId);
    void onGuestError(String tabId, String message);
}
