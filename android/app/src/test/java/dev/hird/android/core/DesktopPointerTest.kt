package dev.hird.android.core

import org.junit.Assert.*
import org.junit.Test

class DesktopPointerTest {
    @Test fun shapeChangesDoNotReplayOldMotionAcrossLocalMoves() {
        val first = DesktopPointer.decode(jsonOf("stream" to 4, "position" to listOf(123, 98)))!!
        val hidden = DesktopPointer.decode(jsonOf("stream" to 4, "shape" to mapOf("kind" to "hidden")))!!
        val merged = hidden.mergedWith(first)
        assertSame(first.position, merged.position)
        assertTrue(merged.shape!!.hidden)
        assertSame(merged.shape, first.mergedWith(merged).shape)
        assertNull(hidden.mergedWith(DesktopPointer(5, first.position, null)).position)
    }

    @Test fun badHotspotAndOversizedBitmapFallBackToArrow() {
        for (size in listOf(1, 385)) {
            val shape = mapOf("kind" to "bitmap", "width" to size, "height" to 1,
                "hotspot" to listOf(1, 0), "rgba" to "AAAAAA==")
            val arrow = DesktopPointer.decode(jsonOf("stream" to 5, "shape" to shape))!!.shape!!
            assertNull(arrow.bitmap)
            assertFalse(arrow.hidden)
        }
    }
}
