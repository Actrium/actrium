package io.actrium.app.renderer

/** Tracks adoption order for one tab. Binder may deliver different callback
 *  nodes out of order, so only a reply newer than the latest published
 *  adoption may replace the Host owner. All calls are serialized by the
 *  owning slot lock. */
internal class AdoptionPublicationTracker {
    private var nextSequence = 0L
    private var publishedSequence = 0L

    fun next(): Long = ++nextSequence

    fun shouldPublish(sequence: Long): Boolean = sequence > publishedSequence

    fun markPublished(sequence: Long) {
        publishedSequence = maxOf(publishedSequence, sequence)
    }
}
