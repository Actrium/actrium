package io.actrium.app.core.actr

import android.content.Context
import android.os.Build
import android.util.Base64
import io.actrium.app.core.log.AppLog
import io.actrium.app.home.InstallationIdProvider
import io.actrium.app.rust.ActriumCore
import io.actrium.app.rust.ActrPackageVerificationException
import io.actrium.app.rust.PublisherProfileInfo
import io.actrium.app.rust.AppProfileAcceptance
import io.actrium.app.rust.AppProfileInfo
import io.actrium.app.rust.VerifiedActrPackageInfo
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.zip.ZipInputStream

/**
 * The actr:// Realm discovery and verification funnel, mirroring the macOS
 * BrowserViewModel chain:
 *
 *   parseActrUri
 *   → GET https://<domain>/.well-known/actr      → acceptRealmAuthority        (layer 1, TOFU pins)
 *     └ reconcile cached profiles on signer revocation (macOS reconcileRevokedSigners)
 *   → GET <realms_href>/<realm_id>               → acceptAppProfileSuccessor  (layer 2, rollback protection)
 *     └ on failure: fall back to the last trusted profile (macOS fallbackRealm)
 *   → admission: invite redemption / joinOpen / membership check
 *     (macOS RealmJoinService; throws [RealmJoinService.InviteRequiredException]
 *      when an invite is required and none was supplied)
 *   → GET https://<publisher>/.well-known/actr   → acceptRealmPackagePublisher  (layer 3, key pinning)
 *   → GET <package_href> → digest check → verifyRealmFrontPackage               (layer 4, package signature)
 *
 * Trust (pins / accepted documents / digest pins) persists in [RealmTrustStore].
 * Every fetch is HTTPS-only, including after redirects.
 *
 * Not covered here (by design, matches the Android phase plan):
 *  - local Realm instance addresses (`isLocal`),
 *  - the actr-ffi `verifyRealmFront` actr-type recheck, which belongs to the
 *    KeelHost loading step,
 *  - the renderer-refresh state of macOS's acceptRealmProfileUpdate (front /
 *    installed-profile selection), which only matters once a Front is running.
 */
class RealmFrontResolver(context: Context) {

    private val appContext = context.applicationContext
    private val trust = RealmTrustStore(appContext)
    private val joinService = RealmJoinService(appContext)

    open class RealmFlowException(message: String, cause: Throwable? = null) :
        Exception(message, cause)

    class FetchException(message: String, cause: Throwable? = null) : RealmFlowException(message, cause)

    class InvalidAddressException(message: String, cause: Throwable? = null) :
        RealmFlowException(message, cause)

    class PackageVerificationException(message: String, cause: Throwable? = null) :
        RealmFlowException(message, cause)

    data class ResolvedRealmFront(
        val address: String,
        val realmName: String,
        val displayName: String,
        val profile: AppProfileInfo,
        val publisherDomain: String,
        val publisherStorageIdentity: String,
        val verified: VerifiedActrPackageInfo,
        val capabilitiesJson: String,
        val trustedKeyId: String,
        val trustedKeyBytes: ByteArray,
        val verifiedProfileBody: String,
        val sha256Hex: String,
        val archiveBytes: ByteArray,
        /** Non-null when this navigation redeemed an invite. */
        val joinResult: RealmJoinService.RealmJoinResult?,
        /** True when layer 2 fell back to the last trusted profile. */
        val usedProfileFallback: Boolean,
    )

