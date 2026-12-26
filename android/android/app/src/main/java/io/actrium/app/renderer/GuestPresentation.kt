package io.actrium.app.renderer

import android.os.Build

/**
 * Which guest presentation mechanism this build uses.
 *
 * Android 13 (API 33) added windowless sub-window support and embedded
 * windows as IME targets in AOSP, so
 * [android.view.SurfaceControlViewHost] works there: the host embeds the
 * renderer's SurfacePackage in its SurfaceView and the platform routes input
 * and the IME to it.
 *
 * Before API 33 the platform rejects popup windows from a windowless
 * hierarchy (the text selection handles and the floating toolbar fail with
 * BadTokenException) and its IME target lookup only considers real windows,
 * so a guest field never gets the keyboard. On those versions the guest is
 * shown in a renderer-owned Activity window instead.
 */
object GuestPresentation {
    /**
     * The SDK level from which the embedded SurfacePackage path works.
     *
     * This is the switch between the two paths: raise it above a test
     * device's SDK level to force the Activity-window path on that device,
     * or lower it to that level or below to force the embedded path. The
     * production value is 33.
     */
    const val EMBEDDED_SURFACE_MIN_SDK = 33

    /** True when the embedded SurfacePackage path is used on this device. */
    val useEmbeddedSurface: Boolean
        get() = Build.VERSION.SDK_INT >= EMBEDDED_SURFACE_MIN_SDK
}
