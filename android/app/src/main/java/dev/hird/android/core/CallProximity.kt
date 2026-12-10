package dev.hird.android.core

import android.content.Context
import android.os.PowerManager
import android.util.Log

/** Native telephony-style screen/touch suppression, scoped to the call and actual earpiece
 * route. Android restores the display when the phone moves away; no synthetic touch overlay
 * or sensor polling. Devices without support simply keep their ordinary screen behavior. */
internal class CallProximity(context: Context) {
    private val lock = runCatching {
        val power = context.getSystemService(PowerManager::class.java)
        if (power.isWakeLockLevelSupported(PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK))
            power.newWakeLock(PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK, "hird:call-proximity").apply {
                setReferenceCounted(false)
            }
        else null
    }.getOrNull()

    fun setEnabled(enabled: Boolean) {
        val wakeLock = lock ?: return
        runCatching {
            if (enabled && !wakeLock.isHeld) wakeLock.acquire()
            else if (!enabled && wakeLock.isHeld) wakeLock.release()
        }.onFailure { Log.w("hird-call", "Could not update call proximity wake lock", it) }
    }
}
