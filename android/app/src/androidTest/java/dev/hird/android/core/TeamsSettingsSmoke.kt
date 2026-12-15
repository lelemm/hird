package dev.hird.android.core

import android.Manifest.permission.CAMERA
import android.Manifest.permission.RECORD_AUDIO
import android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_BACK
import android.app.Instrumentation
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager.PERMISSION_DENIED
import android.os.SystemClock
import android.view.accessibility.AccessibilityNodeInfo
import dev.hird.android.ui.TeamsSettingsFixtureActivity

internal fun Instrumentation.checkTeamsSettings(): String {
    fun find(label: String): AccessibilityNodeInfo {
        fun search(node: AccessibilityNodeInfo?): AccessibilityNodeInfo? {
            if (node == null) return null
            if (node.text?.toString() == label) return node
            for (i in 0 until node.childCount) search(node.getChild(i))?.let { return it }
            return null
        }

        val deadline = SystemClock.uptimeMillis() + 5_000
        do {
            search(uiAutomation.rootInActiveWindow)?.let { return it }
            SystemClock.sleep(50)
        } while (SystemClock.uptimeMillis() < deadline)
        error("Missing Teams setting: $label")
    }

    fun click(label: String) {
        var node: AccessibilityNodeInfo? = find(label)
        while (node != null) {
            if (node.isClickable && node.performAction(AccessibilityNodeInfo.ACTION_CLICK)) return
            node = node.parent
        }
        error("Cannot activate Teams setting: $label")
    }

    val activity = startActivitySync(Intent()
        .setClassName(targetContext.packageName, "dev.hird.android.ui.TeamsSettingsFixtureActivity")
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) as TeamsSettingsFixtureActivity
    try {
        find("Off")
        click("Observe Teams media offer")
        runOnMainSync { check(activity.mode == "observe") }
        click("Use this device for Teams calls (experimental)")
        runOnMainSync { check(activity.mode == "calls") }
        find("Allow this device to answer Teams' media offer")
        find("No Teams media opening")
        check(targetContext.checkSelfPermission(RECORD_AUDIO) == PERMISSION_DENIED)
        check(targetContext.checkSelfPermission(CAMERA) == PERMISSION_DENIED)
        click("Copy sanitized Teams trace")
        waitForIdleSync()
        runOnMainSync {
            val clipboard = requireNotNull(activity.getSystemService(ClipboardManager::class.java))
            check(clipboard.primaryClip?.getItemAt(0)?.text == "synthetic timing data")
            clipboard.clearPrimaryClip()
        }
        click("Allow this device to answer Teams' media offer")
        val deadline = SystemClock.uptimeMillis() + 5_000
        while (uiAutomation.rootInActiveWindow?.packageName?.endsWith("permissioncontroller") != true) {
            check(SystemClock.uptimeMillis() < deadline) { "Microphone permission dialog did not open" }
            SystemClock.sleep(50)
        }
        check(uiAutomation.performGlobalAction(GLOBAL_ACTION_BACK))
        find("Allow this device to answer Teams' media offer")
        check(targetContext.checkSelfPermission(RECORD_AUDIO) == PERMISSION_DENIED)
        return "Teams modes, device consent, status and explicit trace copy passed"
    } finally {
        runOnMainSync { activity.finish() }
    }
}
