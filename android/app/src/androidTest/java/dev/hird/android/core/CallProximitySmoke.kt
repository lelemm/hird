package dev.hird.android.core

import android.app.Instrumentation
import android.content.Intent
import android.hardware.display.DisplayManager
import android.os.PowerManager
import android.os.SystemClock
import android.view.Display
import android.view.WindowManager
import dev.hird.android.MainActivity

/** Device test driven by an emulator console: far -> near -> far -> near after release. */
internal fun Instrumentation.checkCallProximity(): String {
    val power = targetContext.getSystemService(PowerManager::class.java)
    check(power.isWakeLockLevelSupported(PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK)) { "Device has no proximity wake lock" }
    val activity = startActivitySync(Intent(targetContext, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    runOnMainSync { activity.window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) }
    val displays = targetContext.getSystemService(DisplayManager::class.java)
    fun displayState() = displays.getDisplay(Display.DEFAULT_DISPLAY).state
    fun await(state: Int) {
        val until = SystemClock.uptimeMillis() + 15_000
        while (SystemClock.uptimeMillis() < until) {
            if (displayState() == state) return
            SystemClock.sleep(100)
        }
        error("Expected display state $state, got ${displayState()}")
    }
    val proximity = CallProximity(targetContext)
    try {
        await(Display.STATE_ON)
        proximity.setEnabled(true)
        sendStatus(0, android.os.Bundle().apply { putString("stream", "PROXIMITY_READY\n") })
        await(Display.STATE_OFF)
        sendStatus(0, android.os.Bundle().apply { putString("stream", "PROXIMITY_NEAR_OFF\n") })
        await(Display.STATE_ON)
        proximity.setEnabled(false)
        sendStatus(0, android.os.Bundle().apply { putString("stream", "PROXIMITY_RELEASED\n") })
        SystemClock.sleep(2500)
        check(displayState() == Display.STATE_ON) { "Display turned off after release" }
        return "Native proximity: near off, far on, released stays on"
    } finally {
        proximity.setEnabled(false)
        runOnMainSync { activity.finish() }
    }
}