    /**
     * Run the full funnel for an actr:// address. Blocking: call off the main
     * thread. [invite] is the explicit or shared-link invite carried by this
     * navigation; [onProgress] receives human-readable stage updates.
     */
    fun resolve(
        address: String,
        invite: RealmJoinService.Invite? = null,
        onProgress: (String) -> Unit = {},
    ): ResolvedRealmFront {
        onProgress("Parsing actr:// address…")
        val info = try {
            ActriumCore.parseActrUri(address, InstallationIdProvider.getOrCreate(appContext))
        } catch (e: Exception) {
            throw InvalidAddressException("The Realm address is invalid: ${e.message}", e)
        }
        val realmId = info.realmId
            ?: throw InvalidAddressException("The address is missing a Realm ID")
        if (info.isLocal) {
            // macOS: "Local Realms do not accept invitations."
            if (invite != null) throw RealmFlowException("Local Realms do not accept invitations.")
            throw RealmFlowException("Local Realm instance addresses are not supported yet")
        }
        val discoveryUrl = info.discoveryUrl
            ?: throw InvalidAddressException("The address has no discovery URL")
        val realmName = "$realmId@${info.domain}"

        // Layer 1: authority descriptor + TOFU pins.
        onProgress("Fetching the authority descriptor…\n$discoveryUrl")
        val authorityBody = fetchText(discoveryUrl, "the authority descriptor")
        val previousAuthority = trust.readAuthority(info.domain)
        val acceptedAuthority = try {
            ActriumCore.acceptRealmAuthority(
                body = authorityBody,
                domain = info.domain,
                previousPinsJson = previousAuthority?.pins,
                legacySigningKeysJson = null,
            )
        } catch (e: Exception) {
            throw RealmFlowException("Realm authority verification failed: ${e.message}", e)
        }
        val descriptor = acceptedAuthority.descriptor
        trust.saveAuthority(
            domain = info.domain,
            pins = acceptedAuthority.pinsJson,
            signedKeys = acceptedAuthority.signedKeysJson,
            signingKeys = descriptor.signingKeysJson,
            signingKeyIds = descriptor.signingKeys.map { it.id },
        )
        AppLog.i(TAG) { "authority accepted for ${info.domain}: keys sequence=${descriptor.keysSequence}" }
        reconcileRevokedSigners(info.domain, previousAuthority, descriptor.signingKeysJson, descriptor.signingKeys.map { it.id })

        // Layer 2: Realm Profile with rollback protection; on failure fall
        // back to the last trusted profile (macOS resolveProfile fallback).
        val profileUrl = descriptor.appsHref.trimEnd('/') + "/" + realmId
        onProgress("Fetching the Realm Profile…\n$profileUrl")
        val profileBody = fetchText(profileUrl, "the Realm Profile")
        val previous = trust.readProfile(realmName)
        var usedFallback = false
        val acceptance = try {
            ActriumCore.acceptAppProfileSuccessor(
                body = profileBody,
                realmName = realmName,
                signingKeysJson = descriptor.signingKeysJson,
                previousDocuments = previous?.documents ?: emptyList(),
            )
        } catch (e: Exception) {
            val fallback = fallbackRealm(realmName, descriptor.signingKeysJson)
                ?: throw RealmFlowException("Realm Profile verification failed: ${e.message}", e)
            AppLog.w(TAG) { "falling back to the last trusted Realm Profile for $realmName: ${e.message}" }
            usedFallback = true
            fallback
        }
        val digestPins = packageDigestPins(previous, previous?.documents ?: emptyList(), acceptance)
        trust.saveProfile(
            realmName = realmName,
            documents = acceptance.baselineDocuments,
            signingKeys = descriptor.signingKeysJson,
            packageDigestPins = digestPins,
            sequence = acceptance.profile?.sequence?.toString(),
            authorityFallback = usedFallback && (previous?.authorityFallback == true),
        )
        val profile = acceptance.profile
            ?: throw RealmFlowException("The Realm is retired: $realmName")

        // Admission: invite redemption / open join / existing membership
        // (macOS BrowserViewModel admission branch, before any package I/O).
        val admission = RealmJoinService.VerifiedProfile(body = acceptance.body, info = profile)
        onProgress("Confirming Realm membership…\n$realmName")
        var joinResult: RealmJoinService.RealmJoinResult? = null
        when {
            invite != null -> {
                joinResult = try {
                    joinService.joinWithInvite(admission, invite, deviceLabel())
                } catch (e: RealmJoinService.JoinException) {
                    throw RealmFlowException("Invite redemption failed: ${e.message}", e)
                }
                if (joinResult != null) {
                    AppLog.i(TAG) { "joined ${profile.realmName} as ${joinResult.memberId} (${joinResult.role})" }
                }
            }
            admission.isOpen -> try {
                joinService.joinOpen(admission, deviceLabel())
            } catch (e: Exception) {
                throw RealmFlowException("Failed to join the open Realm: ${e.message}", e)
            }
            else -> {
                val member = try {
                    joinService.hasConfirmedMembership(admission)
                } catch (e: Exception) {
                    throw RealmFlowException("Membership confirmation failed: ${e.message}", e)
                }
                if (!member) {
                    // The shell presents the invite sheet and re-runs this
                    // navigation with an explicit invite (macOS PendingInviteRedeem).
                    throw RealmJoinService.InviteRequiredException(address, info.domain)
                }
            }
        }
        joinService.markRedeemed(realmName)

        // Layer 3: Publisher profile for the package type's domain.
        val publisherDomain = profile.packageType.substringBefore('/')
        if (publisherDomain.isEmpty() || publisherDomain == profile.packageType) {
            throw RealmFlowException("The package type ${profile.packageType} does not name a publisher domain")
        }
        val publisherUrl = "https://$publisherDomain/.well-known/actr"
        onProgress("Fetching the Publisher Profile…\n$publisherUrl")
        val publisherBody = fetchText(publisherUrl, "the Publisher profile")
        val previousPublisher = trust.readPublisher(publisherDomain)
        val publisher = try {
            CoreGuestStorage.publisherStore(appContext).acceptPublisherProfile(
                body = publisherBody,
                domain = publisherDomain,
                previousPinsJson = previousPublisher?.pins,
                previousProfileBody = previousPublisher?.body,
            ).also { accepted ->
                trust.savePublisher(publisherDomain, publisherBody, accepted.pinsJson)
            }.profile
        } catch (e: Exception) {
            throw PackageVerificationException("Publisher verification failed: ${e.message}", e)
        }
        val publisherStorageIdentity = publisher.storageIdentity
            ?: throw PackageVerificationException("Publisher storage identity is unavailable")

        // Layer 4: package download + digest pin + signature verification.
        val digest = profile.packageSha256.lowercase()
        if (!digest.matches(Regex("[0-9a-f]{64}"))) {
            throw PackageVerificationException("Invalid package digest in the Realm Profile: $digest")
        }
        onProgress("Downloading the Front package…\n${profile.packageHref}")
        val archive = fetchBytes(profile.packageHref, MAX_PACKAGE_BYTES, "the Front package")
        val actualDigest = sha256Hex(archive)
        if (actualDigest != digest) {
            throw PackageVerificationException(
                "PACKAGE_DIGEST_MISMATCH: the downloaded package does not match the digest " +
                    "pinned by the Realm Profile (expected ${digest.take(12)}…, got ${actualDigest.take(12)}…)"
            )
        }

        val publisherKeys = fixedArchiveVerificationKeys(publisher)
        if (publisherKeys.isEmpty()) {
            throw PackageVerificationException("Publisher ${publisher.domain} has no usable package signing keys")
        }
        onProgress("Verifying the Front package (${publisherKeys.size} candidate keys)…")
        var verified: VerifiedActrPackageInfo? = null
        var trustedKeyId: String? = null
        var trustedKeyBytes: ByteArray? = null
        var lastError: ActrPackageVerificationException? = null
        for (key in publisherKeys) {
            try {
                verified = ActriumCore.verifyRealmFrontPackage(archive, key.bytes, profile)
                trustedKeyId = key.id
                trustedKeyBytes = key.bytes
                break
            } catch (e: ActrPackageVerificationException) {
                lastError = e
            }
        }
        if (verified == null) {
            throw PackageVerificationException("The Front package could not be verified with any publisher key", lastError)
        }
        AppLog.i(TAG) { "verified Realm Front ${profile.packageType} with key $trustedKeyId" }

        return ResolvedRealmFront(
            address = address,
            realmName = realmName,
            displayName = profile.displayName,
            profile = profile,
            publisherDomain = publisher.domain,
            publisherStorageIdentity = publisherStorageIdentity,
            verified = verified,
            capabilitiesJson = readCapabilities(archive, verified.manifest.capabilities),
            trustedKeyId = trustedKeyId ?: "",
            trustedKeyBytes = trustedKeyBytes
                ?: throw RealmFlowException("The verified Front signing key is unavailable"),
            verifiedProfileBody = acceptance.body,
            sha256Hex = actualDigest,
            archiveBytes = archive,
            joinResult = joinResult,
            usedProfileFallback = usedFallback,
        )
    }

