package dev.hird.android.ui.pane

import android.view.KeyEvent
import android.view.MotionEvent
import org.junit.Assert.*
import org.junit.Test

class TargetPaneTest {
    @Test fun classifyEachPointerIndependently() {
        assertFalse(isMouse(MotionEvent.TOOL_TYPE_FINGER, MotionEvent.ACTION_DOWN))
        assertTrue(isMouse(MotionEvent.TOOL_TYPE_MOUSE, MotionEvent.ACTION_HOVER_MOVE))
        assertTrue(isMouse(MotionEvent.TOOL_TYPE_FINGER, MotionEvent.ACTION_SCROLL))
        assertFalse(isMouse(MotionEvent.TOOL_TYPE_FINGER, MotionEvent.ACTION_MOVE))
    }

    @Test fun hardwareKeysUseDomNamesAndLeaveSystemBackAlone() {
        assertEquals(Triple("F5", "F5", 116), domKey(KeyEvent.KEYCODE_F5, null))
        assertEquals(Triple("a", "KeyA", 65), domKey(KeyEvent.KEYCODE_A, null))
        assertEquals(Triple("Backspace", "Backspace", 8), domKey(KeyEvent.KEYCODE_DEL, null))
        assertNull(domKey(KeyEvent.KEYCODE_BACK, null))
        assertEquals(Triple(" ", "Space", 32), domKey(KeyEvent.KEYCODE_SPACE, " "))
        assertFalse("Space is typed once, by its key", sendsText(KeyEvent.KEYCODE_SPACE, " ", false))
        assertTrue(sendsText(KeyEvent.KEYCODE_A, "a", false))
        assertFalse(sendsText(KeyEvent.KEYCODE_A, "a", true))
    }

    @Test fun acknowledgeOnlyAfterPaintingOnceEvenWhenRedrawn() {
        val events = mutableListOf<String>()
        val picture = CastPicture<String>()
        fun draw() = picture.draw({ events.add("paint $it") }, { events.add("ack $it") })
        draw()
        picture.decoded(1, null)
        draw()
        picture.decoded(2, "JPEG")
        assertTrue(events.isEmpty())
        draw()
        draw()
        picture.decoded(3, "next")
        draw()
        assertEquals(listOf("paint JPEG", "ack 2", "paint JPEG", "paint next", "ack 3"), events)
    }
}
