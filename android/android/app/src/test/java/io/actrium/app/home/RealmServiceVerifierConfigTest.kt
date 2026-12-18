package io.actrium.app.home

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class RealmServiceVerifierConfigTest {

    private val verifier = JSONObject()
        .put("url", "https://afp-dev.askaway.chat/verifier/v1")
        .put("public_key", "90ffc2f07dfeb74ab68bbdd2a28c4db597f8201411a689383af18ec0de63e744")
        .put("policy_digest", "dbe6321d71462ca193f2bd1f65df0cf2855c9a94597c1034c066a8142c6aa29d")

    private fun profile(body: JSONObject, sequence: String? = "1"): JSONObject =
        JSONObject().put("verifiedProfileBody", body.toString()).apply {
            if (sequence != null) put("profileSequence", sequence)
        }

    private fun body(verifier: JSONObject? = this.verifier): JSONObject =
        JSONObject().put("schema", "actr.app/v1").put("sequence", 1).apply {
            if (verifier != null) put("verifier", verifier)
        }

    @Test
    fun `writes the verifier table from the signed profile`() {
        val toml = verifierToml(profile(body())) ?: error("expected a verifier table")
        assertEquals(
            listOf(
                "[verifier]",
                "url = \"https://afp-dev.askaway.chat/verifier/v1\"",
                "public_key = \"90ffc2f07dfeb74ab68bbdd2a28c4db597f8201411a689383af18ec0de63e744\"",
                "policy_digest = \"dbe6321d71462ca193f2bd1f65df0cf2855c9a94597c1034c066a8142c6aa29d\"",
                "profile_sequence = 1",
            ),
            toml.lines(),
        )
    }

    @Test
    fun `omits the verifier table without a signed verifier`() {
        assertNull(verifierToml(profile(body(verifier = null))))
        assertNull(verifierToml(JSONObject()))
    }

    @Test
    fun `omits the verifier table when a field is missing`() {
        val incomplete = JSONObject()
            .put("url", "https://afp-dev.askaway.chat/verifier/v1")
            .put("policy_digest", "dbe6321d71462ca193f2bd1f65df0cf2855c9a94597c1034c066a8142c6aa29d")
        assertNull(verifierToml(profile(body(incomplete))))
    }

    @Test
    fun `falls back to the reported profile sequence`() {
        val withoutSequence = JSONObject()
            .put("schema", "actr.app/v1")
            .put("verifier", verifier)
        val toml = verifierToml(profile(withoutSequence, sequence = "7"))
        assertEquals("profile_sequence = 7", toml?.lines()?.last())
    }
}
