package io.actrium.app.home

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class GuestDocumentTest {
    @Test
    fun staleCloseCannotRemoveTheReplacementVideo() {
        val id = java.util.UUID.randomUUID()
        val close = VideoPlacement(session = 1, top = null)
        assertEquals(false, close.closes(id, id, 2))
        assertEquals(false, close.closes(id, java.util.UUID.randomUUID(), 1))
        assertEquals(true, close.closes(id, id, 1))
    }

    @Test
    fun videoLayoutMustBeScopedAndBelowThePreviewHeader() {
        val mount = VideoPlacement.parse(org.json.JSONObject("""{"session":7,"top":52}"""))
        assertEquals(7, mount.session)
        assertEquals(52.0, requireNotNull(mount.top), 0.0)
        assertNull(VideoPlacement.parse(org.json.JSONObject("""{"session":7}""")).top)
        for (bad in listOf("""{"session":0}""", """{"session":1,"top":51}""", """{"session":1,"top":null}""")) {
            org.junit.Assert.assertTrue(runCatching { VideoPlacement.parse(org.json.JSONObject(bad)) }.isFailure)
        }
        assertEquals(true, isVideoPreview("demo.MOV"))
        assertEquals(false, isVideoPreview("demo.mov.apk"))
        assertEquals(false, isVideoPreview("demo.m3u8"))
    }

    @Test
    fun boundsPdfRastersAndPreservesAspectRatio() {
        val size = pdfRasterSize(1200, 2400, 5000)
        assertEquals(true, size.first * size.second <= 2_000_000)
        assertEquals(size.first * 2, size.second)
        assertEquals(400 to 200, pdfRasterSize(800, 400, 400))
    }

    @Test
    fun selectsOnlySupportedTextPreviews() {
        for (ext in listOf("TXT", "md", "markdown", "JSON")) assertEquals(true, isTextPreview("report.$ext"))
        for (ext in listOf("pdf", "docx", "txt.exe", "js")) assertEquals(false, isTextPreview("report.$ext"))
    }

    @Test
    fun resolvesOfficeTypesWhenThePickerReportsGenericBytes() {
        assertEquals("application/msword", previewMime("report.DOC", "application/octet-stream"))
        assertEquals("application/vnd.ms-excel", previewMime("report.xls", ""))
        assertEquals("application/vnd.ms-powerpoint", previewMime("report.ppt", ""))
        assertEquals("application/vnd.openxmlformats-officedocument.wordprocessingml.document", previewMime("a.docx", ""))
        assertEquals("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", previewMime("a.xlsx", ""))
        assertEquals("application/vnd.openxmlformats-officedocument.presentationml.presentation", previewMime("a.pptx", ""))
        assertEquals("application/pdf", previewMime("a.docx.pdf", "application/pdf"))
        assertEquals("text/plain", previewMime("notes.TXT", "text/html"))
        assertEquals("video/mp4", previewMime("clip.mp4", ""))
    }

    @Test
    fun rejectsUnknownAndInstallableTypesEvenWithMisleadingMetadata() {
        for (name in listOf("a.apk", "a.apks", "a.xapk", "a.aab", "a.sh", "a.py", "a.html", "a.pdf.exe", "unknown")) {
            assertNull(previewMime(name, "application/pdf"))
        }
        assertNull(previewMime("notes.txt", "application/vnd.android.package-archive"))
    }
}
