package io.actrium.app.home

import org.json.JSONArray
import org.json.JSONObject

/**
 * What the displayed page says about its transport security. Mirrors the
 * macOS `TabSecurityState` and the Windows `BrowserTabSecurityState`: the
 * address-bar capsule and the page menu's first row draw the same verdicts.
 */
internal enum class TabSecurityState {
    /** Address bar only: the tab is displaying an error page. */
    Unavailable,

    /** A built-in page, or an HTTPS document carrying only secure content. */
    Trusted,

    /** HTTPS that still pulls in insecure content. */
    Fair,

    /** Plain HTTP. */
    Warning,

    /** An authenticated ACTR endpoint has a red precheck. */
    Danger,

    /** Nothing settled yet, or the address carries no verdict. */
    Unknown,
    ;

    companion object {
        /** Verdict from the address scheme plus the web view's mixed-content answer. */
        fun resolve(address: String?, hasOnlySecureContent: Boolean?): TabSecurityState =
            when (schemeOf(address)) {
                "https" -> when (hasOnlySecureContent) {
                    null -> Unknown
                    true -> Trusted
                    false -> Fair
                }
                "http" -> Warning
                else -> Unknown
            }
    }
}

/** Lowercase scheme of [address]; null when there is no `scheme:` prefix. */
internal fun schemeOf(address: String?): String? {
    val trimmed = address?.trim().orEmpty()
    val separator = trimmed.indexOf(':')
    if (separator <= 0) return null
    return trimmed.substring(0, separator).lowercase()
}

/**
 * The Verifier answer behind a tab's badge (macOS `RealmAssurance`).
 *
 * The Service returns the application health plus one row per Actr. Only the
 * tab's own Front and Service rows decide the badge: a current red precheck
 * makes it [TabSecurityState.Danger]; two current controlled endpoints seal
 * it, with a precheck-controlled one keeping it [TabSecurityState.Fair];
 * anything else is [TabSecurityState.Unknown].
 */
internal class RealmAssurance private constructor(
    private val endpoints: List<Endpoint>,
) {
    private class Endpoint(val state: TabSecurityState, val validUntilMs: Long)

    /** The verdict for the rows still valid at [nowMs]. */
    fun stateAt(nowMs: Long): TabSecurityState {
        val current = endpoints.filter { it.validUntilMs > nowMs }.map { it.state }
        if (current.contains(TabSecurityState.Danger)) return TabSecurityState.Danger
        if (current.size != 2) return TabSecurityState.Unknown
        if (current.any { it != TabSecurityState.Trusted && it != TabSecurityState.Fair }) {
            return TabSecurityState.Unknown
        }
        return if (current.contains(TabSecurityState.Fair)) {
            TabSecurityState.Fair
        } else {
            TabSecurityState.Trusted
        }
    }

    companion object {
        /**
         * Reads the Verifier's `{application, rows}` payload, keeping only the
         * rows for this tab's Front and Service. A row only counts when the
         * Verifier signed a state digest with an expiry: a status without
         * proof, or one that already expired, carries no verdict.
         */
        fun parse(json: String, front: String, service: String): RealmAssurance {
            val rows = JSONObject(json).optJSONArray("rows") ?: JSONArray()
            val endpoints = (0 until rows.length()).mapNotNull { index ->
                val row = rows.optJSONObject(index) ?: return@mapNotNull null
                val actrId = row.optString("actrId")
                if (actrId != front && actrId != service) return@mapNotNull null
                if (row.optString("stateDigestHex").isEmpty()) return@mapNotNull null
                if (!row.has("validUntilMs") || row.isNull("validUntilMs")) return@mapNotNull null
                Endpoint(
                    state = when (row.optString("status")) {
                        "CONTROLLED" -> TabSecurityState.Trusted
                        "PRECHECK_CONTROLLED" -> TabSecurityState.Fair
                        "UNCONTROLLED" -> TabSecurityState.Danger
                        else -> TabSecurityState.Unknown
                    },
                    validUntilMs = row.optLong("validUntilMs"),
                )
            }
            return RealmAssurance(endpoints)
        }
    }
}

/**
 * Pure rules for the address-bar security capsule and the page menu's first
 * row (macOS `Tab.securityBadgeState` and `BrowserViewModel.openDiscovery`).
 */
internal object TabSecurityPolicy {

    /**
     * The badge verdict for the tab whose address is [address], with
     * [assurance] being the Verifier verdict cached for that tab.
     *
     * The content type comes from the address, matching how this shell routes
     * tabs: built-in `about:` pages are trusted, a web page follows its scheme,
     * and an ACTR application shows its Verifier answer until one arrives.
     */
    fun state(address: String?, assurance: TabSecurityState?): TabSecurityState =
        when (address?.let(AddressEntry::parse)) {
            is AddressEntry.System -> TabSecurityState.Trusted
            is AddressEntry.Web -> TabSecurityState.resolve(
                address,
                // The WebView exposes no per-page mixed-content answer, but its
                // default MIXED_CONTENT_NEVER_ALLOW policy refuses insecure
                // subresources, so an https document renders only secure content.
                hasOnlySecureContent = true,
            )
            is AddressEntry.Realm -> assurance ?: TabSecurityState.Unknown
            else -> TabSecurityState.Unknown
        }

    /** Whether [address] names an ACTR application the Discovery page can inspect. */
    fun canOpenDiscovery(address: String?): Boolean =
        address?.let(AddressEntry::parse) is AddressEntry.Realm

    /** The Discovery page opened for [tabId] (macOS `openDiscovery`). */
    fun discoveryAddress(tabId: String): String =
        "${SystemPage.ActrDiscovery.aboutUrl}/$tabId"
}
