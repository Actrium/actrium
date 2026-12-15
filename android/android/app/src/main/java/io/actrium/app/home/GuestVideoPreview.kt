package io.actrium.app.home

import android.app.Dialog
import android.graphics.Color
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.FrameLayout
import android.widget.PopupWindow
import androidx.appcompat.app.AppCompatActivity
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.datasource.FileDescriptorDataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.ProgressiveMediaSource
import androidx.media3.ui.PlayerView
import java.util.UUID
import org.json.JSONObject

internal data class VideoPlacement(val session: Int, val top: Double?) {
    fun closes(id: UUID, currentId: UUID, currentSession: Int): Boolean =
        top == null && id == currentId && session == currentSession

    companion object {
        fun parse(value: JSONObject): VideoPlacement {
            val session = (value.get("session") as? Number)?.toDouble()
            require(session != null && session > 0 && session == session.toInt().toDouble())
            val top = if (value.has("top")) (value.get("top") as? Number)?.toDouble() else null
            require(!value.has("top") || (top != null && top in 52.0..16384.0))
            return VideoPlacement(session.toInt(), top)
        }
    }
}

/** A non-focusable subwindow keeps native playback above the renderer SurfaceView and below the RN header. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class GuestVideoPreview(
    private val activity: AppCompatActivity,
    private val anchor: View,
    val fileId: UUID,
    val session: Int,
    private val top: Double,
) : Player.Listener {
    private val view = PlayerView(activity).apply { setBackgroundColor(Color.BLACK) }
    private val frame = FrameLayout(activity)
    private val popup = PopupWindow(frame).apply { setIsLaidOutInScreen(true) }
    private var dialog: Dialog? = null
    private var descriptor: ParcelFileDescriptor? = null
    private var player: ExoPlayer? = null
    private var visible = false
    private val reposition = View.OnLayoutChangeListener { _, _, _, _, _, _, _, _, _ -> layout() }

    fun start(input: ParcelFileDescriptor, size: Long) {
        check(anchor.isAttachedToWindow && size > 0) { "The video is unavailable" }
        val exo = ExoPlayer.Builder(activity).build()
        player = exo
        exo.addListener(this)
        exo.setHandleAudioBecomingNoisy(true)
        // Progressive playback can only read the borrowed descriptor, even if the media contains URLs.
        val source = ProgressiveMediaSource.Factory {
            FileDescriptorDataSource(input.fileDescriptor, 0, size)
        }.createMediaSource(MediaItem.fromUri(Uri.parse("file:///attachment")))
        view.player = exo
        view.setFullscreenButtonClickListener { full -> if (full) enterFullscreen() else dialog?.dismiss() }
        frame.addView(view, FrameLayout.LayoutParams(-1, -1))
        anchor.addOnLayoutChangeListener(reposition)
        exo.setMediaSource(source)
        exo.prepare()
        setVisible(activity.lifecycle.currentState.isAtLeast(androidx.lifecycle.Lifecycle.State.RESUMED))
        descriptor = input
    }

    private fun layout() {
        if (!visible || dialog != null || !anchor.isAttachedToWindow) return
        val y = (top * anchor.resources.displayMetrics.density).toInt()
        val height = anchor.height - y
        if (anchor.width <= 0 || height <= 0) {
            popup.dismiss()
            return
        }
        val location = IntArray(2)
        anchor.getLocationOnScreen(location)
        if (popup.isShowing) {
            popup.update(location[0], location[1] + y, anchor.width, height)
        } else {
            popup.width = anchor.width
            popup.height = height
            popup.showAtLocation(anchor, Gravity.TOP or Gravity.LEFT, location[0], location[1] + y)
        }
    }

    private fun enterFullscreen() {
        if (dialog != null || !visible) return
        popup.dismiss()
        frame.removeView(view)
        val full = Dialog(activity, android.R.style.Theme_Material_NoActionBar_Fullscreen)
        dialog = full
        full.setContentView(view)
        full.setOnDismissListener {
            (view.parent as? ViewGroup)?.removeView(view)
            dialog = null
            if (player != null) {
                frame.addView(view, FrameLayout.LayoutParams(-1, -1))
                view.setFullscreenButtonState(false)
                layout()
            }
        }
        full.show()
    }

    fun setVisible(show: Boolean) {
        visible = show
        if (show) {
            layout()
        } else {
            player?.pause()
            dialog?.dismiss()
            popup.dismiss()
        }
    }

    override fun onPlaybackStateChanged(playbackState: Int) {
        if (playbackState == Player.STATE_READY && player?.currentTracks?.isTypeSelected(C.TRACK_TYPE_VIDEO) != true) {
            playbackFailed()
        }
    }

    override fun onPlayerError(error: PlaybackException) = playbackFailed()

    private fun playbackFailed() {
        player?.pause()
        view.useController = false
        view.setCustomErrorMessage("Cannot play this video. Try Open in…")
        dialog?.dismiss()
    }

    fun close() {
        anchor.removeOnLayoutChangeListener(reposition)
        setVisible(false)
        view.player = null
        player?.removeListener(this)
        player?.release()
        player = null
        descriptor?.close()
        descriptor = null
    }
}
