package dev.yaac.android.core

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ImportsTest {
    private val androidTypes = mapOf("ttf" to "font/ttf", "otf" to "font/otf", "json" to "application/json", "png" to "image/png")

    @Test
    fun aFontPickerAlsoShowsFontsTheirProviderTypesDifferently() {
        val types = ImportPickers.mimeTypes(listOf("ttf", "otf", "ttc", "otc"), androidTypes::get).toList()
        assertTrue(types.containsAll(listOf("font/ttf", "font/otf", "font/*", "application/x-font-ttf", "application/octet-stream")))
        assertEquals(types.distinct(), types)
    }

    @Test
    fun aThemePickerShowsJsonHoweverItIsTyped() {
        val types = ImportPickers.mimeTypes(listOf("JSON"), androidTypes::get).toList()
        assertEquals("application/json", types.first())
        assertTrue(types.containsAll(listOf("text/plain", "application/octet-stream")))
    }

    @Test
    fun themeExportAlwaysCreatesAJsonDocument() {
        assertEquals("application/json", ImportPickers.exportMime("Harbor.json") { null })
        assertEquals("application/json", ImportPickers.exportMime("Harbor.JSON") { "text/plain" })
        assertEquals("image/png", ImportPickers.exportMime("diagram.png", androidTypes::get))
    }

    @Test
    fun anUnknownExtensionOrNoneShowsEverything() {
        assertArrayEquals(arrayOf("*/*"), ImportPickers.mimeTypes(listOf("png", "weird"), androidTypes::get))
        assertArrayEquals(arrayOf("*/*"), ImportPickers.mimeTypes(emptyList(), androidTypes::get))
        assertArrayEquals(arrayOf("image/png"), ImportPickers.mimeTypes(listOf("png"), androidTypes::get))
    }

    @Test
    fun aSkillFolderCopySkipsGitAndStopsJustPastTheLimits() {
        val budget = FolderBudget(maxFiles = 2, maxBytes = 10)
        assertFalse(budget.enter(".git"))
        assertTrue(budget.enter("scripts"))
        assertEquals(11L, budget.nextFile())
        budget.copied(4)
        assertEquals(7L, budget.nextFile())
        budget.copied(4)
        assertFalse(budget.over)
        // A third file is copied, so the controller sees a folder over the limit.
        assertEquals(3L, budget.nextFile())
        assertTrue(budget.over)
        assertNull(budget.nextFile())
        assertFalse(budget.enter("more"))
    }

    @Test
    fun aSkillFolderTooLargeInBytesStopsOneBytePast() {
        val budget = FolderBudget(maxFiles = 64, maxBytes = 10)
        assertEquals(11L, budget.nextFile())
        budget.copied(11)
        assertTrue(budget.over)
        assertNull(budget.nextFile())
    }
}

class ControllerConfigTest {
    private fun parse(s: String) = kotlinx.serialization.json.Json.parseToJsonElement(s) as kotlinx.serialization.json.JsonObject

    @Test
    fun thePhoneNeverAsksForCustomFontFiles() {
        val hub = parse(controllerConfig(Connection("hub", hub = "desk:47380"), "/data/hubs/1"))
        assertEquals("false", hub["customFonts"].toString())
        assertEquals("\"desk:47380\"", hub["hubAddress"].toString())
        assertEquals("\"/data/hubs/1\"", hub["dataDir"].toString())
        val demo = parse(controllerConfig(Connection("demo"), null))
        assertEquals("false", demo["customFonts"].toString())
        assertEquals("\"fleet\"", demo["scenario"].toString())
    }
}