    private fun readCapabilities(archive: ByteArray, entryName: String?): String {
        if (entryName.isNullOrBlank()) {
            throw RealmFlowException("The Keel guest package does not declare a capability manifest")
        }
        ZipInputStream(archive.inputStream()).use { input ->
            while (true) {
                val entry = input.nextEntry ?: break
                if (entry.name != entryName) continue
                val source = String(input.readBytes(), Charsets.UTF_8)
                try {
                    JSONObject(source)
                } catch (e: Exception) {
                    throw RealmFlowException("The capability manifest is not a valid JSON object", e)
                }
                return source
            }
        }
        throw RealmFlowException("The capability manifest is missing from the verified Front package: $entryName")
    }

    // ---- signer revocation (macOS reconcileRevokedSigners) ----

    /**
     * When the authority drops a signing key, re-verify every cached Realm
     * Profile of this domain against the new key set: baselines that no
     * longer verify are dropped; baselines that survive with fewer documents
     * keep running under the `authorityFallback` flag (macOS behavior).
     */
    private fun reconcileRevokedSigners(
        domain: String,
        previous: RealmTrustStore.AuthorityState?,
        signingKeysJson: String,
        newKeyIds: List<String>,
    ) {
        val previousIds = previous?.signingKeyIds
        val revoked = previousIds == null || previousIds.any { it !in newKeyIds }
        if (!revoked) return
        for (saved in trust.profilesForDomain(domain)) {
            try {
                val documents = saved.documents
                val recovered = ActriumCore.recoverAppProfileBaseline(
                    realmName = saved.realmName,
                    signingKeysJson = signingKeysJson,
                    previousDocuments = documents,
                )
                if (recovered == null) {
                    trust.deleteProfile(saved.realmName)
                    continue
                }
                val signerRemoved = recovered.baselineDocuments.size < documents.size
                val pins = packageDigestPins(saved, documents, recovered)
                trust.saveProfile(
                    realmName = saved.realmName,
                    documents = recovered.baselineDocuments,
                    signingKeys = signingKeysJson,
                    packageDigestPins = pins,
                    sequence = recovered.profile?.sequence?.toString(),
                    authorityFallback = signerRemoved || saved.authorityFallback,
                )
            } catch (e: Exception) {
                AppLog.w(TAG, e) { "could not reconcile the cached Realm Profile for ${saved.realmName}" }
            }
        }
    }

