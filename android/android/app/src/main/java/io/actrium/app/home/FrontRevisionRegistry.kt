package io.actrium.app.home

import java.util.concurrent.ConcurrentHashMap

/** Tracks the loaded Front revision that is allowed to use Host capabilities. */
class FrontRevisionRegistry {
    private val revisions = ConcurrentHashMap<String, String>()

    fun activate(tabId: String, frontRevision: String) {
        require(frontRevision.isNotEmpty()) { "The Front revision is missing" }
        revisions[tabId] = frontRevision
    }

    fun isCurrent(tabId: String, frontRevision: String): Boolean =
        revisions[tabId] == frontRevision

    fun closeIfCurrent(tabId: String, frontRevision: String): Boolean =
        revisions.remove(tabId, frontRevision)

    fun closeTabs(tabIds: Set<String>) {
        revisions.entries.removeIf { it.key in tabIds }
    }

    fun clear() {
        revisions.clear()
    }
}
