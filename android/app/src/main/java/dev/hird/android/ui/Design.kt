package dev.hird.android.ui

import androidx.compose.foundation.IndicationNodeFactory
import androidx.compose.foundation.interaction.InteractionSource
import androidx.compose.foundation.interaction.PressInteraction
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.ContentDrawScope
import androidx.compose.ui.node.DelegatableNode
import androidx.compose.ui.node.DrawModifierNode
import androidx.compose.ui.node.invalidateDraw
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import dev.hird.android.core.double
import dev.hird.android.core.get
import dev.hird.android.core.int
import dev.hird.android.core.obj
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement

/** Measures the content in window-size metrics while retaining Android's full-size touch targets. */
@Immutable
class HirdMetrics(private val design: JsonElement?, val compact: Boolean) {
    fun number(group: String, name: String, fallback: Float): Float =
        design[group][name].double?.toFloat() ?: fallback

    fun dp(group: String, name: String, fallback: Float) = number(group, name, fallback).dp

    val zero = Dp(0f)
    val hairline = dp("line", "hairline", 1f)
    val mediumWidth = dp("phone", "mediumWidth", 600f)
    val expandedWidth = dp("phone", "expandedWidth", 840f)
    val expandedListWidth = dp("phone", "expandedListWidth", 340f)
    val shortHeight = dp("phone", "shortHeight", 480f)
    val startupStatusInset = dp("phone", "startupStatusInset", 60f)
    val prDescriptionHeight = dp("phone", "prDescriptionHeight", 110f)
    val fileMinWidth = dp("phone", "fileMinWidth", 400f)
    val fileMaxWidth = dp("phone", "fileMaxWidth", 2400f)

    private fun composerControl(name: String, fallback: Float) =
        (design["phone"]["composerControls"][name].double?.toFloat() ?: fallback).dp

    val composerButtonHeight = composerControl("buttonHeight", 40f)
    val composerRowGap = composerControl("rowGap", 6f)
    val composerIconHit = composerControl("iconHit", 44f)
    val composerButtonPadX = composerControl("buttonPadX", 18f)
    val composerButtonPadY = composerControl("buttonPadY", 9f)
    val composerMenuInset = composerControl("menuInset", 20f)
    val composerMenuTitleGap = composerControl("menuTitleGap", 10f)
    val composerMenuCheckSlot = composerControl("menuCheckSlot", 28f)
    val composerMenuCheck = composerControl("menuCheck", 18f)
    val modelCaret = composerControl("caret", 10f)
    val modelCaretGap = composerControl("caretGap", 3f)

    val hair = dp("space", "hair", 2f)
    val xs = dp("space", "xs", 4f)
    val s = dp("space", "s", 8f)
    val m = dp("space", "m", 12f)
    val l = dp("space", "l", 16f)
    val xl = dp("space", "xl", 24f)
    val xxl = dp("space", "xxl", 32f)
    val panelInset = dp("space", "panelInset", 16f)
    val pillHarness = dp("agentsPill", "harness", 26f)
    val shortRailHeight = dp("agentsPill", "shortHeight", 420f)
    val touch = dp("phone", "touch", 48f)
    val oneLine = if (compact) dp("phone", "one", 48f) else dp("row", "one", 32f)
    val twoLine = if (compact) dp("phone", "two", 56f) else dp("row", "two", 48f)
    val threeLine = if (compact) dp("phone", "three", 76f) else dp("row", "three", 68f)
    val activityTouch = dp("phone", "activity", 36f)
    val activity = if (compact) activityTouch else dp("row", "activity", 28f)
    val control = if (compact) dp("phone", "control", 44f) else dp("control", "height", 32f)
    val icon = dp("row", "icon", 16f)
    val actionIcon = if (compact) dp("phone", "actionIcon", 20f) else icon
    val unreadDot = dp("row", "unreadDot", 6f)
    val gutter = if (compact) dp("phone", "chatGutter", 16f) else dp("space", "chatGutter", 24f)
    val cardPadX = if (compact) dp("phone", "cardPadX", 16f) else dp("transcript", "taskPadX", 14f)
    val cardPadY = if (compact) dp("phone", "cardPadY", 12f) else dp("transcript", "taskPadY", 10f)
    val controlRadius = dp("radius", "control", 6f)
    val cardRadius = dp("radius", "card", 8f)
    /** A one-pixel-ish rule between regions. */
    val rule = dp("space", "rule", 1f)
    /** Updates (updates-gist): the W label column and the count badge's padding. */
    val updatesLabel = dp("updates", "label", 64f)
    val badgePadX = dp("updates", "badgePadX", 6f)
    val badgePadY = dp("updates", "badgePadY", 1f)
    val sheetRadius = dp("phone", "sheetRadius", 16f)
    val modalRadius = dp("radius", "modal", 12f)

    // Desktops (docs/18-desktop.md): the panel beside a remote desktop, its key row and bubble.
    val desktopPanelMin = dp("desktop", "panelMin", 300f)
    val desktopKeyRow = dp("desktop", "keyRow", 44f)
    val desktopKeyMin = dp("desktop", "keyMin", 42f)
    val desktopKeyPadX = dp("desktop", "keyPadX", 6f)
    val desktopDividerHit = dp("desktop", "dividerHit", 12f)
    val desktopDividerLine = dp("desktop", "dividerLine", 2f)
    val desktopPanelHeader = dp("desktop", "panelHeader", 40f)
    val desktopBubble = dp("desktop", "bubble", 48f)
    val desktopStateSlot = dp("desktop", "stateSlot", 28f)

    private val glyphs = design["icons"].obj.orEmpty().mapNotNull { (name, value) ->
        val codepoint = value.int?.takeIf { Character.isValidCodePoint(it) }
        codepoint?.let { name to String(Character.toChars(it)) }
    }.toMap()

    fun glyph(name: String): String? = glyphs[name]

    /** Multi-colour logo paints, keyed by the logo's path (`logoPaints`). */
    val logoPaints: Map<String, LogoPaint> = LogoPaint.table(design["logoPaints"])
}

internal val LocalComposerChrome = staticCompositionLocalOf { false }

val LocalMetrics = staticCompositionLocalOf { HirdMetrics(null, compact = true) }

internal data class PressedFill(private val color: Color) : IndicationNodeFactory {
    override fun create(interactionSource: InteractionSource): DelegatableNode =
        PressedFillNode(interactionSource, color)
}

private class PressedFillNode(
    private val interactionSource: InteractionSource,
    private val color: Color,
) : Modifier.Node(), DrawModifierNode {
    private val presses = mutableSetOf<PressInteraction.Press>()

    override fun onAttach() {
        coroutineScope.launch {
            interactionSource.interactions.collect { interaction ->
                when (interaction) {
                    is PressInteraction.Press -> presses.add(interaction)
                    is PressInteraction.Release -> presses.remove(interaction.press)
                    is PressInteraction.Cancel -> presses.remove(interaction.press)
                    else -> false
                }.let { changed -> if (changed) invalidateDraw() }
            }
        }
    }

    override fun onDetach() {
        presses.clear()
    }

    override fun ContentDrawScope.draw() {
        if (presses.isNotEmpty()) drawRect(color)
        drawContent()
    }
}
