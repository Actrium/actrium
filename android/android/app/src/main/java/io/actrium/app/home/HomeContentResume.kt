package io.actrium.app.home

/**
 * What the home screen's content area does when HomeActivity resumes from the
 * tab overview: which tab (if any) takes the area over and how.
 *
 * The start page view is the last child of the content stack, so it paints
 * above the guest surface and the WebView. Every plan that puts a tab's
 * content on screen must therefore dismiss the start page overlay first —
 * [HomeContentResumePolicy.dismissesStartPage] names that requirement so the
 * activity applies it on each path and the sequence start page -> select
 * loaded guest tab -> guest surface shown is covered by unit tests.
 */
internal sealed interface HomeContentResume {
    /** The active tab already owns the content area. */
    data object Keep : HomeContentResume

    /** No tab is active: show the start page overlay over a blank area. */
    data object StartPage : HomeContentResume

    /** Reattach an already-loaded guest tab; it takes over the content area. */
    data class ShowLoadedGuest(val tab: GuestTabStore.GuestTab) : HomeContentResume

    /** Resolve an unloaded tab's address through the verified navigation path. */
    data class Navigate(val address: String) : HomeContentResume
}

internal object HomeContentResumePolicy {

    /** Decides what the content area does for the active tab after the
     *  overview closed. */
    fun resolve(
        active: GuestTabStore.GuestTab?,
        displayedTabId: String?,
    ): HomeContentResume = when {
        active == null -> HomeContentResume.StartPage
        active.tabId == displayedTabId -> HomeContentResume.Keep
        active.isLoaded -> HomeContentResume.ShowLoadedGuest(active)
        else -> HomeContentResume.Navigate(active.address)
    }

    /** Whether applying [resume] puts a tab's content on screen. Such a
     *  transition must dismiss the start page overlay first, or the overlay
     *  covers the incoming tab. */
    fun dismissesStartPage(resume: HomeContentResume): Boolean = when (resume) {
        is HomeContentResume.ShowLoadedGuest, is HomeContentResume.Navigate -> true
        HomeContentResume.Keep, HomeContentResume.StartPage -> false
    }
}
