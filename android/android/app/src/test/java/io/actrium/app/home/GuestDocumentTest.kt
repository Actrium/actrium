package io.actrium.app.home

import org.junit.Assert.assertEquals
import org.junit.Test

class GuestDocumentTest {
    @Test
    fun resolvesOfficeTypesWhenThePickerReportsGenericBytes() {
        assertEquals("application/msword", previewMime("report.DOC", "application/octet-stream"))
        assertEquals("application/vnd.ms-excel", previewMime("report.xls", ""))
        assertEquals("application/vnd.ms-powerpoint", previewMime("report.ppt", ""))
        assertEquals("application/vnd.openxmlformats-officedocument.wordprocessingml.document", previewMime("a.docx", ""))
        assertEquals("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", previewMime("a.xlsx", ""))
        assertEquals("application/vnd.openxmlformats-officedocument.presentationml.presentation", previewMime("a.pptx", ""))
        assertEquals("application/pdf", previewMime("a.docx.pdf", "application/pdf"))
        assertEquals("application/octet-stream", previewMime("unknown", ""))
    }
}
