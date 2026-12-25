package io.actrium.app.renderer

/** Bundle keys shared by the Renderer's Guest IME request and the Host's
 *  editor proxy (see IRendererHost.requestGuestImeProxy). */
internal object GuestImeContract {
    const val KEY_INPUT_TYPE = "inputType"
    const val KEY_IME_OPTIONS = "imeOptions"
    const val KEY_SINGLE_LINE = "singleLine"
    const val KEY_TEXT = "text"
    const val KEY_SELECTION_START = "selectionStart"
    const val KEY_SELECTION_END = "selectionEnd"
    const val KEY_SESSION_ID = "sessionId"
    /** False when the renderer's own IME path serves the field (native
     *  keyboards work); true when the Host editor must provide the input. */
    const val KEY_HOST_IME_NEEDED = "hostImeNeeded"
    /** True only when the report follows the user's tap on the field. An
     *  automatic focus restore must never take the IME from the address bar. */
    const val KEY_FROM_TAP = "fromTap"
}
