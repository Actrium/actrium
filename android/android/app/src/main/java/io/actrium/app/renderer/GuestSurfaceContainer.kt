package io.actrium.app.renderer

import android.content.Context
import android.view.View
import android.widget.FrameLayout

/** The stable root installed into a SurfaceControlViewHost. A surface host
 *  accepts only its first root view, so Guest replacements swap children of
 *  this container instead of calling SurfaceControlViewHost.setView again. */
internal object GuestSurfaceContainer {
    fun create(context: Context, initialView: View): FrameLayout =
        FrameLayout(context).apply {
            addView(
                initialView,
                FrameLayout.LayoutParams(
                    FrameLayout.LayoutParams.MATCH_PARENT,
                    FrameLayout.LayoutParams.MATCH_PARENT,
                ),
            )
        }

    /** Makes [candidate] the sole displayed child. If removing the previous
     *  child fails, roll back the addition so the old Guest remains intact. */
    fun swap(container: FrameLayout, previous: View, candidate: View) {
        check(previous.parent === container) { "The displayed Guest is not in its surface container" }
        check(candidate.parent == null) { "The candidate Guest is already attached to a parent" }
        container.addView(
            candidate,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
            ),
        )
        try {
            container.removeView(previous)
        } catch (e: Exception) {
            container.removeView(candidate)
            throw e
        }
    }
}
