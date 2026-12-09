package io.actrium.app.home

import io.actrium.app.core.actr.ActrPackageVerifier
import io.actrium.app.core.actr.RealmFrontResolver
import io.actrium.app.core.actr.RealmJoinService
import java.io.File

/**
 * Loads a verified Realm Front into the content-area renderer.
 *
 * The verification funnel supplies trusted archive bytes and profile metadata.
 * The implementation attaches a renderer surface, forwards that package and
 * metadata to the Guest host, and keeps UI/runtime objects out of the ViewModel.
 */
/** A verified Front together with the navigation that produced it. */
data class VerifiedRealmFront(
    val resolved: RealmFrontResolver.ResolvedRealmFront,
    val navigationGeneration: Int,
)

fun interface GuestLoader {
    fun load(result: VerifiedRealmFront)
}

/** Local-package counterpart of [GuestLoader]. */
fun interface LocalGuestLoader {
    fun load(result: ActrPackageVerifier.Result, source: File)
}
