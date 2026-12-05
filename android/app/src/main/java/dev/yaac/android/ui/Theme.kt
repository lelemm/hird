package dev.yaac.android.ui

import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.LocalIndication
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.LocalRippleConfiguration
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalConfiguration
import android.content.res.Configuration
import androidx.compose.foundation.text.selection.LocalTextSelectionColors
import androidx.compose.foundation.text.selection.TextSelectionColors
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import dev.yaac.android.R
import dev.yaac.android.core.double
import dev.yaac.android.core.flag
import dev.yaac.android.core.get
import dev.yaac.android.core.long
import dev.yaac.android.core.obj
import dev.yaac.android.core.text
import kotlinx.serialization.json.JsonElement

/** Built-in colors for the connection screen and the interval before the controller starts. */
private val Tokens: List<Triple<String, Long, Long>> = listOf(
    Triple("YaacCanvas", 0x16181D, 0xFFFFFF),
    Triple("YaacPanel", 0x1B1E24, 0xF5F6F8),
    Triple("YaacCard", 0x22262E, 0xF7F8FA),
    Triple("YaacRaised", 0x22262E, 0xF7F8FA),
    Triple("YaacInput", 0x1E2128, 0xF3F4F7),
    Triple("YaacRule", 0x2E333D, 0xDADDE3),
    Triple("YaacText", 0xD8DADE, 0x1A1D23),
    Triple("YaacMuted", 0x9AA2AF, 0x5B6472),
    Triple("YaacAccent", 0xE6E8EC, 0x1A1D23),
    Triple("YaacOnAccent", 0x16181D, 0xFFFFFF),
    Triple("YaacLink", 0xE6E8EC, 0x1A1D23),
    Triple("YaacSelected", 0x2A2E37, 0xE6E8EC),
    Triple("YaacHover", 0x242830, 0xECEEF1),
    Triple("YaacAccentPressed", 0xB4B6BA, 0x515358),
    Triple("YaacPressed", 0x303540, 0xDDE1E7),
    Triple("YaacSelection", 0x3D4451, 0xCBD0D9),
    Triple("YaacUnavailable", 0x8891A0, 0x646E7C),
    Triple("YaacGitAdded", 0x73C991, 0x166F31),
    Triple("YaacGitModified", 0xE2C08D, 0x855D00),
    Triple("YaacGitDeleted", 0xF47C7C, 0xC22E29),
    Triple("YaacUnread", 0x6495ED, 0x4A7FE0),
    Triple("YaacWarning", 0xF2B24C, 0x8F5600),
    Triple("YaacFailure", 0xFF7C87, 0xBF2636),
    Triple("YaacSuccess", 0x4CC38A, 0x17754D),
    Triple("YaacUser", 0x2D333E, 0xE3E7EE),
    Triple("YaacCodeKeyword", 0xC68CFF, 0x8A2BC2),
    Triple("YaacCodeString", 0x9ECE6A, 0x2E7D32),
    Triple("YaacCodeComment", 0x7E9C6E, 0x4E7A3A),
    Triple("YaacCodeNumber", 0xF09A5C, 0xB35000),
    Triple("YaacCodeType", 0x6CC4FF, 0x1A5FB4),
    Triple("YaacDiffAdded", 0x1B322C, 0xE7F5EB),
    Triple("YaacDiffRemoved", 0x39252D, 0xFBEAEC),
    Triple("YaacFast", 0xF5C518, 0x9A7000),
    Triple("YaacUltrafast", 0x5BA8FF, 0x1764BA),
    Triple("YaacShell", 0x9DBF7A, 0x4A6E2C),
    Triple("YaacFocus", 0xC9CED6, 0x3A4050),
)

