package io.actrium.app.home

import java.util.concurrent.ConcurrentHashMap

/** Tracks the loaded Front revision and renderer attachment allowed to use
 *  Host capabilities. Revision checks authorize Guest requests; attachment
 *  checks prevent delayed process callbacks from affecting a cached reattach. */
class FrontRevisionRegistry {
    data class Registration(
        val tabId: String,
        val frontRevision: String,
        val attachmentId: String,
    )

    private val registrations = ConcurrentHashMap<String, Registration>()

    fun activate(tabId: String, frontRevision: String, attachmentId: String) {
        require(frontRevision.isNotEmpty()) { "The Front revision is missing" }
        require(attachmentId.isNotEmpty()) { "The renderer attachment ID is missing" }
        registrations[tabId] = Registration(tabId, frontRevision, attachmentId)
    }

    fun registration(tabId: String): Registration? = registrations[tabId]

    /** Restores a failed replacement's predecessor without overwriting a newer
     *  registration that may have been activated in the meantime. */
    fun restoreIfAbsent(registration: Registration) {
        registrations.putIfAbsent(registration.tabId, registration)
    }

    fun isCurrent(tabId: String, frontRevision: String): Boolean =
        registrations[tabId]?.frontRevision == frontRevision

    fun closeIfCurrent(tabId: String, frontRevision: String): Boolean {
        val current = registrations[tabId] ?: return false
        return current.frontRevision == frontRevision && registrations.remove(tabId, current)
    }

    fun closeAttachmentIfCurrent(tabId: String, frontRevision: String, attachmentId: String): Boolean {
        val current = registrations[tabId] ?: return false
        return current.frontRevision == frontRevision && current.attachmentId == attachmentId &&
            registrations.remove(tabId, current)
    }

    fun closeTabs(tabIds: Set<String>) {
        registrations.entries.removeIf { it.key in tabIds }
    }

    fun clear() {
        registrations.clear()
    }
}
