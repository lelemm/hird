package dev.yaac.android.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class HtmlPermissionsTest {
    @Test fun grantsAreIndependentAndKeepTheSandbox() {
        for (scripts in listOf(false, true)) for (network in listOf(false, true)) {
            val directives = HtmlPermissions(scripts, network).policy.split("; ").associate {
                it.substringBefore(' ') to it.substringAfter(' ', "")
            }
            assertEquals(if (scripts) "allow-scripts" else "", directives["sandbox"])
            assertFalse(directives.values.any { "allow-same-origin" in it || " file:" in it })
            assertEquals("'none'", directives["default-src"])
            assertEquals("'none'", directives["form-action"])
            assertEquals("'none'", directives["frame-ancestors"])
            assertEquals(network, "https:" in directives.getValue("img-src"))
            assertEquals(network, "wss:" in directives.getValue("connect-src"))
            assertEquals(scripts && network, "https:" in directives.getValue("script-src"))
            if (scripts) assertTrue("'unsafe-inline'" in directives.getValue("script-src"))
            else assertEquals("'none'", directives["script-src"])
        }
    }
}
