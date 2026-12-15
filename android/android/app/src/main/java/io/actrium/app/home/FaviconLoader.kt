package io.actrium.app.home

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.os.Handler
import android.os.Looper
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors

/**
 * Loads site icons for the start page, mirroring the iOS FaviconCache: one
 * icon per origin fetched from `/favicon.ico`, cached in memory, never
 * carrying cookies. Also answers whether an icon has a transparent background
 * so the tile can put a light plate behind transparent artwork only.
 */
object FaviconLoader {

    /** ConcurrentHashMap rejects null values, so a failed fetch is cached as
     *  a wrapper carrying the null instead of dropping the entry. */
    internal class CachedIcon(val bitmap: Bitmap?)

    private val cache = ConcurrentHashMap<String, CachedIcon>()
    private val executor = Executors.newFixedThreadPool(2)
    private val mainHandler by lazy { Handler(Looper.getMainLooper()) }
    private const val MAX_ICON_BYTES = 1_048_576
    private const val TIMEOUT_MS = 5000

    /** `scheme://host[:port]`, or null for non-web addresses. */
    private fun originOf(address: String): String? {
        val url = runCatching { URL(address) }.getOrNull() ?: return null
        val scheme = url.protocol.lowercase()
        if (scheme != "http" && scheme != "https") return null
        val host = url.host?.lowercase().orEmpty()
        if (host.isEmpty()) return null
        val port = if (url.port > 0) ":${url.port}" else ""
        return "$scheme://$host$port"
    }

    /** Loads the site icon; `callback` runs on the main thread (null when the
     *  site publishes none). Results are cached per origin for the process. */
    fun load(address: String, callback: (Bitmap?) -> Unit) = load(
        address = address,
        downloader = ::download,
        runBackground = { task -> executor.execute(task) },
        postToMain = { task -> mainHandler.post(task) },
        cache = cache,
        callback = callback,
    )

    /** [load] with its threading and network seams exposed so the caching and
     *  failure paths run on the JVM in FaviconLoaderTest. */
    internal fun load(
        address: String,
        downloader: (String) -> Bitmap?,
        runBackground: (() -> Unit) -> Unit,
        postToMain: (() -> Unit) -> Unit,
        cache: MutableMap<String, CachedIcon>,
        callback: (Bitmap?) -> Unit,
    ) {
        val origin = originOf(address)
        if (origin == null) {
            callback(null)
            return
        }
        cache[origin]?.let { cached ->
            postToMain { callback(cached.bitmap) }
            return
        }
        runBackground {
            val bitmap = downloader("$origin/favicon.ico")
            cache[origin] = CachedIcon(bitmap)
            postToMain { callback(bitmap) }
        }
    }

    /** Whether a meaningful share of the icon's samples is see-through: a
     *  logo on a transparent canvas leaves its margins empty, while an icon
     *  that ships a background covers the whole square. Same rule as iOS. */
    fun hasTransparentBackground(bitmap: Bitmap): Boolean {
        val side = 16
        val scaled = Bitmap.createScaledBitmap(bitmap, side, side, true)
        var transparent = 0
        for (y in 0 until side) {
            for (x in 0 until side) {
                if (Color.alpha(scaled.getPixel(x, y)) < 250) transparent++
            }
        }
        if (scaled !== bitmap) scaled.recycle()
        return transparent > (side * side) / 20
    }

    private fun download(iconUrl: String): Bitmap? {
        var connection: HttpURLConnection? = null
        return try {
            connection = (URL(iconUrl).openConnection() as HttpURLConnection).apply {
                connectTimeout = TIMEOUT_MS
                readTimeout = TIMEOUT_MS
                instanceFollowRedirects = true
                setRequestProperty("Accept", "image/*")
            }
            if (connection.responseCode !in 200..299) return null
            if (connection.contentLengthLong > MAX_ICON_BYTES) return null
            val bytes = connection.inputStream.use { input ->
                val buffer = java.io.ByteArrayOutputStream()
                val chunk = ByteArray(8192)
                var total = 0
                while (true) {
                    val read = input.read(chunk)
                    if (read < 0) break
                    total += read
                    if (total > MAX_ICON_BYTES) return null
                    buffer.write(chunk, 0, read)
                }
                buffer.toByteArray()
            }
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
        } catch (_: Exception) {
            null
        } finally {
            connection?.disconnect()
        }
    }
}
