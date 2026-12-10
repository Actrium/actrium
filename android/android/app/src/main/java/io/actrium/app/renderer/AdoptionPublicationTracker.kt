package io.actrium.app.renderer

/** Tracks adoption order for one tab. Binder may deliver different callback
 *  nodes out of order, so only a reply newer than the latest published
 *  adoption may replace the Host owner. All calls are serialized by the
 *  owning slot lock. */
internal class AdoptionPublicationTracker {
    private var nextSequence = 0L
    private var publishedSequence = 0L
    private var uncertainSequence = 0L

    fun next(): Long = ++nextSequence

    fun shouldPublish(sequence: Long): Boolean =
        sequence > publishedSequence && sequence >= uncertainSequence

    fun markAdoptionUncertain(sequence: Long) {
        uncertainSequence = maxOf(uncertainSequence, sequence)
    }

    fun shouldInvalidateFailedAttachment(): Boolean = uncertainSequence > 0L

    fun markPublished(sequence: Long) {
        publishedSequence = maxOf(publishedSequence, sequence)
        if (sequence >= uncertainSequence) uncertainSequence = 0L
    }
}

/** Returns true only for the exact pending-attachment instance that started
 *  an adoption, with no other pending attachment for the same tab. Sequence
 *  numbers alone cannot distinguish a closed tab from a reopened tab whose
 *  renderer and publication tracker have been reused. */
internal fun isCurrentAdoptionAttachment(
    expected: Any,
    current: Any?,
    hasOtherPendingAttachment: Boolean = false,
): Boolean = expected === current && !hasOtherPendingAttachment
