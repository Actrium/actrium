package io.actrium.app.renderer

/** One origin-scoped request from sandboxed JS to the trusted host process. */
data class KeelCapabilityRequest(
    val tabId: String,
    val frontRevision: String,
    val fingerprint: String,
    val profileJson: String?,
    val packageBytes: ByteArray?,
    val moduleId: String,
    val method: String,
    val payloadJson: String,
)

data class KeelCapabilityResult(
    val success: Boolean,
    val payload: String,
) {
    companion object {
        fun success(payloadJson: String = "null") = KeelCapabilityResult(true, payloadJson)
        fun failure(message: String) = KeelCapabilityResult(false, message)
    }
}

fun interface KeelCapabilityHandler {
    /** Implementations must invoke [completion] exactly once, now or later. */
    fun handle(
        request: KeelCapabilityRequest,
        completion: (KeelCapabilityResult) -> Unit,
    )
}
