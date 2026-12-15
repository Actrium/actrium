package io.actrium.app.home

import android.content.Context
import android.util.Base64
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import io.actrium.actr.realmKeyPublic
import io.actrium.actr.realmKeySign
import io.actrium.app.core.actr.CoreGuestStorage
import io.actrium.app.renderer.KeelCapabilityRequest
import io.actrium.app.renderer.KeelCapabilityResult
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File
import java.util.UUID
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import uniffi.actrium_core.GuestLocalStorageException.DatabaseUnlockFailed

@RunWith(AndroidJUnit4::class)
class GuestLocalStorageInstrumentedTest {
    private val context: Context
        get() = ApplicationProvider.getApplicationContext()
    private lateinit var directory: File
    private var storage: GuestLocalStorage? = null

    @Before
    fun setUp() {
        directory = File(context.cacheDir, "guest-storage-test-${UUID.randomUUID()}")
        directory.mkdirs()
        CoreGuestStorage.resetForTesting()
    }

    @After
    fun tearDown() {
        storage?.close()
        storage = null
        CoreGuestStorage.resetForTesting()
        directory.deleteRecursively()
    }

    @Test
    fun isolatesByPublisherAndApplicationTemplateId() {
        val fixture = publisherFixture(seed = 3)
        val accepted = CoreGuestStorage.openForTesting(directory).publisher.acceptPublisherProfile(
            body = fixture.profileBody,
            domain = "publisher.example",
            previousPinsJson = null,
            previousProfileBody = null,
        )
        val identity = requireNotNull(accepted.profile.storageIdentity)
        val local = GuestLocalStorage(context, directory).also { storage = it }

        val first = local.call("one@acme.com", fixture.profileJson(identity, "Publisher.Counter-v1"), "setItem", "{\"key\":\"theme\",\"value\":\"dark\"}")
        assertTrue(first.success)

        // A different Realm instance on the same Publisher + template shares data.
        val same = local.call("two@acme.com", fixture.profileJson(identity, "Publisher.Counter-v1"), "getItem", "{\"key\":\"theme\"}")
        assertEquals("dark", same.payload)

        // A different applicationTemplateId is isolated even on the same Publisher domain.
        val other = local.call("three@acme.com", fixture.profileJson(identity, "Publisher.Counter-v2"), "getItem", "{\"key\":\"theme\"}")
        assertTrue(other.success)
        assertEquals("null", other.payload)
        assertTrue(
            local.call("three@acme.com", fixture.profileJson(identity, "Publisher.Counter-v2"), "setItem", "{\"key\":\"theme\",\"value\":\"light\"}").success,
        )
        assertEquals("dark", local.call("one@acme.com", fixture.profileJson(identity, "Publisher.Counter-v1"), "getItem", "{\"key\":\"theme\"}").payload)

        // A forged publisher identity or signing key is rejected.
        val forgedIdentity = fixture.profileJson("forged-identity", "Publisher.Counter-v1")
        assertFalse(local.call("four@acme.com", forgedIdentity, "getItem", "{\"key\":\"theme\"}").success)
        val otherSigner = publisherFixture(seed = 9).profileJson(identity, "Publisher.Counter-v1")
        assertFalse(local.call("five@acme.com", otherSigner, "getItem", "{\"key\":\"theme\"}").success)

        // The Guest database file is encrypted at rest and rejects the wrong key.
        val guestDb = File(directory, "guest-storage.sqlite").readBytes()
        assertTrue(guestDb.size >= 4096)
        for (marker in listOf("dark", "guest_local_storage")) {
            assertFalse(guestDb.toString(Charsets.ISO_8859_1).contains(marker))
        }
        local.close()
        storage = null
        val guestPath = File(directory, "guest-storage.sqlite").absolutePath
        val wrongKeyPublisher = CoreGuestStorage.openForTesting(
            File(directory, "wrong-key").also { it.mkdirs() },
        ).publisher
        val unencrypted = try {
            io.actrium.app.rust.GuestLocalStorage.newEncryptedSplit(
                guestPath,
                wrongKeyPublisher,
                ByteArray(32) { 7 },
            )
            false
        } catch (_: DatabaseUnlockFailed) {
            true
        } finally {
            wrongKeyPublisher.close()
        }
        assertTrue("Expected DatabaseUnlockFailed with a wrong key", unencrypted)
    }

