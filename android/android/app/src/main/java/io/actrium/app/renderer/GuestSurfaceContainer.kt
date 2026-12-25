package io.actrium.app.renderer

import android.content.Context
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.widget.FrameLayout

/** The stable root installed into a SurfaceControlViewHost. A surface host
 *  accepts only its first root view, so Guest replacements swap children of
 *  this container instead of calling SurfaceControlViewHost.setView again. */
internal object GuestSurfaceContainer {
    /** [onTapPresented] runs after a tap that did not scroll. This renderer
     *  process never presents a committed frame by itself — the next input
     *  event does — so a tap that changes local page state would otherwise
     *  stay off screen until the following touch, which then looks like the
     *  action that touch performed. */
    fun create(
        context: Context,
        initialView: View? = null,
        onTapPresented: (() -> Unit)? = null,
    ): FrameLayout =
        TapPresentingLayout(context, onTapPresented).apply {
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

    /** Lets the renderer claim touches over specific Guest controls before
     *  the native editors see them (the container is the first responder on
     *  the embedded surface). */
    fun setTouchInterceptor(container: FrameLayout, interceptor: ((MotionEvent) -> Boolean)?) {
        (container as? TapPresentingLayout)?.touchInterceptor = interceptor
    }
}

private class TapPresentingLayout(
    context: Context,
    private val onTapPresented: (() -> Unit)?,
) : FrameLayout(context) {
    private val touchSlop = ViewConfiguration.get(context).scaledTouchSlop
    private var downX = 0f
    private var downY = 0f
    private var tracking = false

    /** Claims a touch before any child sees it. Return true when consumed. */
    var touchInterceptor: ((MotionEvent) -> Boolean)? = null

    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        if (touchInterceptor?.invoke(event) == true) return true
        var tapped = false
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                downX = event.x
                downY = event.y
                tracking = true
            }
            MotionEvent.ACTION_MOVE -> {
                // A drag that crosses the slop stays a drag even if it returns
                // near its start: the scroll already moved the content.
                if (tracking) {
                    val dx = event.x - downX
                    val dy = event.y - downY
                    if (dx * dx + dy * dy > touchSlop * touchSlop) tracking = false
                }
            }
            MotionEvent.ACTION_UP -> {
                val dx = event.x - downX
                val dy = event.y - downY
                tapped = tracking && dx * dx + dy * dy <= touchSlop * touchSlop
                tracking = false
            }
            MotionEvent.ACTION_CANCEL -> tracking = false
        }
        // Dispatch first: the tap's JS state change is scheduled by the views
        // below, and the caller debounces before presenting it.
        val handled = super.dispatchTouchEvent(event)
        if (tapped) onTapPresented?.invoke()
        return handled
    }
}
