package dev.yaac.android.ui.pane

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.Dp
import dev.yaac.android.ui.DesignIcon
import dev.yaac.android.ui.LocalMetrics

enum class PaneGlyph(val designName: String) {
    Terminal("terminal"), Folder("folder"), File("file"), Diff("diff"), Globe("globe"),
    Chat("comment"), Bell("bell"), Search("search"), Eraser("clear"), Back("back"),
    Forward("forward"), Reload("refresh"), Clipboard("copy"), External("open-external"),
    AddToComposer("attach"), Expand("screen-full"), Restore("screen-normal"), Up("up"),
    Down("down"), Close("close"), More("more"), Split("split"), Rows("diff"),
}

@Composable
fun PaneIcon(glyph: PaneGlyph, tint: Color, modifier: Modifier = Modifier, size: Dp = LocalMetrics.current.icon) {
    DesignIcon(glyph.designName, tint, modifier, size)
}

fun glyphOf(icon: TabIcon): PaneGlyph = when (icon) {
    TabIcon.Chat -> PaneGlyph.Chat
    TabIcon.Files -> PaneGlyph.Folder
    TabIcon.File -> PaneGlyph.File
    TabIcon.Diff -> PaneGlyph.Diff
    TabIcon.Terminal -> PaneGlyph.Terminal
    TabIcon.Browser -> PaneGlyph.Globe
}
