package io.actrium.app.home

import android.content.Context
import io.actrium.app.core.actr.CoreGuestStorage
import io.actrium.app.renderer.KeelCapabilityRequest
import io.actrium.app.renderer.KeelCapabilityResult
import io.actrium.app.rust.GuestLocalStorageDeadline
import io.actrium.app.rust.GuestLocalStorageItem
import org.json.JSONObject
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.TimeUnit
import uniffi.actrium_core.GuestLocalStorageMutation.Remove
import uniffi.actrium_core.GuestLocalStorageMutation.Replace
import uniffi.actrium_core.GuestLocalStorageMutation.Set
import io.actrium.app.rust.GuestLocalStorage as CoreLocalStorage

/**
 * Transactional, publisher-scoped storage for Guest values and files.
 * Isolation matches macOS: the signed package principal carries the verified Realm's
 * applicationTemplateId, which actrium-core maps to `publisher-template:{identity}:{templateId}`.
 */
class GuestLocalStorage(
    context: Context,
    storageDirectory: File? = null,
    private val importer: GuestFileImportController? = null,
) : KeelCapabilityBroker.LocalStorage {
    private val appContext = context.applicationContext
    private val storageDirectory = storageDirectory
    private val executor = Executors.newSingleThreadExecutor()
    private var isolatedStores: CoreGuestStorage.Stores? = null
    private var closed = false

    private data class Binding(
        val document: String = java.util.UUID.randomUUID().toString(),
        val frontRevision: String,
        val origin: String,
        val principal: String,
        val publisherIdentity: String,
    )

    private val bindings = mutableMapOf<String, Binding>()

    override fun perform(
        request: KeelCapabilityRequest,
        operation: String,
        input: JSONObject,
        completion: (KeelCapabilityResult) -> Unit,
    ) {
        try {
            executor.execute {
                if (closed) {
                    completion(KeelCapabilityResult.failure("Local storage is closed"))
                    return@execute
                }
            try {
                val profile = request.profileJson?.let { JSONObject(it) }
                    ?: error("The verified Guest profile is unavailable")
                val frontType = profile.optString("frontType").takeIf { it.isNotEmpty() }
                    ?: error("The verified Guest package type is unavailable")
                val signingKey = profile.optString("trustedFrontKeyBase64").takeIf { it.isNotEmpty() }
                    ?: error("The verified Guest signing key is unavailable")
                val templateId = profile.optString("applicationTemplateId").takeIf { it.isNotEmpty() }
                    ?: error("The verified Guest application template is unavailable")
                val publisherIdentity = profile.optString("publisherStorageIdentity").takeIf { it.isNotEmpty() }
                    ?: error("The verified Publisher storage identity is unavailable")
                require(request.frontRevision.isNotEmpty()) { "The Front revision is unavailable" }

                // The signed storage principal uses the program name without its package version.
                val program = frontType.substringBeforeLast('@', missingDelimiterValue = frontType)
                val principal = "signed:$signingKey:$program:$templateId"
                val store = guestStore()
                val binding = bindings[request.tabId]
                    ?.takeIf {
                        it.frontRevision == request.frontRevision &&
                            it.principal == principal &&
                            it.publisherIdentity == publisherIdentity
                    }
                    ?: Binding(
                        frontRevision = request.frontRevision,
                        origin = store.resolveSignedOrigin(principal, publisherIdentity, null),
                        principal = principal,
                        publisherIdentity = publisherIdentity,
                    ).also { bindings[request.tabId] = it }
                val deadline = OperationDeadline()

                val result = when (operation) {
                    "get", "save", "remove" -> {
                        require(request.moduleId == "host:file-storage")
                        val action = input.getString("action")
                        require(when (operation) {
                            "save" -> action in setOf("write", "abort", "finish")
                            "get" -> action == "get" || action == "read" || action == "open"
                            else -> action == "remove"
                        })
                        require(store.authorizedSignedOrigin(principal, publisherIdentity) == binding.origin)
                        if (action == "open") {
                            val registry = checkNotNull(importer)
                            val id = input.getString("fileId")
                            val metadata = JSONObject(store.fileOperation(binding.origin, binding.document,
                                JSONObject().put("action", "get").put("fileId", id).toString()))
                            val staged = File(store.stageFile(binding.origin, id, appContext.cacheDir.absolutePath))
                            quote(registry.registerStored(request, staged, metadata.getString("name"), metadata.getString("type")))
                        } else {
                            store.fileOperation(binding.origin, binding.document, input.toString())
                        }
                    }
                    "getItem" -> store.readAuthorized(
                        binding.origin, binding.principal, binding.publisherIdentity,
                        input.getString("key"), deadline,
                    )?.let(::quote) ?: "null"
                    "setItem" -> {
                        store.writeAuthorized(
                            binding.origin, binding.principal, binding.publisherIdentity,
                            Set(input.getString("key"), input.getString("value")),
                            deadline,
                        )
                        "null"
                    }
                    "removeItem" -> {
                        store.writeAuthorized(
                            binding.origin, binding.principal, binding.publisherIdentity,
                            Remove(input.getString("key")),
                            deadline,
                        )
                        "null"
                    }
                    "replaceItems" -> {
                        store.writeAuthorized(
                            binding.origin, binding.principal, binding.publisherIdentity,
                            parseReplacement(input),
                            deadline,
                        )
                        "null"
                    }
                    else -> error("Unsupported local storage operation")
                }
                completion(KeelCapabilityResult.success(result))
                } catch (e: Exception) {
                    completion(KeelCapabilityResult.failure(e.message ?: "Local storage operation failed"))
                }
            }
        } catch (_: RejectedExecutionException) {
            completion(KeelCapabilityResult.failure("Local storage is closed"))
        }
    }

    private fun guestStore(): CoreLocalStorage {
        storageDirectory?.let { directory ->
            return isolatedStores?.guest ?: CoreGuestStorage.openForTesting(directory)
                .also { isolatedStores = it }.guest
        }
        return CoreGuestStorage.guestStore(appContext)
    }

    private fun parseReplacement(input: JSONObject): Replace {
        val key = input.getString("key")
        val replacement = input.getJSONObject("replacement")
        val expected = if (replacement.isNull("expected")) null else replacement.getString("expected")
        val removals = replacement.getJSONArray("remove")
        val writes = replacement.getJSONArray("set")
        require(removals.length() <= MAX_BATCH_ITEMS && writes.length() <= MAX_BATCH_ITEMS) {
            "The local storage replacement exceeds 1024 operations"
        }
        val remove = (0 until removals.length()).map { removals.getString(it) }
        val set = (0 until writes.length()).map { index ->
            val item = writes.getJSONObject(index)
            GuestLocalStorageItem(key = item.getString("key"), value = item.getString("value"))
        }
        return Replace(key, expected, remove, set)
    }

    private fun quote(value: String): String = JSONObject.quote(value)

    fun close() {
        if (closed || executor.isShutdown) return
        executor.execute {
            closed = true
            isolatedStores?.let {
                runCatching { it.guest.close() }
                runCatching { it.publisher.close() }
                isolatedStores = null
            }
        }
        executor.shutdown()
    }

    private class OperationDeadline : GuestLocalStorageDeadline {
        private val expiresAt = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
        override fun expired(): Boolean = System.nanoTime() >= expiresAt
    }

    companion object {
        private const val MAX_BATCH_ITEMS = 1024
    }
}
