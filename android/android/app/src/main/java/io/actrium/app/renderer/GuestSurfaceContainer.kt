package io.actrium.app.renderer

import android.content.Context
import android.view.View
import android.widget.FrameLayout

/** The stable root installed into a SurfaceControlViewHost. A surface host
 *  accepts only its first root view, so Guest replacements swap children of
 *  this container instead of calling SurfaceControlViewHost.setView again. */
internal object GuestSurfaceContainer {
    fun create(context: Context, initialView: View? = null): FrameLayout =
        FrameLayout(context).apply {
            initialView?.let {
                addView(
                    it,
                    FrameLayout.LayoutParams(
                        FrameLayout.LayoutParams.MATCH_PARENT,
                        FrameLayout.LayoutParams.MATCH_PARENT,
                    ),
                )
            }
        }

    /** Makes [candidate] the sole displayed child. The first open starts with
     *  an empty container; a refresh replaces the previous child. If removing
     *  the previous child fails, roll back the addition so it remains intact. */
    fun swap(container: FrameLayout, previous: View?, candidate: View) {
        if (previous == null) {
            check(container.childCount == 0) { "The empty surface container already has a child" }
        } else {
            check(previous.parent === container) { "The displayed Guest is not in its surface container" }
        }
        check(candidate.parent == null) { "The candidate Guest is already attached to a parent" }
        container.addView(
            candidate,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
            ),
        )
        try {
            previous?.let(container::removeView)
        } catch (e: Exception) {
            container.removeView(candidate)
            throw e
        }
    }
}
