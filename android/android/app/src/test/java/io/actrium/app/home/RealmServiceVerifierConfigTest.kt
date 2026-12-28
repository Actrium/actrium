package io.actrium.app.home

import org.json.JSONException
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

class RealmServiceVerifierConfigTest {

    private val verifier = VerifierConfig(
        url = "https://afp-dev.askaway.chat/verifier/v1",
        publicKey = "90ffc2f07dfeb74ab68bbdd2a28c4db597f8201411a689383af18ec0de63e744",
        policyDigest = "dbe6321d71462ca193f2bd1f65df0cf2855c9a94597c1034c066a8142c6aa29d",
        profileSequence = 7u,
        allowUnboundStreams = true,
    )

    private fun config(verifier: VerifierConfig? = this.verifier): String = runtimeConfig(
        signalingUrl = "wss://afp-dev.askaway.chat/signaling/ws",
        issuerUrl = "https://afp-dev.askaway.chat/issuer",
        realm = "afp-dev.askaway.chat",
        dataDir = "/data/front",
        serviceType = "afp-dev.askaway.chat/front@1.0.0",
        stunUrls = listOf("stun:127.0.0.1:3478"),
        turnUrls = listOf("turn:127.0.0.1:3478", "turns:127.0.0.1:5349"),
        trustedKeyBase64 = "a2V5",
        verifier = verifier,
    )

    private fun verifierProfile(allowUnboundStreams: Boolean = true): JSONObject = JSONObject()
        .put("profileSequence", "7")
        .put(
            "verifier",
            JSONObject()
                .put("url", verifier.url)
                .put("publicKey", verifier.publicKey)
                .put("policyDigest", verifier.policyDigest)
                .put("allowUnboundStreams", allowUnboundStreams),
        )

    @Test
    fun `renders the runtime config without a verifier`() {
        assertEquals(
            """
            edition = 1
            [signaling]
            url = "wss://afp-dev.askaway.chat/signaling/ws"
            [issuer_endpoint]
            url = "https://afp-dev.askaway.chat/issuer"
            [deployment]
            realm = "afp-dev.askaway.chat"
            [hyper]
            data_dir = "/data/front"
            [discovery]
            visible = false
            [webrtc]
            stun_urls = ["stun:127.0.0.1:3478"]
            turn_urls = ["turn:127.0.0.1:3478", "turns:127.0.0.1:5349"]
            [[acl.rules]]
            permission = "allow"
            type = "afp-dev.askaway.chat/front@1.0.0"
            realm = "self"
            [[trust]]
            kind = "static"
            pubkey_b64 = "a2V5"
            """.trimIndent(),
            config(verifier = null),
        )
    }

    @Test
    fun `appends the verifier table after the trust section`() {
        val lines = config().lines()
        assertEquals(1, lines.count { it == "[verifier]" })
        assertEquals("[[trust]]", lines[lines.size - 10])
        assertEquals("pubkey_b64 = \"a2V5\"", lines[lines.size - 8])
        assertEquals("", lines[lines.size - 7])
        assertEquals(
            listOf(
                "[verifier]",
                "url = \"https://afp-dev.askaway.chat/verifier/v1\"",
                "public_key = \"90ffc2f07dfeb74ab68bbdd2a28c4db597f8201411a689383af18ec0de63e744\"",
                "policy_digest = \"dbe6321d71462ca193f2bd1f65df0cf2855c9a94597c1034c066a8142c6aa29d\"",
                "profile_sequence = 7",
                "allow_unbound_streams = true",
            ),
            lines.takeLast(6),
        )
    }

    @Test
    fun `renders false when unbound streams are disallowed`() {
        val closed = verifier.copy(allowUnboundStreams = false)
        assertEquals(closed, verifierConfig(verifierProfile(allowUnboundStreams = false)))
        assertEquals("allow_unbound_streams = false", config(verifier = closed).lines().last())
    }

    @Test
    fun `reads the verifier handed over with the verified profile`() {
        assertEquals(verifier, verifierConfig(verifierProfile()))
    }

    @Test
    fun `omits the verifier table without a signed verifier`() {
        val profile = JSONObject().put("profileSequence", "7")
        assertNull(verifierConfig(profile))
        assertFalse(
            runtimeConfig(
                signalingUrl = "wss://realm.test/signaling",
                issuerUrl = "https://realm.test/issuer",
                realm = "realm.test",
                dataDir = "/data/front",
                serviceType = "realm.test/front@1.0.0",
                stunUrls = emptyList(),
                turnUrls = emptyList(),
                trustedKeyBase64 = "a2V5",
                verifier = verifierConfig(profile),
            ).contains("[verifier]"),
        )
    }

    @Test
    fun `an incomplete verifier fails instead of starting without one`() {
        val profile = JSONObject()
            .put("profileSequence", "7")
            .put("verifier", JSONObject().put("url", verifier.url).put("publicKey", verifier.publicKey))
        assertThrows(JSONException::class.java) { verifierConfig(profile) }
    }

    @Test
    fun `missing allowUnboundStreams fails closed`() {
        val profile = verifierProfile()
        profile.getJSONObject("verifier").remove("allowUnboundStreams")
        assertThrows(JSONException::class.java) { verifierConfig(profile) }
    }

    @Test
    fun `a non-numeric profile sequence is rejected`() {
        val profile = verifierProfile().put("profileSequence", "seven")
        assertThrows(IllegalArgumentException::class.java) { verifierConfig(profile) }
    }

    @Test
    fun `reads signed observability from verifiedProfileBody and renders observability table`() {
        val verifiedBody = JSONObject()
            .put(
                "observability",
                JSONObject()
                    .put("endpoint", "otlp+https://otel.example.com")
                    .put("logs_enabled", true),
            )
            .toString()
        val profile = JSONObject().put("verifiedProfileBody", verifiedBody)
        val obs = observabilityConfig(profile)
        assertEquals(ObservabilityConfig(endpoint = "otlp+https://otel.example.com", logsEnabled = true), obs)

        val rendered = runtimeConfig(
            signalingUrl = "wss://afp-dev.askaway.chat/signaling/ws",
            issuerUrl = "https://afp-dev.askaway.chat/issuer",
            realm = "notes@afp-dev.askaway.chat",
            dataDir = "/data/front",
            serviceType = "afp-dev.askaway.chat/notes@1.0.0",
            stunUrls = emptyList(),
            turnUrls = emptyList(),
            trustedKeyBase64 = "a2V5",
            verifier = null,
            observability = obs,
        )
        assertEquals(
            listOf(
                "[observability]",
                "tracing_enabled = true",
                "tracing_endpoint = \"otlp+https://otel.example.com\"",
                "tracing_service_name = \"actrium-client\"",
                "logs_enabled = true",
                "enforce_public_destination = true",
            ),
            rendered.lines().takeLast(6),
        )
    }

    @Test
    fun `rejects insecure or private observability endpoints in verifiedProfileBody`() {
        for (bad in listOf(
            "http://otel.example.com:4318",
            "https://localhost:4317",
            "https://127.0.0.1:4317",
            "https://10.0.0.5:4317",
            "https://user:secret@otel.example.com",
            "https://otel.example.com?token=1",
        )) {
            val body = JSONObject()
                .put("observability", JSONObject().put("endpoint", bad))
                .toString()
            val profile = JSONObject().put("verifiedProfileBody", body)
            assertThrows(IllegalArgumentException::class.java) { observabilityConfig(profile) }
        }
    }
}
