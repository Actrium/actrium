package io.actrium.app.core.actr

import android.content.Context
import io.actrium.actr.RealmMembershipException
import io.actrium.actr.dsl.RealmIdentityStore
import io.actrium.app.core.log.AppLog
import io.actrium.app.rust.ActriumCore
import io.actrium.app.rust.RealmProfileInfo
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import java.security.MessageDigest

/**
 * Enroll this installation's device identity with a verified Realm — the
 * Android counterpart of the macOS RealmJoinService.
 *
 * The device identity (per-install, per-Realm Ed25519 key) lives in
 * [RealmIdentityStore] (Android Keystore wrapped); the issuer exchange
 * (`join` / `members`) is performed by actr-ffi's RealmMembership, which
 * signs every request through the Keystore-backed signer callback. The
 * private key never leaves the Keystore path.
 *
 * Concurrency note: macOS serializes competing invite redemptions across
 * windows (PendingRealmInvites) and re-checks profile currency inside the
 * wait loop. On Android every navigation runs on a single serial executor
 * and accepts a fresh verified profile immediately before joining, so the
 * competing-navigation window those guards cover cannot occur in-process;
 * the guards' observable behavior (one redemption at a time, freshest
 * profile) holds by construction.
 */
class RealmJoinService(context: Context) {

    private val appContext = context.applicationContext
    private val prefs = appContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
    private val identities = RealmIdentityStore(appContext)

    /** How the invite reached us; shared-link codes check existing membership first. */
    sealed class Invite {
        abstract val code: String

        /** Typed into the address bar (standalone `ri_…` or the invite sheet). */
        data class Explicit(override val code: String) : Invite()

        /** Carried by the link's `args` parameter. */
        data class SharedLink(override val code: String) : Invite()
    }

    /** A Realm Profile accepted by the verification funnel, plus its admission policy. */
    data class VerifiedProfile(
        val body: String,
        val info: RealmProfileInfo,
    ) {
        /** Read from the same bytes the core verified (macOS VerifiedProfile.isOpen). */
        val isOpen: Boolean
            get() = runCatching {
                JSONObject(body).getJSONObject("policy").getString("membership") == "open"
            }.getOrDefault(false)
    }

    /** The outcome of a successful invite redemption. */
    data class RealmJoinResult(
        val memberId: String,
        val role: String,
        val keyId: String,
        /** `actr://<domain>/<realm_id>` of the joined Realm. */
        val instanceAddress: String,
    )

    /** Raised when the Realm requires membership and no invite is available:
     *  the shell presents the invite-code sheet (macOS PendingInviteRedeem). */
    class InviteRequiredException(val uri: String, val domain: String) :
        Exception("This Realm requires an invite code to join")

    class JoinException(message: String, cause: Throwable? = null) : Exception(message, cause)

    // ---- admission paths (macOS BrowserViewModel admission branch) ----

    /** Open Realm: join with an empty invite (macOS joinOpen). */
    fun joinOpen(profile: VerifiedProfile, label: String) {
        if (!profile.isOpen) throw JoinException("This Realm requires an invite.")
        join(profile.info, inviteText = "", label = label)
    }

    /**
     * Redeem [invite] against [admission] (macOS joinWithInvite +
     * redeemVerifiedInvite). Shared-link codes are skipped when this device
     * is already a confirmed member. Returns null for the already-a-member
     * path, the join result after a real redemption.
     */
    fun joinWithInvite(admission: VerifiedProfile, invite: Invite, label: String): RealmJoinResult? {
        val inviteRealm = inviteRealm(invite.code)
        if (inviteRealm != admission.info.realmName) {
            throw JoinException("This invite belongs to another Realm ($inviteRealm).")
        }
        if (invite is Invite.SharedLink && hasConfirmedMembership(admission)) {
            AppLog.i(TAG) { "already a member of ${admission.info.realmName}; skipping shared-link redemption" }
            return null
        }
        return redeemVerifiedInvite(admission, invite.code, label)
    }

    /** Whether this device already holds confirmed membership (macOS hasConfirmedMembership). */
    fun hasConfirmedMembership(profile: VerifiedProfile): Boolean {
        val info = profile.info
        val membership = identities.membership(info.realmName, info.providerId, info.issuerUrl)
        val keyId = membership.keyId()
        val confirmation = confirmationKey(info, keyId)
        if (prefs.getBoolean(confirmation, false)) return true
        val json = try {
            runBlocking { membership.members() }
        } catch (e: RealmMembershipException.Rejected) {
            if (e.status.toInt() == 403 && e.code == "client_unknown") return false
            throw e
        }
        val reply = runCatching { JSONObject(json) }.getOrNull()
            ?: throw JoinException("The membership response could not be read.")
        if (reply.optString("realm") != info.realmName) {
            throw JoinException("The Issuer did not confirm membership for this device.")
        }
        val members = reply.optJSONArray("members")
        val confirmed = members != null && (0 until members.length()).any { i ->
            val member = members.optJSONObject(i) ?: return@any false
            if (member.optString("status") != "active") return@any false
            val clients = member.optJSONArray("clients") ?: return@any false
            (0 until clients.length()).any { j ->
                val client = clients.optJSONObject(j) ?: return@any false
                client.optString("key_id") == keyId && client.opt("revoked_at") === JSONObject.NULL
            }
        }
        if (!confirmed) throw JoinException("The Issuer did not confirm membership for this device.")
        prefs.edit().putBoolean(confirmation, true).apply()
        return true
    }

