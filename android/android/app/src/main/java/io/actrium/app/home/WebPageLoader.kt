package io.actrium.app.home

/** An http(s) navigation requested by the address bar, together with the
 *  navigation generation that produced it. Web pages need no verification
 *  funnel, so the state machine hands them straight to this loader. */
data class WebNavigation(
    val url: String,
    val navigationGeneration: Int,
)

/** Loads an http(s) page into the content-area WebView. The implementation
 *  lives in the Activity; the state machine stays free of UI objects. */
fun interface WebPageLoader {
    fun load(navigation: WebNavigation)
}
