package io.actrium.app.home

import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.speech.tts.TextToSpeech
import android.speech.tts.UtteranceProgressListener
import androidx.appcompat.app.AppCompatActivity
import io.actrium.app.renderer.KeelCapabilityRequest
import io.actrium.app.renderer.KeelCapabilityResult
import org.json.JSONObject
import java.util.Locale
import java.util.UUID

/** Android TextToSpeech playback with the same per-Guest cancellation contract as macOS. */
class GuestTtsController(
    private val activity: AppCompatActivity,
) : KeelCapabilityBroker.TextToSpeech {
    private data class Session(
        val token: String,
        val engine: TextToSpeech,
        val completion: (KeelCapabilityResult) -> Unit,
        var watchdog: Runnable? = null,
        var settled: Boolean = false,
    )

    private val handler = Handler(Looper.getMainLooper())
    private val sessions = mutableMapOf<String, Session>()
    private var closed = false

    override fun speak(
        request: KeelCapabilityRequest,
        sessionId: String,
        text: String,
        locale: String?,
        voice: String,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        activity.runOnUiThread {
            try {
                if (closed) {
                    completion(KeelCapabilityResult.failure("The browser closed"))
                    return@runOnUiThread
                }
                require(text.isNotBlank()) { "The text-to-speech text is blank" }
                require(locale == null || LOCALE.matches(locale)) { "The text-to-speech locale is invalid" }
                require(voice in setOf("system", "female", "male")) { "The text-to-speech voice is invalid" }
                val key = sessionKey(request.tabId, sessionId)
                stopSession(key)
                val token = UUID.randomUUID().toString()
                var engine: TextToSpeech? = null
                val created = TextToSpeech(activity.applicationContext) { status ->
                    // The listener is allowed to run before the constructor returns.
                    // Posting guarantees that the session and engine are registered first.
                    handler.post {
                        engine?.let { initialize(key, token, it, status, text, locale, voice) }
                    }
                }
                engine = created
                sessions[key] = Session(token, created, completion)
            } catch (e: Exception) {
                completion(
                    KeelCapabilityResult.failure(e.message ?: "Text-to-speech could not start"),
                )
            }
        }
    }

    override fun stop(
        request: KeelCapabilityRequest,
        sessionId: String,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        activity.runOnUiThread {
            stopSession(sessionKey(request.tabId, sessionId))
            completion(KeelCapabilityResult.success())
        }
    }

    fun closeTab(tabId: String) {
        activity.runOnUiThread {
            sessions.filterKeys { it.startsWith("$tabId|") }.keys.toList().forEach(::stopSession)
        }
    }

    fun close() {
        closed = true
        sessions.keys.toList().forEach(::stopSession)
    }

    private fun initialize(
        key: String,
        token: String,
        engine: TextToSpeech,
        status: Int,
        text: String,
        locale: String?,
        voice: String,
    ) {
        val session = sessions[key]?.takeIf { it.token == token && !it.settled } ?: return
        if (status != TextToSpeech.SUCCESS) {
            finish(key, session, failed = true, message = "Text-to-speech initialization failed")
            return
        }
        try {
            configureVoice(engine, locale, voice)
            engine.setOnUtteranceProgressListener(object : UtteranceProgressListener() {
                override fun onStart(utteranceId: String) {
                    handler.post { progress(key, token) }
                }

                override fun onRangeStart(utteranceId: String, start: Int, end: Int, frame: Int) {
                    handler.post { progress(key, token) }
                }

                override fun onDone(utteranceId: String) {
                    handler.post {
                        sessions[key]?.takeIf { it.token == token }?.let {
                            finish(key, it, status = "finished")
                        }
                    }
                }

                @Deprecated("Deprecated Android callback")
                override fun onError(utteranceId: String) {
                    handler.post {
                        sessions[key]?.takeIf { it.token == token }?.let {
                            finish(key, it, failed = true, message = "Text-to-speech playback failed")
                        }
                    }
                }

                override fun onError(utteranceId: String, errorCode: Int) {
                    handler.post {
                        sessions[key]?.takeIf { it.token == token }?.let {
                            finish(key, it, failed = true, message = "Text-to-speech playback failed: $errorCode")
                        }
                    }
                }

                override fun onStop(utteranceId: String, interrupted: Boolean) {
                    handler.post {
                        sessions[key]?.takeIf { it.token == token }?.let {
                            finish(key, it, status = "cancelled")
                        }
                    }
                }
            })
            val result = engine.speak(text, TextToSpeech.QUEUE_FLUSH, Bundle(), token)
            if (result != TextToSpeech.SUCCESS) {
                finish(key, session, failed = true, message = "Text-to-speech could not start")
            } else {
                progress(key, token)
            }
        } catch (e: Exception) {
            finish(key, session, failed = true, message = e.message ?: "The system voice is unavailable")
        }
    }

    private fun configureVoice(engine: TextToSpeech, locale: String?, voice: String) {
        val requestedLocale = locale?.let(Locale::forLanguageTag)
        if (voice == "system") {
            if (requestedLocale != null) {
                val available = engine.isLanguageAvailable(requestedLocale)
                require(available >= TextToSpeech.LANG_AVAILABLE) { "No matching system voice is available" }
                require(engine.setLanguage(requestedLocale) >= TextToSpeech.LANG_AVAILABLE) {
                    "No matching system voice is available"
                }
            }
            return
        }
        val language = requestedLocale ?: Locale.getDefault()
        val candidates = engine.voices.orEmpty().filter {
            it.locale.language.equals(language.language, ignoreCase = true) &&
                (requestedLocale == null || it.locale.toLanguageTag().equals(requestedLocale.toLanguageTag(), true) ||
                    it.locale.language.equals(requestedLocale.language, true))
        }
        val selected = candidates.firstOrNull { it.name.contains(voice, ignoreCase = true) }
            ?: throw IllegalArgumentException("No matching system voice is available")
        require(engine.setVoice(selected) == TextToSpeech.SUCCESS) { "No matching system voice is available" }
    }

    private fun progress(key: String, token: String) {
        val session = sessions[key]?.takeIf { it.token == token && !it.settled } ?: return
        session.watchdog?.let(handler::removeCallbacks)
        val watchdog = Runnable {
            sessions[key]?.takeIf { it.token == token }?.let {
                finish(key, it, failed = true, message = "Text-to-speech playback timed out")
            }
        }
        session.watchdog = watchdog
        handler.postDelayed(watchdog, STALL_TIMEOUT_MS)
    }

    private fun stopSession(key: String) {
        sessions[key]?.let { finish(key, it, status = "cancelled") }
    }

    private fun finish(
        key: String,
        session: Session,
        status: String = "cancelled",
        failed: Boolean = false,
        message: String? = null,
    ) {
        if (session.settled || sessions[key]?.token != session.token) return
        session.settled = true
        sessions.remove(key)
        session.watchdog?.let(handler::removeCallbacks)
        runCatching { session.engine.setOnUtteranceProgressListener(null) }
        runCatching { session.engine.stop() }
        runCatching { session.engine.shutdown() }
        if (failed) {
            session.completion(KeelCapabilityResult.failure(message ?: "Text-to-speech playback failed"))
        } else {
            session.completion(
                KeelCapabilityResult.success(JSONObject().put("status", status).toString()),
            )
        }
    }

    private fun sessionKey(tabId: String, sessionId: String) = "$tabId|$sessionId"

    companion object {
        private const val STALL_TIMEOUT_MS = 30_000L
        private val LOCALE = Regex("[A-Za-z]{2,8}(?:-[A-Za-z0-9]{1,8})*")
    }
}
