package io.actrium.app.core.actr

import android.content.Context
import android.util.Base64
import io.actrium.app.BuildConfig
import io.actrium.app.core.log.AppLog
import org.json.JSONArray
import java.io.File

/**
 * Trusted publisher keys for local .actr package verification.
 *
 * Mirrors the macOS ActrPackageTrustStore:
 *  - `files/trusted-keys.json` — manually installed trust store
 *    (equivalent of Application Support/Actrium/trusted-keys.json);
 *  - `files/dev-key.json` — the `actr pkg keygen` development keychain,
 *    trusted in DEBUG builds only. Any local process can write app files on
 *    a rooted/debuggable device, so trusting it in release would bypass
 *    signature verification.
 *
 * File format (same as macOS): a JSON array of objects
 * `[{"public_key": "<base64 32-byte Ed25519>", "key_id": "<optional>"}]`.
 */
class ActrPackageTrustStore(private val context: Context) {

    data class TrustedKey(
        val publicKey: ByteArray,
        val keyId: String?,
        val origin: String,
    ) {
        override fun equals(other: Any?): Boolean =
            other is TrustedKey && other.publicKey.contentEquals(publicKey)

        override fun hashCode(): Int = publicKey.contentHashCode()
    }

    fun trustedKeys(): List<TrustedKey> {
        val keys = LinkedHashSet<TrustedKey>()
        keys += load(File(context.filesDir, TRUSTED_KEYS_FILE))
        if (BuildConfig.DEBUG) {
            keys += load(File(context.filesDir, DEV_KEY_FILE))
        }
        return keys.toList()
    }

    private fun load(file: File): List<TrustedKey> {
        if (!file.isFile) return emptyList()
        return try {
            val entries = JSONArray(file.readText())
            (0 until entries.length()).mapNotNull { index ->
                val entry = entries.optJSONObject(index) ?: return@mapNotNull null
                val base64 = entry.optString("public_key").takeIf { it.isNotEmpty() }
                    ?: return@mapNotNull null
                val keyBytes = runCatching { Base64.decode(base64, Base64.DEFAULT) }
                    .getOrNull() ?: return@mapNotNull null
                if (keyBytes.size != ED25519_PUBLIC_KEY_BYTES) {
                    AppLog.w(TAG) { "ignoring ${file.name}[$index]: key is ${keyBytes.size} bytes, expected $ED25519_PUBLIC_KEY_BYTES" }
                    return@mapNotNull null
                }
                TrustedKey(
                    publicKey = keyBytes,
                    keyId = entry.optString("key_id").takeIf { it.isNotEmpty() },
                    origin = file.name,
                )
            }
        } catch (e: Exception) {
            AppLog.w(TAG) { "failed to parse ${file.absolutePath}: ${e.message}" }
            emptyList()
        }
    }

    companion object {
        private const val TAG = "ActrPackageTrustStore"
        private const val TRUSTED_KEYS_FILE = "trusted-keys.json"
        private const val DEV_KEY_FILE = "dev-key.json"
        private const val ED25519_PUBLIC_KEY_BYTES = 32
    }
}