    /** `actr://<domain>/<realmId>` for an invite code (macOS address(forInvite:)). */
    fun addressForInvite(code: String): String {
        val realm = inviteRealm(code)
        val at = realm.indexOf('@')
        if (at <= 0 || at == realm.length - 1) throw JoinException("The invite names a malformed Realm.")
        return "actr://${realm.substring(at + 1)}/${realm.substring(0, at)}"
    }

    /** Canonical Realm name an invite belongs to (local decode, no network). */
    fun inviteRealm(code: String): String =
        runCatching { ActriumCore.decodeActrInvite(code).realmName }
            .getOrElse { throw JoinException("The Realm invite code is invalid.", it) }

    // ---- join/redeem (macOS join + redeemVerifiedInvite) ----

    private fun redeemVerifiedInvite(
        admission: VerifiedProfile,
        code: String,
        label: String,
    ): RealmJoinResult {
        val info = admission.info
        val address = addressForInvite(code)
        val json = join(info, inviteText = code, label = label)
        val member = runCatching { JSONObject(json) }.getOrNull()
            ?: throw JoinException("The join response could not be read.")
        val memberId = member.optString("member_id").takeIf { it.isNotEmpty() }
            ?: throw JoinException("The join response could not be read (missing member_id).")
        val role = member.optString("role").takeIf { it.isNotEmpty() }
            ?: throw JoinException("The join response could not be read (missing role).")
        val keyId = member.optString("key_id").takeIf { it.isNotEmpty() }
            ?: throw JoinException("The join response could not be read (missing key_id).")
        return RealmJoinResult(memberId = memberId, role = role, keyId = keyId, instanceAddress = address)
    }

    /**
     * Perform the issuer exchange through actr-ffi. The response must name
     * this Realm and this device's key; the confirmation is persisted for
     * [hasConfirmedMembership] even if the navigation is later cancelled.
     */
    private fun join(info: RealmProfileInfo, inviteText: String, label: String): String {
        val membership = identities.membership(info.realmName, info.providerId, info.issuerUrl)
        val keyId = membership.keyId()
        val json = try {
            runBlocking { membership.join(inviteText, label) }
        } catch (e: RealmMembershipException.Rejected) {
            throw JoinException("Join rejected by the Issuer (HTTP ${e.status}: ${e.code})", e)
        } catch (e: RealmMembershipException.Uncertain) {
            throw JoinException("The join result is uncertain; the same invite can be retried with this device identity", e)
        } catch (e: RealmMembershipException) {
            throw JoinException("Join failed: ${e.message}", e)
        }
        val reply = runCatching { JSONObject(json) }.getOrNull()
        if (reply == null || reply.optString("realm") != info.realmName || reply.optString("key_id") != keyId) {
            throw JoinException("The join response could not be confirmed (Realm or device key mismatch)")
        }
        prefs.edit().putBoolean(confirmationKey(info, keyId), true).apply()
        return json
    }

    // ---- redeemed realms (macOS redeemedRealms / markRedeemed) ----

    fun redeemedRealms(): Set<String> =
        prefs.getStringSet(KEY_REDEEMED_REALMS, emptySet()) ?: emptySet()

    fun markRedeemed(realmName: String) {
        val updated = redeemedRealms() + realmName
        prefs.edit().putStringSet(KEY_REDEEMED_REALMS, updated).apply()
    }

    fun clearRedeemed(realmName: String) {
        val updated = redeemedRealms() - realmName
        prefs.edit().putStringSet(KEY_REDEEMED_REALMS, updated).apply()
    }

    private fun confirmationKey(info: RealmProfileInfo, keyId: String): String {
        val scope = listOf(info.realmName, info.providerId, info.issuerUrl, keyId)
            .joinToString("\u0000") // macOS: joined(separator: "\u{0}")
        val digest = MessageDigest.getInstance("SHA-256")
            .digest(scope.toByteArray(Charsets.UTF_8))
            .joinToString("") { "%02x".format(it) }
        return "actr.realmMembership.$digest"
    }

    companion object {
        private const val TAG = "RealmJoinService"
        private const val PREFS = "actr.realm.join"
        private const val KEY_REDEEMED_REALMS = "actr.redeemedRealms"
    }
}
