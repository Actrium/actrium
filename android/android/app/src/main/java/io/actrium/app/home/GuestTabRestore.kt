package io.actrium.app.home

import org.json.JSONObject

/** Pure helpers for carrying saved scroll offsets across guest loads. */
internal object GuestTabRestore {
    /** A disk-restored tab of the same address keeps its saved offsets;
     *  reloading a live tab or navigating elsewhere starts at the top. */
    fun offsetsForLoad(
        existingAddress: String?,
        existingIsLoaded: Boolean,
        existingOffsets: ScrollOffsetBook?,
        targetAddress: String,
    ): ScrollOffsetBook? =
        existingOffsets?.takeIf { !existingIsLoaded && existingAddress == targetAddress }

    fun profileWithOffsets(profileJson: String, scrollOffsets: ScrollOffsetBook): String =
        JSONObject(profileJson).put("scrollOffsets", scrollOffsets.toJson()).toString()
}