    /**
     * macOS fallbackRealm: after a verification failure (typically signer
     * revocation racing a profile fetch), reuse the last trusted profile if
     * and only if it survived reconciliation under the fallback flag.
     */
    private fun fallbackRealm(realmName: String, signingKeysJson: String): AppProfileAcceptance? {
        val saved = trust.readProfile(realmName) ?: return null
        if (!saved.authorityFallback) return null
        val recovered = try {
            ActriumCore.recoverAppProfileBaseline(
                realmName = realmName,
                signingKeysJson = signingKeysJson,
                previousDocuments = saved.documents,
            )
        } catch (e: Exception) {
            throw RealmFlowException("The fallback Realm Profile could not be re-verified: ${e.message}", e)
        } ?: return null
        if (recovered.profile == null) {
            throw RealmFlowException("The Realm is retired: $realmName")
        }
        return recovered
    }

    private fun deviceLabel(): String =
        Build.MODEL?.takeIf { it.isNotBlank() } ?: "Android"

    // ---- package digest pins (macOS RealmProfileStore.packageDigestPins) ----

    private data class SignedPackages(val keyId: String, val packages: List<PinnedPackage>)
    private data class PinnedPackage(val type: String, val sha256: String?, val allowRebuild: Boolean)

    private fun parseSignedPackages(document: String): SignedPackages {
        val json = JSONObject(document)
        val keyId = json.optJSONObject("signature")?.optString("key_id").orEmpty()
        val packagesJson = json.optJSONObject("packages")
        val packages = mutableListOf<PinnedPackage>()
        if (packagesJson != null) {
            for (ref in packagesJson.keys()) {
                val pkg = packagesJson.optJSONObject(ref) ?: continue
                packages += PinnedPackage(
                    type = pkg.optString("type"),
                    sha256 = if (pkg.has("sha256") && !pkg.isNull("sha256")) pkg.optString("sha256") else null,
                    allowRebuild = pkg.optJSONObject("local_path")?.optBoolean("allow_rebuild") == true,
                )
            }
        }
        return SignedPackages(keyId, packages.filter { it.type.isNotEmpty() })
    }

    /**
     * Only read package selections from Profiles already verified by the core.
     * A fixed digest, once pinned by any trusted signer, may never change.
     */
    private fun packageDigestPins(
        cached: RealmTrustStore.ProfileState?,
        documents: List<String>,
        acceptance: AppProfileAcceptance,
    ): Map<String, Map<String, String>> {
        val trustedSigners = acceptance.baselineDocuments
            .map { parseSignedPackages(it).keyId }
            .toSet()
        val pins = mutableMapOf<String, MutableMap<String, String>>()

        if (cached != null) {
            cached.packageDigestPins
                .filterKeys { it in trustedSigners }
                .forEach { (signer, byType) -> pins[signer] = byType.toMutableMap() }
        } else {
            // Older installations only kept the accepted documents; seed their
            // pins before the next acceptance replaces a signer's last document.
            for (document in documents) {
                val parsed = parseSignedPackages(document)
                if (parsed.keyId in trustedSigners) pinFixedDigests(parsed, pins)
            }
        }
        pinFixedDigests(parseSignedPackages(acceptance.body), pins)
        return pins
    }

