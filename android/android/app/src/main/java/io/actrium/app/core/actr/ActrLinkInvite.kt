package io.actrium.app.core.actr

import android.net.Uri
import org.json.JSONObject

/**
 * Invite code carried in an `actr://` link's `args` query parameter — the
 * Android counterpart of the macOS ActrLinkInvite.
 *
 * `args` holds a percent-encoded JSON object such as `{"invite":"ri_…"}`.
 * The invite is a single-use secret, so [strippingInviteArgs] removes the
 * parameter before an address reaches the address bar, history, or any saved
 * state: the link must not outlive the redemption that consumed it.
 */
object ActrLinkInvite {

    private const val ARGS_NAME = "args"
    private const val INVITE_KEY = "invite"

    /** Invite carried in [uri], or null when the link has none usable. */
    fun invite(uri: String): String? {
        val args = firstArgsValue(uri) ?: return null
        val invite = runCatching { JSONObject(args).optString(INVITE_KEY) }.getOrNull()
            ?.trim()
        return invite?.takeIf { it.isNotEmpty() }
    }

    /**
     * [uri] without its `args` parameter; other parameters are preserved
     * byte-for-byte (only the query is rebuilt, untouched pairs keep their
     * original encoding). Returns null when the link cannot be parsed —
     * a link that cannot be parsed cannot supply a safe address.
     */
    fun strippingInviteArgs(uri: String): String? {
        val queryStart = uri.indexOf('?')
        if (queryStart < 0) return uri
        val base = uri.substring(0, queryStart)
        // Validate the base parses as an actr URI at all.
        if (runCatching { Uri.parse(base) }.isFailure) return null
        val fragmentStart = uri.indexOf('#', queryStart)
        val query = if (fragmentStart >= 0) uri.substring(queryStart + 1, fragmentStart)
        else uri.substring(queryStart + 1)
        val fragment = if (fragmentStart >= 0) uri.substring(fragmentStart) else ""
        if (query.isEmpty()) return uri
        val pairs = query.split('&')
        if (pairs.none { pairName(it) == ARGS_NAME }) return uri
        val remaining = pairs.filter { pairName(it) != ARGS_NAME }
        return if (remaining.isEmpty()) base + fragment
        else base + "?" + remaining.joinToString("&") + fragment
    }

    /** Only the first `args` item counts, matching query-string precedence. */
    private fun firstArgsValue(uri: String): String? {
        val queryStart = uri.indexOf('?')
        if (queryStart < 0) return null
        val fragmentStart = uri.indexOf('#', queryStart)
        val query = if (fragmentStart >= 0) uri.substring(queryStart + 1, fragmentStart)
        else uri.substring(queryStart + 1)
        for (pair in query.split('&')) {
            if (pairName(pair) == ARGS_NAME) {
                val eq = pair.indexOf('=')
                if (eq < 0) return null
                return runCatching {
                    Uri.decode(pair.substring(eq + 1))
                }.getOrNull()
            }
        }
        return null
    }

    /** The pair's name, percent-decoded for comparison (value untouched). */
    private fun pairName(pair: String): String {
        val eq = pair.indexOf('=')
        val raw = if (eq < 0) pair else pair.substring(0, eq)
        return runCatching { Uri.decode(raw) }.getOrDefault(raw)
    }
}
