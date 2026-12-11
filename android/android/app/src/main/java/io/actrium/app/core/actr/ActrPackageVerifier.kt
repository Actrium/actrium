package io.actrium.app.core.actr

import android.content.Context
import io.actrium.app.rust.ActriumCore
import io.actrium.app.rust.ActrPackageVerificationException
import io.actrium.app.rust.VerifiedActrPackageInfo
import java.io.File
import java.security.MessageDigest

/**
 * Verifies a local .actr package before anything from it is used,
 * mirroring the macOS local-package path (BrowserViewModel.importACTRPackage):
 * read bytes -> try every trusted publisher key -> reject on total failure.
 * The archive is never cached or rendered unless verification succeeds.
 */
class ActrPackageVerifier(context: Context) {

    private val trustStore = ActrPackageTrustStore(context)

    data class Result(
        val info: VerifiedActrPackageInfo,
        val matchedKeyId: String?,
        val matchedKeyOrigin: String,
        val sha256Hex: String,
    )

    class VerificationException(message: String, cause: Throwable? = null) :
        Exception(message, cause)

    /**
     * Verify [file] against every trusted key. Returns on the first key that
     * validates the archive; throws [VerificationException] otherwise.
     * Blocking: call off the main thread.
     */
    fun verify(file: File): Result {
        if (!file.isFile) {
            throw VerificationException("Package not found: ${file.absolutePath}")
        }
        if (file.length() > MAX_PACKAGE_BYTES) {
            throw VerificationException(
                "Package is ${file.length()} bytes, over the ${MAX_PACKAGE_BYTES / (1024 * 1024)} MiB limit"
            )
        }

        val keys = trustStore.trustedKeys()
        if (keys.isEmpty()) {
            throw VerificationException(
                "No trusted publisher keys installed. " +
                    "Add files/trusted-keys.json" +
                    if (io.actrium.app.BuildConfig.DEBUG) " or files/dev-key.json." else "."
            )
        }

        val archive = file.readBytes()
        var lastError: ActrPackageVerificationException? = null
        for (key in keys) {
            try {
                val info = ActriumCore.verifyActrPackage(archive, key.publicKey)
                return Result(
                    info = info,
                    matchedKeyId = key.keyId,
                    matchedKeyOrigin = key.origin,
                    sha256Hex = sha256Hex(archive),
                )
            } catch (e: ActrPackageVerificationException) {
                lastError = e
            }
        }
        throw VerificationException(
            "The package could not be verified with any of the ${keys.size} trusted key(s)",
            lastError,
        )
    }

    private fun sha256Hex(bytes: ByteArray): String =
        MessageDigest.getInstance("SHA-256")
            .digest(bytes)
            .joinToString("") { "%02x".format(it) }

    companion object {
        /** Same 64 MiB cap as the macOS local-package reader. */
        private const val MAX_PACKAGE_BYTES = 64L * 1024 * 1024
    }
}
