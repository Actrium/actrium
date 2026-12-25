package io.actrium.app.home

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.Bundle
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import java.io.FileNotFoundException

/**
 * Debug-only stand-in for a DocumentsProvider.
 *
 * Real DocumentsProvider instances are only callable by the system, so this
 * provider advertises the documents interface and mimics the contract the
 * exporter depends on: [delete] is rejected, while
 * [DocumentsContract.deleteDocument] removes the document.
 */
class TestDocumentsProvider : ContentProvider() {
    override fun onCreate(): Boolean = true

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle? {
        if (method != METHOD_DELETE_DOCUMENT) {
            throw UnsupportedOperationException(method)
        }
        val uri = requireNotNull(extras?.getParcelable<Uri>(EXTRA_URI)) {
            "deleteDocument must carry the document uri"
        }
        require(documents.remove(uri.lastPathSegment))
        return Bundle()
    }

    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int =
        throw UnsupportedOperationException("DocumentsProvider rejects ContentResolver.delete")

    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?,
    ): Cursor {
        val id = uri.lastPathSegment ?: throw FileNotFoundException("missing document id")
        if (id !in documents) throw FileNotFoundException(id)
        val cursor = MatrixCursor(projection ?: arrayOf(Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME))
        cursor.newRow()
            .add(Document.COLUMN_DOCUMENT_ID, id)
            .add(Document.COLUMN_DISPLAY_NAME, "$id.zip")
            .add(Document.COLUMN_MIME_TYPE, "application/zip")
        return cursor
    }

    override fun getType(uri: Uri): String = "application/zip"

    override fun insert(uri: Uri, values: ContentValues?): Uri? =
        throw UnsupportedOperationException("insert")

    override fun update(
        uri: Uri,
        values: ContentValues?,
        selection: String?,
        selectionArgs: Array<out String>?,
    ): Int = throw UnsupportedOperationException("update")

    companion object {
        const val AUTHORITY = "io.actrium.app.test.documents"

        // DocumentsContract keeps these constants hidden from the SDK; they are
        // the wire values the framework itself sends.
        private const val METHOD_DELETE_DOCUMENT = "android:deleteDocument"
        private const val EXTRA_URI = "uri"

        private val documents = mutableSetOf("actrium-export")

        fun reset() {
            documents += "actrium-export"
        }
    }
}
