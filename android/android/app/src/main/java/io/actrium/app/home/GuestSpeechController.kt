package io.actrium.app.home

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import io.actrium.app.renderer.KeelCapabilityRequest
import io.actrium.app.renderer.KeelCapabilityResult
import org.json.JSONObject
import java.util.Locale
import java.util.UUID

/** Single-session Android SpeechRecognizer bridge with partial and state events. */
class GuestSpeechController(
    private val activity: AppCompatActivity,
    private val eventSink: (tabId: String, eventName: String, payloadJson: String) -> Unit,
) : KeelCapabilityBroker.SpeechRecognizer {
    private data class PendingPermission(
        val request: KeelCapabilityRequest,
        val sessionId: String,
        val locale: String?,
        val continuous: Boolean,
        val completion: (KeelCapabilityResult) -> Unit,
    )

    private inner class Session(
        val request: KeelCapabilityRequest,
        val sessionId: String,
        val locale: String?,
        val continuous: Boolean,
        val completion: (KeelCapabilityResult) -> Unit,
    ) : RecognitionListener {
        val token = UUID.randomUUID().toString()
        val recognizer = SpeechRecognizer.createSpeechRecognizer(activity)
        val transcripts = mutableListOf<String>()
        var stopping = false
        var settled = false
        var restart: Runnable? = null
        var timeout: Runnable? = null

        fun start() {
            recognizer.setRecognitionListener(this)
            emitState("recording")
            listen()
            if (!settled) armTimeout()
        }

        fun listen() {
            if (settled || stopping) return
            restart?.let(handler::removeCallbacks)
            restart = null
            val intent = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
                putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
                putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
                putExtra(RecognizerIntent.EXTRA_LANGUAGE, localeForSpeech())
                putExtra(RecognizerIntent.EXTRA_LANGUAGE_PREFERENCE, localeForSpeech())
            }
            try {
                recognizer.startListening(intent)
            } catch (e: Exception) {
                finish(e.message ?: "Speech recognition could not start")
            }
        }

        fun stop() {
            if (settled || stopping) return
            stopping = true
            restart?.let(handler::removeCallbacks)
            timeout?.let(handler::removeCallbacks)
            emitState("finalizing")
            try {
                recognizer.stopListening()
                val finalizingTimeout = Runnable { finish() }
                timeout = finalizingTimeout
                handler.postDelayed(finalizingTimeout, FINALIZE_TIMEOUT_MS)
            } catch (e: Exception) {
                finish(e.message ?: "Speech recognition could not stop")
            }
        }

        fun finish(error: String? = null) {
            if (settled) return
            settled = true
            if (active === this) active = null
            restart?.let(handler::removeCallbacks)
            timeout?.let(handler::removeCallbacks)
            runCatching { recognizer.setRecognitionListener(null) }
            runCatching { recognizer.destroy() }
            if (error != null && transcripts.isEmpty()) {
                completion(KeelCapabilityResult.failure(error))
            } else {
                completion(
                    KeelCapabilityResult.success(
                        JSONObject().put("text", transcripts.joinToString(" ").trim()).toString(),
                    ),
                )
            }
        }

        override fun onReadyForSpeech(params: Bundle?) = emitState("recording")
        override fun onBeginningOfSpeech() = Unit
        override fun onRmsChanged(rmsdB: Float) = Unit
        override fun onBufferReceived(buffer: ByteArray?) = Unit
        override fun onEndOfSpeech() {
            if (!continuous) emitState("finalizing")
        }

        override fun onError(error: Int) {
            if (settled) return
            if (continuous && !stopping && error in setOf(
                    SpeechRecognizer.ERROR_NO_MATCH,
                    SpeechRecognizer.ERROR_SPEECH_TIMEOUT,
                )
            ) {
                scheduleRestart()
            } else if (stopping && transcripts.isNotEmpty()) {
                finish()
            } else {
                finish("Speech recognition failed: $error")
            }
        }

        override fun onResults(results: Bundle?) {
            val text = results?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)
                ?.firstOrNull()?.trim().orEmpty()
            if (text.isNotEmpty()) transcripts += text
            if (continuous && !stopping) scheduleRestart() else finish()
        }

        override fun onPartialResults(partialResults: Bundle?) {
            val text = partialResults?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)
                ?.firstOrNull()?.trim().orEmpty()
            if (text.isEmpty()) return
            eventSink(
                request.tabId,
                "guestSpeechEvent",
                JSONObject()
                    .put("tabId", request.tabId)
                    .put("sessionId", sessionId)
                    .put("type", "interim")
                    .put("text", text)
                    .toString(),
            )
        }

        override fun onEvent(eventType: Int, params: Bundle?) = Unit

        private fun emitState(state: String) {
            if (settled) return
            eventSink(
                request.tabId,
                "guestSpeechEvent",
                JSONObject()
                    .put("tabId", request.tabId)
                    .put("sessionId", sessionId)
                    .put("type", "state")
                    .put("state", state)
                    .toString(),
            )
        }

        private fun scheduleRestart() {
            if (settled || stopping || restart != null) return
            val next = Runnable { listen() }
            restart = next
            handler.postDelayed(next, RESTART_DELAY_MS)
        }

        private fun armTimeout() {
            val next = Runnable {
                if (continuous) stop() else finish("Speech recognition timed out")
            }
            timeout = next
            handler.postDelayed(next, SESSION_TIMEOUT_MS)
        }

        private fun localeForSpeech(): String = locale?.let(Locale::forLanguageTag)?.toLanguageTag()
            ?: Locale.getDefault().toLanguageTag()
    }

    private val handler = Handler(Looper.getMainLooper())
    private var active: Session? = null
    private var pendingPermission: PendingPermission? = null
    private var closed = false
    private val permissionLauncher = activity.registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        val pending = pendingPermission ?: return@registerForActivityResult
        pendingPermission = null
        if (granted) {
            start(pending)
        } else {
            pending.completion(KeelCapabilityResult.failure("Microphone permission denied"))
        }
    }

    override fun recognize(
        request: KeelCapabilityRequest,
        sessionId: String,
        locale: String?,
        continuous: Boolean,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        activity.runOnUiThread {
            if (closed) {
                completion(KeelCapabilityResult.failure("The browser closed"))
                return@runOnUiThread
            }
            if (active != null || pendingPermission != null) {
                completion(KeelCapabilityResult.failure("Speech recognition is already in progress"))
                return@runOnUiThread
            }
            if (!SpeechRecognizer.isRecognitionAvailable(activity)) {
                completion(KeelCapabilityResult.failure("Speech recognition is unavailable"))
                return@runOnUiThread
            }
            if (locale != null && !LOCALE.matches(locale)) {
                completion(KeelCapabilityResult.failure("The speech recognition locale is invalid"))
                return@runOnUiThread
            }
            val pending = PendingPermission(request, sessionId, locale, continuous, completion)
            try {
                if (ContextCompat.checkSelfPermission(activity, Manifest.permission.RECORD_AUDIO) ==
                    PackageManager.PERMISSION_GRANTED
                ) {
                    start(pending)
                } else {
                    pendingPermission = pending
                    permissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
                }
            } catch (e: Exception) {
                if (pendingPermission === pending) pendingPermission = null
                completion(
                    KeelCapabilityResult.failure(e.message ?: "Speech recognition could not start"),
                )
            }
        }
    }

    override fun stop(request: KeelCapabilityRequest, completion: (KeelCapabilityResult) -> Unit) {
        activity.runOnUiThread {
            pendingPermission?.takeIf { it.request.tabId == request.tabId }?.let {
                pendingPermission = null
                it.completion(KeelCapabilityResult.failure("Speech recognition was cancelled"))
            }
            active?.takeIf { it.request.tabId == request.tabId }?.stop()
            completion(KeelCapabilityResult.success())
        }
    }

    fun closeTab(tabId: String) {
        activity.runOnUiThread {
            pendingPermission?.takeIf { it.request.tabId == tabId }?.let {
                pendingPermission = null
                it.completion(KeelCapabilityResult.failure("The guest tab closed"))
            }
            active?.takeIf { it.request.tabId == tabId }?.finish("The guest tab closed")
        }
    }

    fun close() {
        closed = true
        pendingPermission?.completion?.invoke(KeelCapabilityResult.failure("The browser closed"))
        pendingPermission = null
        active?.finish("The browser closed")
        active = null
    }

    private fun start(pending: PendingPermission) {
        if (closed || active != null) {
            pending.completion(KeelCapabilityResult.failure("Speech recognition is unavailable"))
            return
        }
        var session: Session? = null
        try {
            session = Session(
                pending.request,
                pending.sessionId,
                pending.locale,
                pending.continuous,
                pending.completion,
            )
            active = session
            session.start()
        } catch (e: Exception) {
            val message = e.message ?: "Speech recognition could not start"
            if (session != null) {
                session.finish(message)
            } else {
                active = null
                pending.completion(KeelCapabilityResult.failure(message))
            }
        }
    }

    companion object {
        private const val SESSION_TIMEOUT_MS = 120_000L
        private const val FINALIZE_TIMEOUT_MS = 5_000L
        private const val RESTART_DELAY_MS = 250L
        private val LOCALE = Regex("[A-Za-z]{2,8}(?:-[A-Za-z0-9]{1,8})*")
    }
}