@Immutable
class YaacColors(val dark: Boolean, private val values: Map<String, Color>) {
    operator fun get(name: String): Color = values[name] ?: Color.Magenta
    val canvas get() = this["YaacCanvas"]
    val panel get() = this["YaacPanel"]
    val card get() = this["YaacCard"]
    val raised get() = this["YaacRaised"]
    val input get() = this["YaacInput"]
    val rule get() = this["YaacRule"]
    val text get() = this["YaacText"]
    val muted get() = this["YaacMuted"]
    val accent get() = this["YaacAccent"]
    val onAccent get() = this["YaacOnAccent"]
    val accentPressed get() = this["YaacAccentPressed"]
    val pressed get() = this["YaacPressed"]
    val selection get() = this["YaacSelection"]
    val unavailable get() = this["YaacUnavailable"]
    val gitAdded get() = this["YaacGitAdded"]
    val gitModified get() = this["YaacGitModified"]
    val gitDeleted get() = this["YaacGitDeleted"]
    val scrim get() = values["YaacScrim"] ?: Color.Black.copy(alpha = 0.5f)
    val selected get() = this["YaacSelected"]
    val unread get() = this["YaacUnread"]
    val warning get() = this["YaacWarning"]
    val failure get() = this["YaacFailure"]
    val success get() = this["YaacSuccess"]
    val user get() = this["YaacUser"]
    val focus get() = this["YaacFocus"]

    /** The colour of a tone word the controller sends (`warning`, `error`, `success`, `muted`). */
    fun tone(name: String?, fallback: Color): Color = when (name) {
        "warning" -> warning
        "error", "failed", "failure" -> failure
        "success", "done" -> success
        "muted" -> muted
        else -> fallback
    }

    companion object {
        fun of(theme: String?, palette: JsonElement?, systemDark: Boolean): YaacColors {
            val c = palette.obj
            val dark = when {
                c != null -> c["dark"].flag(true)
                theme == "light" -> false
                theme == "system" -> systemDark
                else -> true
            }
            val map = Tokens.associate { (name, d, l) ->
                name to Color(0xFF000000 or (if (dark) d else l))
            }.toMutableMap()
            c?.forEach { (name, value) ->
                value.long?.let { rgb ->
                    map[name] = Color(if (name == "YaacScrim") rgb else (0xFF000000 or rgb))
                }
            }
            return YaacColors(dark, map)
        }
    }
}

val LocalYaac = staticCompositionLocalOf { YaacColors.of("dark", null, true) }

val UiFont = FontFamily(
    Font(R.font.yaac_ui_regular, FontWeight.Normal),
    Font(R.font.yaac_ui_bold, FontWeight.Bold),
    Font(R.font.yaac_ui_bold, FontWeight.SemiBold),
)
val MonoFont = FontFamily(Font(R.font.yaac_mono, FontWeight.Normal))

@Immutable
class YaacType(private val scale: Float, private val design: JsonElement? = null, private val compact: Boolean = true, composer: Boolean = false, settings: Boolean = false) {
    private fun style(value: JsonElement?, size: Int, line: Int, scale: Float,
        family: FontFamily = UiFont, bold: Boolean = false) = TextStyle(
        fontFamily = family,
        fontSize = ((value["size"].double?.toFloat() ?: size.toFloat()) * scale).sp,
        lineHeight = ((value["line"].double?.toFloat() ?: line.toFloat()) * scale).sp,
        fontWeight = if (value["bold"].flag(bold)) FontWeight.Bold else FontWeight.Normal,
    )

    private val type = design["type"]
    private val composerType = design["phone"]["composerType"]
    private val settingsType = design["settings"]
    val ui = when {
        settings -> style(settingsType["androidBody"], 16, 24, scale)
        composer -> style(composerType["ui"], 14, 19, scale)
        else -> style(type["ui"], 14, 20, scale)
    }
    val composerAction = ui.copy(fontSize = (composerType["actionSize"].double?.toFloat() ?: 15f).sp)
    val small = if (settings) style(settingsType["androidDetail"], 14, 20, scale)
        else style(type["caption"], 12, 16, scale)
    val prose = when {
        settings -> ui
        composer -> style(composerType["message"], 16, 23, scale)
        compact -> style(design["phone"]["message"], 16, 24, scale)
        else -> style(type["message"], 15, 22, scale)
    }
    val rowTitle = if (settings) ui.copy(fontWeight = FontWeight.Bold)
        else style(type["rowTitle"], 14, 20, scale, bold = true)
    val title = style(type["title"], 20, 28, scale, bold = true)
    val heading = style(type["section"], 16, 24, scale, bold = true)
    val mono = if (composer) style(composerType["mono"], 13, 18, scale, MonoFont)
        else style(type["mono"], 13, 20, scale, MonoFont)
    val monoSmall = if (settings) small.copy(fontFamily = MonoFont)
        else style(type["caption"], 12, 16, scale, MonoFont)

