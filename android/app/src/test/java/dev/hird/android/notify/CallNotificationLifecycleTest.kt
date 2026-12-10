package dev.hird.android.notify

import org.junit.Assert.*
import org.junit.Test

class CallNotificationLifecycleTest {
    @Test fun requested_is_not_foreground() {
        val gate = CallNotificationLifecycle()
        gate.request("incoming")
        assertFalse(gate.canUpdate("incoming"))
        assertTrue(gate.promote("incoming"))
        assertTrue(gate.canUpdate("incoming"))
        assertTrue(gate.finish("incoming"))
        assertFalse(gate.canUpdate("incoming"))
    }

    @Test fun cancellation_before_promotion_cannot_authorize_updates() {
        val gate = CallNotificationLifecycle()
        gate.request("old")
        assertFalse(gate.finish("old"))
        gate.request("new")
        assertFalse(gate.promote("old"))
        gate.destroyed("old")
        assertFalse(gate.canUpdate("new"))
        assertTrue(gate.promote("new"))
        assertTrue(gate.canUpdate("new"))
    }

    @Test fun stale_destroy_or_action_does_not_clear_the_replacement() {
        val gate = CallNotificationLifecycle()
        gate.request("old")
        gate.promote("old")
        gate.finish("old")
        gate.request("new")
        gate.promote("new")
        gate.destroyed("old")
        assertFalse(gate.finish("old"))
        assertFalse(gate.canUpdate(null))
        assertFalse(gate.canUpdate("old"))
        assertTrue(gate.canUpdate("new"))
    }
}
