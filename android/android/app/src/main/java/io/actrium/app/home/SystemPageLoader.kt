package io.actrium.app.home

/** A built-in about: navigation requested by the address bar, together with
 *  its canonical address and the navigation generation that produced it. */
data class SystemPageNavigation(
    val page: SystemPage,
    val address: String,
    val navigationGeneration: Int,
)

/** Loads a built-in system page into the renderer process. The implementation
 *  lives in the Activity; the state machine stays free of UI objects. */
fun interface SystemPageLoader {
    fun load(navigation: SystemPageNavigation)
}
