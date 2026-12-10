package io.actrium.app.core.actr

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest

/**
 * Persistent Realm trust, the Android counterpart of the macOS
 * RealmFrontTrustStore + RealmProfileStore preferences.
 *
 * Files live under `files/realm-trust/`, one per record, named
 * `<kind>-<sha256(name)>.json` exactly like macOS so the two platforms stay
 * conceptually interchangeable:
 *
 *  - authority: {pins, signedKeys, signingKeys, signingKeyIds}   (per domain)
 *  - profile:   {documents[], signingKeys, packageDigestPins, sequence}  (per realm name)
 *  - publisher: {body, pins}                                     (per domain)
 *
 * Trust survives restarts and is intentionally separate from any evictable
 * package cache.
 */
class RealmTrustStore(context: Context) {

    private val root = File(context.filesDir, "realm-trust")

    // ---- authority ----

    data class AuthorityState(
        val pins: String?,
        val signedKeys: String?,
        val signingKeys: String?,
        val signingKeyIds: List<String>,
    )

    fun readAuthority(domain: String): AuthorityState? =
        readJson("authority", domain)?.let { json ->
            AuthorityState(
                pins = json.optStringOrNull("pins"),
                signedKeys = json.optStringOrNull("signedKeys"),
                signingKeys = json.optStringOrNull("signingKeys"),
                signingKeyIds = json.optJSONArray("signingKeyIds")?.let { array ->
                    (0 until array.length()).mapNotNull { array.optString(it).takeIf(String::isNotEmpty) }
                } ?: emptyList(),
            )
        }

    fun saveAuthority(
        domain: String,
        pins: String,
        signedKeys: String,
        signingKeys: String,
        signingKeyIds: List<String>,
    ) {
        val json = JSONObject()
            .put("pins", pins)
            .put("signedKeys", signedKeys)
            .put("signingKeys", signingKeys)
            .put("signingKeyIds", JSONArray(signingKeyIds))
        write("authority", domain, json)
    }

    // ---- realm profile ----

    data class ProfileState(
        val realmName: String,
        val documents: List<String>,
        val signingKeys: String?,
        val packageDigestPins: Map<String, Map<String, String>>,
        val sequence: String?,
        /** True when the baseline survived an authority signer revocation
         *  (macOS `authorityFallback`); enables the profile fallback path. */
        val authorityFallback: Boolean,
    )

    fun readProfile(realmName: String): ProfileState? =
        readJson("profile", realmName)?.let { json ->
            val documents = json.optJSONArray("documents")?.let { array ->
                (0 until array.length()).mapNotNull { array.optString(it).takeIf(String::isNotEmpty) }
            } ?: return null
            val pins = json.optJSONObject("packageDigestPins")?.let { pinsJson ->
                pinsJson.keys().asSequence().associateWith { signer ->
                    val inner = pinsJson.optJSONObject(signer) ?: return@associateWith emptyMap()
                    inner.keys().asSequence().associateWith { type ->
                        inner.optString(type)
                    }.filterValues { it.isNotEmpty() }
                }
            } ?: emptyMap()
            ProfileState(
                realmName = json.optStringOrNull("realmName") ?: realmName,
                documents = documents,
                signingKeys = json.optStringOrNull("signingKeys"),
                packageDigestPins = pins,
                sequence = json.optStringOrNull("sequence"),
                authorityFallback = json.optBoolean("authorityFallback", false),
            )
        }

    /** All cached Realm Profiles of one authority domain (signer revocation
     *  reconciliation iterates these, like macOS's realmKeyPrefix scan). */
    fun profilesForDomain(domain: String): List<ProfileState> {
        if (!root.isDirectory) return emptyList()
        val files = root.listFiles { f ->
            f.name.startsWith("profile-") && f.name.endsWith(".json")
        } ?: return emptyList()
        val suffix = "@$domain"
        return files.mapNotNull { file ->
            val json = runCatching { JSONObject(file.readText()) }.getOrNull() ?: return@mapNotNull null
            val name = json.optString("realmName").takeIf { it.isNotEmpty() } ?: return@mapNotNull null
            if (!name.endsWith(suffix)) return@mapNotNull null
            readProfile(name)
        }
    }

    fun deleteProfile(realmName: String) {
        file("profile", realmName).delete()
    }

    fun saveProfile(
        realmName: String,
        documents: List<String>,
        signingKeys: String,
        packageDigestPins: Map<String, Map<String, String>>,
        sequence: String?,
        authorityFallback: Boolean = false,
    ) {
        val pinsJson = JSONObject()
        for ((signer, byType) in packageDigestPins) {
            val inner = JSONObject()
            for ((type, digest) in byType) inner.put(type, digest)
            pinsJson.put(signer, inner)
        }
        val json = JSONObject()
            .put("realmName", realmName)
            .put("documents", JSONArray(documents))
            .put("signingKeys", signingKeys)
            .put("packageDigestPins", pinsJson)
        if (sequence != null) json.put("sequence", sequence)
        if (authorityFallback) json.put("authorityFallback", true)
        write("profile", realmName, json)
    }

    // ---- publisher ----

    data class PublisherState(val body: String?, val pins: String?)

    fun readPublisher(domain: String): PublisherState? =
        readJson("publisher", domain)?.let { json ->
            PublisherState(
                body = json.optStringOrNull("body"),
                pins = json.optStringOrNull("pins"),
            )
        }

    fun savePublisher(domain: String, body: String, pins: String) {
        write("publisher", domain, JSONObject().put("body", body).put("pins", pins))
    }

    // ---- files ----

    private fun readJson(kind: String, name: String): JSONObject? {
        val file = file(kind, name)
        if (!file.isFile) return null
        return runCatching { JSONObject(file.readText()) }.getOrNull()
    }

    private fun write(kind: String, name: String, json: JSONObject) {
        val file = file(kind, name)
        file.parentFile?.mkdirs()
        val tmp = File(file.parentFile, "${file.name}.tmp")
        tmp.writeText(json.toString())
        if (!tmp.renameTo(file)) {
            file.writeText(json.toString())
            tmp.delete()
        }
    }

    private fun file(kind: String, name: String): File {
        val digest = MessageDigest.getInstance("SHA-256")
            .digest(name.toByteArray(Charsets.UTF_8))
            .joinToString("") { "%02x".format(it) }
        return File(root, "$kind-$digest.json")
    }

    private fun JSONObject.optStringOrNull(key: String): String? =
        if (has(key) && !isNull(key)) optString(key).takeIf { it.isNotEmpty() } else null
}
