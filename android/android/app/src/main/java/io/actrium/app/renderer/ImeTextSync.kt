package io.actrium.app.renderer

/** The changed middle between the Guest field's current text and the Host
 *  editor's incoming text, in both strings. [start] is the common prefix
 *  length, [currentEnd] the end of the replaced range in the current text and
 *  [incomingEnd] the end of the replacement in the incoming text. */
internal data class ImeTextReplacement(
    val start: Int,
    val currentEnd: Int,
    val incomingEnd: Int,
)

/**
 * Text-merge policy between the Host IME proxy and the Renderer's focused
 * Guest field. Kept pure so the offset math is unit tested on the JVM.
 */
internal object ImeTextSync {
    /** The smallest replacement that turns [current] into [incoming], or null
     *  when they already match. Replacing only the changed middle keeps the
     *  unaffected text (and the spans attached to it) intact instead of
     *  rewriting the whole field on every keystroke. */
    fun replacement(current: String, incoming: String): ImeTextReplacement? {
        if (current == incoming) return null
        val overlap = minOf(current.length, incoming.length)
        var prefix = 0
        while (prefix < overlap && current[prefix] == incoming[prefix]) prefix++
        // The suffix may not reach into the prefix on either side.
        var suffix = 0
        while (
            suffix < overlap - prefix &&
            current[current.length - 1 - suffix] == incoming[incoming.length - 1 - suffix]
        ) {
            suffix++
        }
        return ImeTextReplacement(
            start = prefix,
            currentEnd = current.length - suffix,
            incomingEnd = incoming.length - suffix,
        )
    }
}