    private fun GuestLocalStorage.call(
        tabId: String,
        profileJson: String,
        method: String,
        payload: String,
    ): KeelCapabilityResult {
        val latch = CountDownLatch(1)
        var result = KeelCapabilityResult.failure("Timed out")
        perform(
            request = KeelCapabilityRequest(
                tabId = tabId,
                frontRevision = "revision-1",
                fingerprint = "publisher.example",
                profileJson = profileJson,
                packageBytes = null,
                moduleId = "host:local-storage",
                method = method,
                payloadJson = payload,
            ),
            operation = method,
            input = JSONObject(payload),
        ) {
            result = it
            latch.countDown()
        }
        assertTrue(latch.await(5, TimeUnit.SECONDS))
        return result
    }

    private class PublisherFixture(val profileBody: String, private val packageSeed: ByteArray) {
        fun profileJson(identity: String, templateId: String): String = JSONObject()
            .put("frontType", "publisher.example/counter@1.0.0")
            .put("trustedFrontKeyBase64", Base64.encodeToString(realmKeyPublic(packageSeed), Base64.NO_WRAP))
            .put("applicationTemplateId", templateId)
            .put("publisherStorageIdentity", identity)
            .toString()
    }

    private fun publisherFixture(seed: Int): PublisherFixture {
        val rootSeed = ByteArray(32) { 1 }
        val packageSeed = ByteArray(32) { seed.toByte() }
        val rootPublic = Base64.encodeToString(realmKeyPublic(rootSeed), Base64.NO_WRAP)
        val packagePublic = Base64.encodeToString(realmKeyPublic(packageSeed), Base64.NO_WRAP)
        val profile = JSONObject()
            .put("schema", "actr.publisher/v1")
            .put("domain", "publisher.example")
            .put("sequence", 1)
            .put("profile_issued_at", "2020-01-01T00:00:00Z")
            .put("profile_expires_at", "2100-01-01T00:00:00Z")
            .put(
                "profile_signing_keys",
                JSONArray().put(
                    JSONObject()
                        .put("id", "root-1")
                        .put("algorithm", "Ed25519")
                        .put("public_key", rootPublic)
                        .put("status", "active"),
                ),
            )
            .put(
                "keys",
                JSONArray().put(
                    JSONObject()
                        .put("id", "actr-pub-test")
                        .put("algorithm", "Ed25519")
                        .put("public_key", packagePublic)
                        .put("status", "active"),
                ),
            )
            .put("rotations", JSONArray())
        val signature = Base64.encodeToString(realmKeySign(rootSeed, toJcs(profile).toByteArray(Charsets.UTF_8)), Base64.NO_WRAP)
        profile.put(
            "signature",
            JSONObject().put("key_id", "root-1").put("algorithm", "Ed25519").put("value", signature),
        )
        val document = JSONObject()
            .put("version", 1)
            .put("authority", "actr://publisher.example")
            .put("services", JSONArray().put(JSONObject().put("rel", "contracts").put("href", "https://publisher.example/contracts")))
            .put("publisher", profile)
        return PublisherFixture(document.toString(), packageSeed)
    }

    /** RFC 8785 JCS for the string/number/array/object subset used by the fixture. */
    private fun toJcs(value: Any?): String = when (value) {
        null, JSONObject.NULL -> "null"
        is JSONObject -> value.keys().asSequence().toList().sorted().joinToString(",", "{", "}") { key ->
            "${JSONObject.quote(key)}:${toJcs(value.get(key))}"
        }
        is JSONArray -> (0 until value.length()).joinToString(",", "[", "]") { toJcs(value.get(it)) }
        is String -> JSONObject.quote(value)
        is Number, is Boolean -> value.toString()
        else -> error("Unsupported JCS value: $value")
    }
}