    private fun pinFixedDigests(
        profile: SignedPackages,
        pins: MutableMap<String, MutableMap<String, String>>,
    ) {
        for (pkg in profile.packages) {
            if (pkg.allowRebuild || pkg.sha256 == null) continue
            for (previous in pins.values) {
                val pinned = previous[pkg.type]
                if (pinned != null && pinned != pkg.sha256) {
                    throw RealmFlowException("The fixed digest for ${pkg.type} changed")
                }
            }
            pins.getOrPut(profile.keyId) { mutableMapOf() }[pkg.type] = pkg.sha256
        }
    }

    // ---- publisher keys ----

    private data class VerificationKey(val id: String, val bytes: ByteArray)

    /** macOS PublisherProfileInfo.fixedArchiveVerificationKeys. */
    private fun fixedArchiveVerificationKeys(publisher: PublisherProfileInfo): List<VerificationKey> =
        publisher.packageSigningKeys.mapNotNull { key ->
            if (key.status != "active" && key.status != "retired") return@mapNotNull null
            val bytes = runCatching { Base64.decode(key.publicKeyBase64, Base64.DEFAULT) }.getOrNull()
            if (bytes == null || bytes.size != 32) return@mapNotNull null
            VerificationKey(key.id, bytes)
        }

    // ---- HTTPS fetch (macOS fetchRealmDocument: HTTPS only, redirects re-checked) ----

    private fun fetchText(url: String, what: String): String =
        String(fetchBytes(url, MAX_DOCUMENT_BYTES, what), Charsets.UTF_8)

    /** Follows redirects manually (macOS fetchRealmDocument parity): every
     *  hop must be HTTPS — HttpURLConnection's automatic following would let
     *  an https→http downgrade leak the request on a plaintext link before
     *  the final-hop check could reject it. */
    private fun fetchBytes(urlString: String, maxBytes: Long, what: String): ByteArray {
        var current = urlString
        for (hop in 0..MAX_REDIRECT_HOPS) {
            val url = URL(current)
            if (!url.protocol.equals("https", ignoreCase = true)) {
                throw RealmFlowException("The address for $what is not HTTPS: $current")
            }
            val conn = url.openConnection() as HttpURLConnection
            try {
                conn.connectTimeout = 15_000
                conn.readTimeout = 30_000
                conn.instanceFollowRedirects = false
                val code = conn.responseCode
                if (code in 300..399) {
                    val location = conn.getHeaderField("Location")
                        ?: throw FetchException("Failed to fetch $what: HTTP $code without a Location header")
                    if (hop == MAX_REDIRECT_HOPS) {
                        throw FetchException("Failed to fetch $what: too many redirects")
                    }
                    current = URL(URL(current), location).toString()
                    continue
                }
                if (code !in 200..299) {
                    throw FetchException("Failed to fetch $what: HTTP $code ($current)")
                }
                val out = java.io.ByteArrayOutputStream()
                conn.inputStream.use { input ->
                    val buffer = ByteArray(64 * 1024)
                    while (true) {
                        val read = input.read(buffer)
                        if (read < 0) break
                        out.write(buffer, 0, read)
                        if (out.size() > maxBytes) {
                            throw RealmFlowException("$what exceeds the size limit (${maxBytes / (1024 * 1024)} MiB)")
                        }
                    }
                }
                return out.toByteArray()
            } catch (e: RealmFlowException) {
                throw e
            } catch (e: Exception) {
                throw FetchException("Failed to fetch $what: ${e.message}", e)
            } finally {
                conn.disconnect()
            }
        }
        throw FetchException("Failed to fetch $what: too many redirects")
    }

    private fun sha256Hex(bytes: ByteArray): String =
        MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }

    companion object {
        private const val TAG = "RealmFrontResolver"
        private const val MAX_REDIRECT_HOPS = 4
        private const val MAX_DOCUMENT_BYTES = 1024L * 1024
        private const val MAX_PACKAGE_BYTES = 64L * 1024 * 1024
    }
}
