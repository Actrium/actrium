package io.actrium.app.home

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.nio.file.Files
import java.time.Instant

class DiagnosticLogTest {
    @Test fun keepsRecentReportsAndRedactsCredentials() {
        val dir = Files.createTempDirectory("diagnostics").toFile()
        try {
            val file = DiagnosticFile(dir, 1024)
            file.append(JSONObject().put("message", "expired"), Instant.now().minusSeconds(8 * 86400))
            val item = DiagnosticLog.rendererReport(JSONObject()
                .put("source", "keel-host").put("errorId", "SVC_001_A3F82B91")
                .put("code", "failed").put("message", "Socket failed. Bearer secret")
                .put("tabUrl", "actr://forged.example"), "actr://chat.example?token=secret")
            assertEquals("actr://chat.example", item.getString("tabUrl"))
            file.append(item)
            val result = file.snapshot().decodeToString()
            assertTrue(result.contains("SVC_001_A3F82B91"))
            assertTrue(result.contains("Socket failed"))
            assertFalse(result.contains("expired"))
            assertFalse(result.contains("secret"))
            repeat(20) { file.append(item) }
            assertTrue(file.snapshot().size in 1..1024)
        } finally {
            dir.deleteRecursively()
        }
    }
}
