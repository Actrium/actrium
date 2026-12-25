package io.actrium.app.renderer

import android.content.Context
import android.view.View
import android.widget.FrameLayout

/** The stable root of a tab's window. The window outlives a navigation, so
 *  Guest replacements swap children of this container instead of replacing
 *  the window's root view. */
internal object GuestSurfaceContainer {
    fun create(context: Context): FrameLayout = FrameLayout(context)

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
