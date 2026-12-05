package dev.hird.android.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class BrowserModelTest {
    @Test fun phoneOffersOnlyAnAttachedAlternative() {
        assertEquals("pc", BrowserPlacement("phone", true, true, true).switchTo)
        assertNull(BrowserPlacement("phone", true, true, false).switchTo)
        assertEquals("phone", BrowserPlacement("pc", false, true, true).switchTo)
        assertEquals("phone", BrowserPlacement("phone", false, true, false).switchTo)
        assertNull(BrowserPlacement("pc", false, false, true).switchTo)
    }

    @Test fun loopbackAddressesKeepTheirOriginAndUseTheTunnel() {
        for (address in listOf(
            "http://localhost:5173/home?q=1#id", "http://LOCALHOST.:5173", "https://app.localhost:8443/",
            "http://127.0.0.42:80", "http://0.0.0.0:80", "http://[::]:3030/", "http://[::1]:3030/",
            "http://[::ffff:127.0.0.1]:3030/", "http://169.254.23.1/", "http://[fe80::1]/",
        )) assertEquals(address, BrowserRoute.Tunnel, BrowserRoute.forUrl(address))
    }

    @Test fun publicHttpLoadsDirectlyAndLocalFilesAndNonWebSchemesAreBlocked() {
        for (address in listOf("https://example.com/", "http://localhost.example.org", "http://127.example.org", "http://1.1.1.1/"))
            assertEquals(address, BrowserRoute.Direct, BrowserRoute.forUrl(address))
        for (address in listOf("file:///data/private", "content://provider/path", "javascript:alert(1)", "https://user:password@example.com/", "https://", ""))
            assertEquals(address, BrowserRoute.Blocked, BrowserRoute.forUrl(address))
    }
}
