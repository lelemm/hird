package dev.hird.android.ui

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
import dev.hird.android.R
import dev.hird.android.core.double
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.long
import dev.hird.android.core.obj
import dev.hird.android.core.text
import kotlinx.serialization.json.JsonElement

/** Built-in colors for the connection screen and the interval before the controller starts. */
private val Tokens: List<Triple<String, Long, Long>> = listOf(
    Triple("HirdCanvas", 0x16181D, 0xFFFFFF),
    Triple("HirdPanel", 0x1B1E24, 0xF5F6F8),
    Triple("HirdCard", 0x22262E, 0xF7F8FA),
    Triple("HirdRaised", 0x22262E, 0xF7F8FA),
    Triple("HirdInput", 0x1E2128, 0xF3F4F7),
    Triple("HirdRule", 0x2E333D, 0xDADDE3),
    Triple("HirdText", 0xD8DADE, 0x1A1D23),
    Triple("HirdMuted", 0x9AA2AF, 0x5B6472),
    Triple("HirdAccent", 0xE6E8EC, 0x1A1D23),
    Triple("HirdOnAccent", 0x16181D, 0xFFFFFF),
    Triple("HirdLink", 0xE6E8EC, 0x1A1D23),
    Triple("HirdSelected", 0x2A2E37, 0xE6E8EC),
    Triple("HirdHover", 0x242830, 0xECEEF1),
    Triple("HirdAccentPressed", 0xB4B6BA, 0x515358),
    Triple("HirdPressed", 0x303540, 0xDDE1E7),
    Triple("HirdSelection", 0x3D4451, 0xCBD0D9),
    Triple("HirdUnavailable", 0x8891A0, 0x646E7C),
    Triple("HirdGitAdded", 0x73C991, 0x166F31),
    Triple("HirdGitModified", 0xE2C08D, 0x855D00),
    Triple("HirdGitDeleted", 0xF47C7C, 0xC22E29),
    Triple("HirdUnread", 0x6495ED, 0x4A7FE0),
    Triple("HirdWarning", 0xF2B24C, 0x8F5600),
    Triple("HirdFailure", 0xFF7C87, 0xBF2636),
    Triple("HirdSuccess", 0x4CC38A, 0x17754D),
    Triple("HirdUser", 0x2D333E, 0xE3E7EE),
    Triple("HirdCodeKeyword", 0xC68CFF, 0x8A2BC2),
    Triple("HirdCodeString", 0x9ECE6A, 0x2E7D32),
    Triple("HirdCodeComment", 0x7E9C6E, 0x4E7A3A),
    Triple("HirdCodeNumber", 0xF09A5C, 0xB35000),
    Triple("HirdCodeType", 0x6CC4FF, 0x1A5FB4),
    Triple("HirdDiffAdded", 0x1B322C, 0xE7F5EB),
    Triple("HirdDiffRemoved", 0x39252D, 0xFBEAEC),
    Triple("HirdFast", 0xF5C518, 0x9A7000),
    Triple("HirdUltrafast", 0x5BA8FF, 0x1764BA),
    Triple("HirdShell", 0x9DBF7A, 0x4A6E2C),
    Triple("HirdFocus", 0xC9CED6, 0x3A4050),
)

@Immutable
class HirdColors(val dark: Boolean, private val values: Map<String, Color>) {
    operator fun get(name: String): Color = values[name] ?: Color.Magenta
    val canvas get() = this["HirdCanvas"]
    val panel get() = this["HirdPanel"]
    val card get() = this["HirdCard"]
    val raised get() = this["HirdRaised"]
    val input get() = this["HirdInput"]
    val rule get() = this["HirdRule"]
    val text get() = this["HirdText"]
    val muted get() = this["HirdMuted"]
    val accent get() = this["HirdAccent"]
    val onAccent get() = this["HirdOnAccent"]
    val accentPressed get() = this["HirdAccentPressed"]
    val pressed get() = this["HirdPressed"]
    val selection get() = this["HirdSelection"]
    val unavailable get() = this["HirdUnavailable"]
    val gitAdded get() = this["HirdGitAdded"]
    val gitModified get() = this["HirdGitModified"]
    val gitDeleted get() = this["HirdGitDeleted"]
    val scrim get() = values["HirdScrim"] ?: Color.Black.copy(alpha = 0.5f)
    val selected get() = this["HirdSelected"]
    val unread get() = this["HirdUnread"]
    val warning get() = this["HirdWarning"]
    val failure get() = this["HirdFailure"]
    val success get() = this["HirdSuccess"]
    val user get() = this["HirdUser"]
    val focus get() = this["HirdFocus"]

    /** The colour of a tone word the controller sends (`warning`, `error`, `success`, `muted`). */
    fun tone(name: String?, fallback: Color): Color = when (name) {
        "warning" -> warning
        "error", "failed", "failure" -> failure
        "success", "done" -> success
        "muted" -> muted
        else -> fallback
    }

    companion object {
        fun of(theme: String?, palette: JsonElement?, systemDark: Boolean): HirdColors {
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
                    map[name] = Color(if (name == "HirdScrim") rgb else (0xFF000000 or rgb))
                }
            }
            return HirdColors(dark, map)
        }
    }
}

val LocalHird = staticCompositionLocalOf { HirdColors.of("dark", null, true) }

val UiFont = FontFamily(
    Font(R.font.hird_ui_regular, FontWeight.Normal),
    Font(R.font.hird_ui_bold, FontWeight.Bold),
    Font(R.font.hird_ui_bold, FontWeight.SemiBold),
)
val MonoFont = FontFamily(Font(R.font.hird_mono, FontWeight.Normal))

@Immutable
class HirdType(private val scale: Float, private val design: JsonElement? = null, private val compact: Boolean = true, composer: Boolean = false, settings: Boolean = false) {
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

    internal fun forSettings() = HirdType(scale, design, compact, settings = true)
}

@Composable
internal fun SettingsTypography(content: @Composable () -> Unit) {
    val type = LocalType.current
    val settings = remember(type) { type.forSettings() }
    CompositionLocalProvider(LocalType provides settings, content = content)
}

val LocalType = staticCompositionLocalOf { HirdType(1f) }
internal val LocalComposerType = staticCompositionLocalOf { HirdType(1f, composer = true) }

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun HirdTheme(shell: JsonElement?, design: JsonElement? = null, content: @Composable () -> Unit) {
    val systemDark = isSystemInDarkTheme()
    val theme = shell["theme"].text
    val palette = shell["palette"].obj ?: shell["customPalette"].obj.takeIf { theme == "custom" }
    val colors = remember(theme, palette, systemDark) { HirdColors.of(theme, palette, systemDark) }
    val scale = shell["fontScale"].double?.toFloat()?.coerceIn(0.7f, 2f) ?: 1f
    val config = LocalConfiguration.current
    val mediumWidth = design["phone"]["mediumWidth"].double ?: 600.0
    val compact = config.screenWidthDp < mediumWidth && config.orientation != Configuration.ORIENTATION_LANDSCAPE
    val type = remember(scale, design, compact) { HirdType(scale, design, compact) }
    val composerType = remember(scale, design) { HirdType(scale, design, composer = true) }
    val metrics = remember(design, compact) { HirdMetrics(design, compact) }
    val indication = remember(colors) { PressedFill(colors.pressed) }
    // Material components are used only for their mechanics; every colour is a HIRD token,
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
            LocalHird provides colors,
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
