package dev.yaac.android.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class ProjectIconTest {
    @Test fun selectsSmallestAdequateVariantAtDeviceDensity() {
        assertEquals(12, projectIconEdge(12f, 1f))
        assertEquals(24, projectIconEdge(12f, 2f))
        assertEquals(40, projectIconEdge(20f, 2f))
        assertEquals(48, projectIconEdge(20f, 2.25f))
        assertEquals(64, projectIconEdge(20f, 3f))
        assertEquals(128, projectIconEdge(32f, 3f))
        assertEquals(128, projectIconEdge(32f, 6f))
    }
}
