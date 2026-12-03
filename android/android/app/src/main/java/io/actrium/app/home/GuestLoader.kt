package io.actrium.app.home

import io.actrium.app.core.actr.ActrPackageVerifier
import io.actrium.app.core.actr.RealmFrontResolver
import io.actrium.app.core.actr.RealmJoinService
import java.io.File

/**
 * Loads a verified package into the content area.
 *
 * The verification funnel hands out verified bytes; rendering them
 * (extracting guest.bundle.js and starting KeelHost) is the next step and
 * lives behind this interface so the ViewModel never touches UI or runtime
 * objects. Until a KeelHost implementation exists the shell shows nothing.
 */
fun interface GuestLoader {
    fun load(result: RealmFrontResolver.ResolvedRealmFront)
}

/** Local-package counterpart of [GuestLoader]. */
fun interface LocalGuestLoader {
    fun load(result: ActrPackageVerifier.Result, source: File)
}
