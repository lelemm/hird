package dev.hird.android.ui

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class BatteryGuidanceTest {
    private fun app(name: String, status: BatteryStatus) = BatteryAppStatus(name, "pkg.$name", status)

    @Test
    fun dismissible_hint_shows_only_when_an_app_is_optimized_and_not_dismissed() {
        val hirdOptimized = listOf(app("HIRD", BatteryStatus.Optimized), app("Tailscale", BatteryStatus.Exempt))
        val tailscaleOptimized = listOf(app("HIRD", BatteryStatus.Exempt), app("Tailscale", BatteryStatus.Optimized))
        val bothExempt = listOf(app("HIRD", BatteryStatus.Exempt), app("Tailscale", BatteryStatus.Exempt))
        val tailscaleMissing = listOf(app("HIRD", BatteryStatus.Exempt), app("Tailscale", BatteryStatus.Missing))
        val unknownOnly = listOf(app("HIRD", BatteryStatus.Exempt), app("Tailscale", BatteryStatus.Unknown))

        assertTrue(showBatteryGuidance(hirdOptimized, permanent = false, dismissed = false))
        assertTrue(showBatteryGuidance(tailscaleOptimized, permanent = false, dismissed = false))
        assertFalse(showBatteryGuidance(hirdOptimized, permanent = false, dismissed = true))
        assertFalse(showBatteryGuidance(bothExempt, permanent = false, dismissed = false))
        assertFalse(showBatteryGuidance(tailscaleMissing, permanent = false, dismissed = false))
        assertFalse(showBatteryGuidance(unknownOnly, permanent = false, dismissed = false))
        assertFalse(showBatteryGuidance(emptyList(), permanent = false, dismissed = false))
    }

    @Test
    fun permanent_guidance_stays_visible_in_advanced_settings() {
        val bothExempt = listOf(app("HIRD", BatteryStatus.Exempt), app("Tailscale", BatteryStatus.Exempt))
        assertTrue(showBatteryGuidance(bothExempt, permanent = true, dismissed = false))
        assertTrue(showBatteryGuidance(bothExempt, permanent = true, dismissed = true))
        assertTrue(showBatteryGuidance(emptyList(), permanent = true, dismissed = true))
    }

    @Test
    fun settings_shortcut_visibility_follows_status_and_permanence() {
        assertTrue(showBatterySettingsAction(BatteryStatus.Optimized, permanent = false))
        assertTrue(showBatterySettingsAction(BatteryStatus.Unknown, permanent = false))
        assertFalse(showBatterySettingsAction(BatteryStatus.Exempt, permanent = false))
        assertFalse(showBatterySettingsAction(BatteryStatus.Missing, permanent = false))

        assertTrue(showBatterySettingsAction(BatteryStatus.Optimized, permanent = true))
        assertTrue(showBatterySettingsAction(BatteryStatus.Unknown, permanent = true))
        assertTrue(showBatterySettingsAction(BatteryStatus.Exempt, permanent = true))
        assertFalse(showBatterySettingsAction(BatteryStatus.Missing, permanent = true))
    }
}
