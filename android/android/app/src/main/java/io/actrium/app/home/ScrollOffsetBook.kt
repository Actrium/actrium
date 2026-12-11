package io.actrium.app.home

import org.json.JSONObject

data class ScrollOffset(val x: Double, val y: Double) {
    val isFinite: Boolean get() = x.isFinite() && y.isFinite()
}

/** Bounded LRU of per-container scroll offsets for one guest tab. */
class ScrollOffsetBook(
    initial: Map<String, ScrollOffset> = emptyMap(),
    private val maxContainers: Int = MAX_CONTAINERS,
) {
    private val offsets = object : LinkedHashMap<String, ScrollOffset>(16, 0.75f, true) {}

    init {
        initial.forEach { (containerId, offset) -> put(containerId, offset) }
    }

    val size: Int get() = offsets.size

    operator fun get(containerId: String): ScrollOffset? = offsets[containerId]

    /** Returns true when a valid offset changed the stored value, evicting the eldest entry past [maxContainers]. */
    fun put(containerId: String, offset: ScrollOffset): Boolean {
        if (!isValidContainerId(containerId) || !offset.isFinite) return false
        val changed = offsets[containerId] != offset
        offsets[containerId] = offset
        while (offsets.size > maxContainers) {
            val eldest = offsets.entries.iterator().next()
            offsets.remove(eldest.key)
        }
        return changed
    }

    fun snapshot(): Map<String, ScrollOffset> = LinkedHashMap(offsets)

    fun toJson(): JSONObject = JSONObject().apply {
        offsets.forEach { (containerId, offset) ->
            put(containerId, JSONObject().put("x", offset.x).put("y", offset.y))
        }
    }

    companion object {
        const val MAX_CONTAINERS = 32
        const val MAX_KEY_LENGTH = 128

        fun isValidContainerId(value: String): Boolean =
            value.isNotBlank() && value.length <= MAX_KEY_LENGTH

        fun fromJson(json: JSONObject?): ScrollOffsetBook {
            val book = ScrollOffsetBook()
            if (json == null) return book
            json.keys().forEach { key ->
                val value = json.optJSONObject(key) ?: return@forEach
                val x = value.optDouble("x", Double.NaN)
                val y = value.optDouble("y", Double.NaN)
                book.put(key, ScrollOffset(x, y))
            }
            return book
        }
    }
}
