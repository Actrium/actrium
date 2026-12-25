package io.actrium.app.home

import android.content.ContentResolver
import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class GuestFileExportDiscardInstrumentedTest {
    private val context: Context
        get() = ApplicationProvider.getApplicationContext()

    private val destination: Uri = DocumentsContract.buildDocumentUri(
        TestDocumentsProvider.AUTHORITY,
        "actrium-export",
    )

    @Before
    fun setUp() {
        TestDocumentsProvider.reset()
    }

    @Test
    fun exportDiscardsTheDestinationThroughDocumentsContract() {
        assertTrue(documentExists(context.contentResolver, destination))
        assertTrue(discardExportDocument(context, destination))
        assertFalse(documentExists(context.contentResolver, destination))
    }

    @Test
    fun contentResolverDeleteIsRejectedLikeOnASystemDocumentsProvider() {
        assertThrows(UnsupportedOperationException::class.java) {
            context.contentResolver.delete(destination, null, null)
        }
        assertTrue(documentExists(context.contentResolver, destination))
    }

    private fun documentExists(resolver: ContentResolver, uri: Uri): Boolean =
        runCatching {
            resolver.query(uri, arrayOf(DocumentsContract.Document.COLUMN_DOCUMENT_ID), null, null, null)
                ?.use { it.count > 0 } ?: false
        }.getOrDefault(false)
}
