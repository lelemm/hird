package dev.hird.android.notify

/**
 * Main-thread gate between requesting a foreground service and Android actually promoting it.
 * An asynchronous start or action from an old call must not authorize an ongoing notification
 * or microphone for its replacement.
 */
internal class CallNotificationLifecycle {
    private var requested: String? = null
    private var promoted: String? = null

    fun request(id: String) {
        requested = id
        promoted = null
    }

    fun isRequested(id: String?) = id != null && requested == id

    fun promote(id: String): Boolean {
        if (!isRequested(id)) return false
        promoted = id
        return true
    }

    fun canUpdate(id: String?) = isRequested(id) && promoted == id

    /** Pending starts still need to complete Android's foreground-service handshake. */
    fun finish(id: String): Boolean {
        if (!isRequested(id)) return false
        val wasPromoted = promoted == id
        requested = null
        promoted = null
        return wasPromoted
    }

    fun destroyed(id: String?) {
        if (id != null) finish(id)
    }
}