    internal fun forSettings() = YaacType(scale, design, compact, settings = true)
}

@Composable
internal fun SettingsTypography(content: @Composable () -> Unit) {
    val type = LocalType.current
    val settings = remember(type) { type.forSettings() }
    CompositionLocalProvider(LocalType provides settings, content = content)
}

val LocalType = staticCompositionLocalOf { YaacType(1f) }
internal val LocalComposerType = staticCompositionLocalOf { YaacType(1f, composer = true) }

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun YaacTheme(shell: JsonElement?, design: JsonElement? = null, content: @Composable () -> Unit) {
    val systemDark = isSystemInDarkTheme()
    val theme = shell["theme"].text
    val palette = shell["palette"].obj ?: shell["customPalette"].obj.takeIf { theme == "custom" }
    val colors = remember(theme, palette, systemDark) { YaacColors.of(theme, palette, systemDark) }
    val scale = shell["fontScale"].double?.toFloat()?.coerceIn(0.7f, 2f) ?: 1f
    val config = LocalConfiguration.current
    val mediumWidth = design["phone"]["mediumWidth"].double ?: 600.0
    val compact = config.screenWidthDp < mediumWidth && config.orientation != Configuration.ORIENTATION_LANDSCAPE
    val type = remember(scale, design, compact) { YaacType(scale, design, compact) }
    val composerType = remember(scale, design) { YaacType(scale, design, composer = true) }
    val metrics = remember(design, compact) { YaacMetrics(design, compact) }
    val indication = remember(colors) { PressedFill(colors.pressed) }
    // Material components are used only for their mechanics; every colour is a YAAC token,
    // with no accent and no elevation tint.
    val base: ColorScheme = if (colors.dark) darkColorScheme() else lightColorScheme()
    val scheme = base.copy(
        primary = colors.accent, onPrimary = colors.onAccent, secondary = colors.muted,
        background = colors.canvas, onBackground = colors.text, surface = colors.panel, onSurface = colors.text,
        surfaceVariant = colors.input, onSurfaceVariant = colors.muted, surfaceTint = Color.Transparent,
        surfaceContainerLow = colors.panel, surfaceContainer = colors.raised, surfaceContainerHigh = colors.raised,
        surfaceContainerHighest = colors.raised, surfaceContainerLowest = colors.canvas,
        outline = colors.rule, outlineVariant = colors.rule, error = colors.failure, scrim = colors.scrim,
    )
    // The system bars' icons follow the theme: light icons on dark, dark icons on light.
    val activity = androidx.compose.ui.platform.LocalContext.current as? androidx.activity.ComponentActivity
    androidx.compose.runtime.LaunchedEffect(colors.dark) {
        val t = android.graphics.Color.TRANSPARENT
        val style = if (colors.dark) androidx.activity.SystemBarStyle.dark(t) else androidx.activity.SystemBarStyle.light(t, t)
        activity?.enableEdgeToEdge(style, style)
    }
    MaterialTheme(colorScheme = scheme) {
        CompositionLocalProvider(
            LocalYaac provides colors,
            LocalType provides type,
            LocalComposerType provides composerType,
            LocalMetrics provides metrics,
            LocalIndication provides indication,
            LocalRippleConfiguration provides null,
            LocalContentColor provides colors.text,
            LocalTextSelectionColors provides TextSelectionColors(colors.focus, colors.selection),
            content = content,
        )
    }
}
