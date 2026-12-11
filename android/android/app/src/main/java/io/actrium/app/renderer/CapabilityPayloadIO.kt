package io.actrium.app.renderer

import android.os.ParcelFileDescriptor
import java.io.File

/** Moves arbitrary-size capability payloads without Binder's transaction limit. */
internal object CapabilityPayloadIO {
    fun write(cacheDir: File, payload: String): ParcelFileDescriptor {
        val temp = File.createTempFile("keel-capability", ".json", cacheDir)
        try {
            temp.writeText(payload, Charsets.UTF_8)
            // Unlink after opening: the open description and its Binder duplicates
            // remain valid, while no capability data is left in the cache.
            return ParcelFileDescriptor.open(temp, ParcelFileDescriptor.MODE_READ_ONLY)
        } finally {
            temp.delete()
        }
    }

    fun read(fd: ParcelFileDescriptor): String =
        ParcelFileDescriptor.AutoCloseInputStream(fd).use { input ->
            String(input.readBytes(), Charsets.UTF_8)
        }
}
