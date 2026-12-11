package dev.hird.android.core

import android.app.Instrumentation
import android.content.Intent
import android.os.SystemClock
import android.view.accessibility.AccessibilityNodeInfo
import androidx.compose.runtime.MutableState
import dev.hird.android.notify.CallActivity

/** Isolated UI-only device smoke: no microphone, Telecom connection, controller or provider.
 * Seed the existing process-owned observable state in the test APK, never in production. */
internal fun Instrumentation.checkCallUi(): String {
    @Suppress("UNCHECKED_CAST")
    fun <T> fixture(name: String, value: T) {
        val field = CallManager::class.java.getDeclaredField(name + "\$delegate")
        field.isAccessible = true
        (field.get(CallManager) as MutableState<T>).value = value
    }

    fun find(label: String): AccessibilityNodeInfo {
        val until = SystemClock.uptimeMillis() + 10_000
        while (SystemClock.uptimeMillis() < until) {
            val root = uiAutomation.rootInActiveWindow
            fun search(node: AccessibilityNodeInfo?): AccessibilityNodeInfo? {
                if (node == null) return null
                if (node.text?.toString()?.contains(label) == true || node.contentDescription?.toString()?.contains(label) == true) return node
                for (i in 0 until node.childCount) search(node.getChild(i))?.let { return it }
                return null
            }
            search(root)?.let { return it }
            SystemClock.sleep(100)
        }
        error("Missing UI element: $label")
    }

    fun click(label: String) {
        var node: AccessibilityNodeInfo? = find(label)
        while (node != null) {
            if (node.isClickable && node.performAction(AccessibilityNodeInfo.ACTION_CLICK)) return
            node = node.parent
        }
        error("Cannot click: $label")
    }

    runOnMainSync {
        fixture("phase", CallPhase.Active)
        fixture("title", "Call UI smoke")
        fixture("output", CallOutput.Speaker)
        fixture("lines", listOf(CallLine(true, "Hello from the user"), CallLine(false, "Hello from the agent", false)))
    }
    try {
        startActivitySync(Intent(targetContext, CallActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        find("Call transcript")
        find("Hello from the user")
        find("Hello from the agent")
        find("Mute")
        find("End call")
        click("Minimize call and open chat")
        find("In a call")
        check(CallManager.phase == CallPhase.Active)
        click("In a call")
        find("Call transcript")
        find("Hello from the agent")
        check(CallManager.phase == CallPhase.Active)
        return "Call screen, live transcript, minimize, banner and reopen passed"
    } finally {
        runOnMainSync { fixture("phase", CallPhase.Idle); fixture("lines", emptyList<CallLine>()) }
    }
}
