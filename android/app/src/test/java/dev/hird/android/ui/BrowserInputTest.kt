package dev.hird.android.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import org.junit.Assert.assertEquals
import org.junit.Test

class BrowserInputTest {
    @Test fun pointerInputReportsTheThreadOrWindowAndSkipsTheManualHandoff() {
        val reports = mutableListOf<String?>()
        val region = Rect(100f, 0f, 500f, 500f)
        val switch = Rect(400f, 20f, 490f, 60f)
        fun input(x: Float, y: Float, thread: String? = "target/thread") {
            reportPointerInput(Offset(x, y), thread, region, switch) { reports.add(it) }
        }

        input(200f, 300f)
        input(50f, 300f)
        input(450f, 40f)
        input(450f, 40f, thread = null)
        assertEquals(listOf("target/thread", null, null), reports)
    }
}
