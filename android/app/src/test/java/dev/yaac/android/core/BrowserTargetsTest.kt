package dev.yaac.android.core

import org.junit.Assert.assertEquals
import org.junit.Test

class BrowserTargetsTest {
    private val nativeApp = WebHandler("native.app", "VerifiedLink", false)
    private val browser = WebHandler("preferred.browser", "Browser", true)
    private val anotherBrowser = WebHandler("other.browser", "Browser", true)

    @Test fun preferredAppLinkCannotBecomeTheConfirmedLaunchTarget() {
        assertEquals(listOf(browser, anotherBrowser),
            browserTargets(nativeApp.packageName, listOf(nativeApp, browser, anotherBrowser)))
        assertEquals(emptyList<WebHandler>(), browserTargets(nativeApp.packageName, listOf(nativeApp)))
    }

    @Test fun confirmedLinkTargetsTheExplicitDefaultBrowserActivity() {
        assertEquals(listOf(browser),
            browserTargets(browser.packageName, listOf(nativeApp, anotherBrowser, browser)))
    }
}
