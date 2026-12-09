package io.actrium.app.home

import android.content.Context
import io.actrium.app.rust.ActriumCore

/**
 * Stable per-installation identifier fed into `parseActrUri` for local-Realm
 * address resolution. Mirrors the macOS InstallationIdProvider (UserDefaults
 * `actr.installationId`).
 */
object InstallationIdProvider {

    private const val PREFS = "actr.installation"
    private const val KEY = "installationId"

    @Volatile
    private var cached: String? = null

    @Synchronized
    fun getOrCreate(context: Context): String {
        cached?.let { return it }
        val prefs = context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val existing = prefs.getString(KEY, null)
        if (existing != null && runCatching { ActriumCore.validateInstallationId(existing) }.isSuccess) {
            cached = existing
            return existing
        }
        val created = ActriumCore.generateInstallationId()
        prefs.edit().putString(KEY, created).apply()
        cached = created
        return created
    }
}
