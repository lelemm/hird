package dev.hird.android.ui.pane

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import android.os.SystemClock
import android.text.InputType
import android.util.Base64
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.viewinterop.AndroidView
import dev.hird.android.core.DesktopTile
import dev.hird.android.core.HirdRuntime
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.long
import dev.hird.android.core.text
import dev.hird.android.ui.LocalHird
import dev.hird.android.ui.LocalMetrics
import dev.hird.android.ui.LocalType
import dev.hird.android.ui.T
import dev.hird.android.ui.TextAction
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonObject

/** A cast has one picture in flight. Decode completion makes it drawable, never acknowledged. */
internal class CastPicture<T> {
    private var image: T? = null
    private var pending: Long? = null

    fun decoded(seq: Long, value: T?) {
        image = value ?: return
        pending = seq
    }

    fun draw(paint: (T) -> Unit, acknowledge: (Long) -> Unit) {
        paint(image ?: return)
        val seq = pending ?: return
        pending = null
        acknowledge(seq)
    }
}

@Composable
internal fun TargetPane(target: JsonObject, thread: String, tab: Long, keyboardRequest: Int, send: (String, Any?) -> Unit) {
    val cast = target["cast"].text
    val ready = target["ready"].flag()
    val editable = target["editable"].flag()
    // The page gets the pane's own pixels at scale 1, as a remote desktop does: sharp, and
    // laid out as wide as the pane has pixels (P748).
    val metrics = LocalMetrics.current
    val colors = LocalHird.current
    var size by remember { mutableStateOf(IntSize.Zero) }
    var touch by remember { mutableStateOf(true) }
    val command by rememberUpdatedState(send)
    fun emit(name: String, data: Map<String, Any?> = emptyMap()) =
        command("browser.target$name", data + mapOf("thread" to thread, "tab" to tab, "cast" to cast))

    LaunchedEffect(size, ready, cast == null) {
        if (ready && size.width > 0 && size.height > 0) {
            emit("Viewport", mapOf("viewport" to mapOf("width" to size.width,
                "height" to size.height, "scale" to 1.0, "mobile" to true, "touch" to touch)))
        }
    }
    Box(Modifier.fillMaxSize().navigationBarsPadding().onSizeChanged { size = it }, contentAlignment = Alignment.Center) {
        var failed by remember(cast) { mutableStateOf(false) }
        var drawn by remember(cast) { mutableStateOf(false) }
        if (cast != null) key(cast) {
            val frame = HirdRuntime.controller?.store?.view("castFrame")
            val seq = frame["seq"].long.takeIf { frame["cast"].text == cast }
            // Tile pictures on the desktop picture path, when the hub sends them (P748).
            val pictures = target["pictures"].long
            val tile = HirdRuntime.controller?.store?.castTile?.takeIf { pictures != null && it.stream == pictures }
            var surface by remember { mutableStateOf<CastView?>(null) }
            AndroidView(factory = { context ->
                CastView(context, { samples, finger ->
                    touch = finger
                    emit("Input", mapOf("samples" to samples, "touch" to finger))
                }, { number ->
                    drawn = true
                    emit("Drawn", mapOf("seq" to number))
                }, { stream ->
                    drawn = true
                    emit("TileDrawn", mapOf("stream" to stream))
                }).also { it.finger = touch; surface = it }
            }, modifier = Modifier.fillMaxSize(), update = { v ->
                v.isEnabled = ready
                // Off the picture path (a picture it could not decode, or the hub left it): the
                // JPEG frames are drawn and acknowledged again.
                if (pictures == null) v.dropTiles() else tile?.let(v::present)
            })
            DisposableEffect(Unit) { onDispose { emit("Hide") } }
            LaunchedEffect(seq, surface) {
                val view = surface ?: return@LaunchedEffect
                val data = frame["jpeg"].text ?: return@LaunchedEffect
                if (seq == null) return@LaunchedEffect
                val image = withContext(Dispatchers.Default) {
                    runCatching {
                        val bytes = Base64.decode(data, Base64.DEFAULT)
                        BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
                    }.getOrNull()
                }
                failed = image == null
                view.picture.decoded(seq, image)
                view.invalidate()
            }
            LaunchedEffect(surface, editable) { surface?.keyboard(editable) }
            LaunchedEffect(keyboardRequest) {
                if (keyboardRequest > 0) surface?.keyboard(true)
            }
        }
        val message = target["notice"].text ?: when {
            failed -> "Could not decode the browser picture."
            ready && !drawn -> target["waiting"].text
            else -> null
        }
        if (message != null) Column(
            Modifier.padding(metrics.m).background(colors.panel).padding(metrics.m),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            T(message, LocalType.current.ui, colors.text)
            // Forget the ended cast. The ready transition requests a fresh viewport.
            if (target["showAgain"].flag()) TextAction("Show again", true) { emit("Hide") }
        }
        // An agent using the tab (P735): its cursor when the frames do not carry it, and a band
        // with Take control or Hand back.
        val agent = target["agent"] as? JsonObject
        if (agent != null) {
            val cursor = agent["cursor"] as? JsonObject
            if (cursor != null) AgentCursor(cursor["x"].long?.toFloat() ?: 0f, cursor["y"].long?.toFloat() ?: 0f, cursor["pressed"].flag(), LocalDensity.current.density)
            val user = agent["userControl"].flag()
            Row(
                Modifier.align(Alignment.BottomCenter).fillMaxWidth().background(colors.panel).padding(horizontal = metrics.m, vertical = metrics.s),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                T(agent["text"].text ?: "", LocalType.current.ui, colors.text, Modifier.weight(1f))
                TextAction(agent["button"].text ?: "", true) { emit("AgentControl", mapOf("take" to !user)) }
            }
        }
    }
}

/** HIRD's agent cursor, as `hirdd` draws it in the tab; glides between positions (the page's
 *  CSS pixels, which are the pane's pixels at scale 1, P748); drawn at the phone's density. */
@Composable
private fun AgentCursor(x: Float, y: Float, pressed: Boolean, density: Float) {
    val ax by animateFloatAsState(x, tween(120), label = "agentCursorX")
    val ay by animateFloatAsState(y, tween(120), label = "agentCursorY")
    androidx.compose.foundation.Canvas(Modifier.fillMaxSize()) {
        val tx = ax
        val ty = ay
        val u = density
        val arrow = Path().apply {
            moveTo(tx, ty); lineTo(tx, ty + 20 * u); lineTo(tx + 5.5f * u, ty + 15.5f * u); lineTo(tx + 14.5f * u, ty + 16 * u); close()
        }
        drawPath(arrow, if (pressed) Color(0xFF787880) else Color(0xFF1C1C20))
        drawPath(arrow, Color.White, style = Stroke(width = 1.5f * u))
    }
}

/**
 * The rows of the cast kept from Android's side-edge Back gesture, so a drag that starts at the
 * screen's edge reaches the page: a band at most [EDGE_BAND_DP] tall (Android honours no more per
 * edge), centred on [centre] (the last touch) or the middle, inside the view. `null`: none.
 */
internal fun castEdgeBand(height: Int, density: Float, centre: Float?): IntRange? {
    val band = minOf((EDGE_BAND_DP * density).toInt(), height)
    if (band <= 0) return null
    val middle = centre ?: (height / 2f)
    val top = (middle - band / 2f).toInt().coerceIn(0, height - band)
    return top until top + band
}

internal const val EDGE_BAND_DP = 200

internal fun isMouse(tool: Int, action: Int) =
    tool == MotionEvent.TOOL_TYPE_MOUSE || action == MotionEvent.ACTION_SCROLL

private typealias Sample = Map<String, Any?>

/** Android event times and uptimeMillis share an origin. Anchor both to this cast, before batching. */
private class CastView(
    context: Context, val flush: (List<Sample>, Boolean) -> Unit, val ack: (Long) -> Unit, val tileAck: (Long) -> Unit,
) : View(context) {
    val picture = CastPicture<Bitmap>()
    /** The page composed from tile pictures, as a desktop's; drawn instead of the JPEG frames. */
    private var screen: Bitmap? = null
    private var tile: DesktopTile? = null
    private val paint = Paint(Paint.FILTER_BITMAP_FLAG)
    private val start = SystemClock.uptimeMillis()
    private val samples = mutableListOf<Sample>()
    private val config = ViewConfiguration.get(context)
    private val density get() = resources.displayMetrics.density
    // The page's pixels are the pane's (scale 1, P748): input goes in view pixels.
    private val page = 1f
    var finger = true

    init {
        isFocusableInTouchMode = true
    }

    private var bandCentre: Float? = null

    private fun excludeEdges() {
        val band = castEdgeBand(height, density, bandCentre)
        systemGestureExclusionRects = if (band == null || width <= 0) emptyList() else listOf(Rect(0, band.first, width, band.last + 1))
    }

    override fun onLayout(changed: Boolean, left: Int, top: Int, right: Int, bottom: Int) {
        super.onLayout(changed, left, top, right, bottom)
        excludeEdges()
    }

    fun dropTiles() {
        if (screen == null) return
        screen = null
        tile = null
        invalidate()
    }

    fun present(t: DesktopTile) {
        if (tile === t) return
        tile = t
        val old = screen
        if (old?.width != t.width || old.height != t.height) {
            screen = Bitmap.createBitmap(t.width, t.height, Bitmap.Config.ARGB_8888)
        }
        Canvas(screen!!).drawBitmap(t.bitmap, t.x.toFloat(), t.y.toFloat(), null)
        invalidate()
    }

    override fun onDraw(canvas: Canvas) {
        val image = screen
        if (image == null) {
            picture.draw({ canvas.drawBitmap(it, null, Rect(0, 0, width, height), paint) }, ack)
            return
        }
        canvas.drawBitmap(image, null, Rect(0, 0, width, height), paint)
        tile?.takeIf { !it.drawn }?.let { it.drawn = true; tileAck(it.stream) }
    }

    private fun sample(kind: String, time: Long, vararg data: Pair<String, Any?>) {
        if (!isEnabled) return
        if (samples.isEmpty()) postOnAnimation {
            flush(samples.toList(), finger)
            samples.clear()
        }
        samples += mapOf("kind" to kind, kind to mapOf("t" to (time - start), *data))
    }

    override fun onGenericMotionEvent(event: MotionEvent) = pointer(event)
    override fun onHoverEvent(event: MotionEvent) = pointer(event)
    override fun onTouchEvent(event: MotionEvent) = pointer(event)

    private var mouseButtons = 0
    private var lastClick = 0L
    private var clicks = 1
    private var lastButton = ""
    private var lastX = 0f
    private var lastY = 0f
    private fun pointer(e: MotionEvent): Boolean {
        if (!isEnabled) return false
        val action = e.actionMasked
        val index = e.actionIndex
        val kind = when (action) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> "down"
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> "up"
            MotionEvent.ACTION_MOVE, MotionEvent.ACTION_HOVER_MOVE -> "move"
            MotionEvent.ACTION_SCROLL -> "wheel"
            MotionEvent.ACTION_CANCEL -> "cancel"
            else -> return false
        }
        if (kind == "down") {
            requestFocus()
            parent?.requestDisallowInterceptTouchEvent(true)
            // The next drag near this height is kept from the Back gesture too.
            if (bandCentre != e.y) { bandCentre = e.y; excludeEdges() }
        }
        finger = !isMouse(e.getToolType(index), action)
        val mods = modifiers(e.metaState)
        // Android batches moves. Preserve the time and position of each historical sample.
        for (h in (if (kind == "move") 0 else e.historySize)..e.historySize) {
            val current = h == e.historySize
            val time = if (current) e.eventTime else e.getHistoricalEventTime(h)
            fun x(i: Int) = (if (current) e.getX(i) else e.getHistoricalX(i, h)) / page
            fun y(i: Int) = (if (current) e.getY(i) else e.getHistoricalY(i, h)) / page
            if (finger) {
                val points = (0 until e.pointerCount).filter {
                    kind != "cancel" && !(kind == "up" && it == index) && e.getToolType(it) != MotionEvent.TOOL_TYPE_MOUSE
                }.map { mapOf("id" to e.getPointerId(it), "x" to x(it), "y" to y(it)) }
                sample("touch", time, "kind" to kind, "points" to points, "modifiers" to mods)
            } else {
                val buttons = e.buttonState and 7
                val button = when (buttons xor mouseButtons) { 2 -> "right"; 4 -> "middle"; else -> "left" }
                mouseButtons = buttons
                if (kind == "down") {
                    val nearby = kotlin.math.hypot(e.x - lastX, e.y - lastY) <= config.scaledDoubleTapSlop
                    clicks = if (button == lastButton && nearby && time - lastClick <= ViewConfiguration.getDoubleTapTimeout()) clicks + 1 else 1
                    lastButton = button
                    lastX = e.x
                    lastY = e.y
                    lastClick = time
                }
                sample("mouse", time, "kind" to kind, "x" to x(index), "y" to y(index), "button" to button,
                    "buttons" to buttons, "clickCount" to clicks, "modifiers" to mods,
                    "deltaX" to e.getAxisValue(MotionEvent.AXIS_HSCROLL) * config.scaledHorizontalScrollFactor / page,
                    "deltaY" to -e.getAxisValue(MotionEvent.AXIS_VSCROLL) * config.scaledVerticalScrollFactor / page)
            }
        }
        return true
    }

    fun keyboard(show: Boolean) {
        val ime = context.getSystemService(InputMethodManager::class.java)
        if (show) {
            requestFocus()
            ime.showSoftInput(this, 0)
        } else if (hasFocus()) ime.hideSoftInputFromWindow(windowToken, 0)
    }

    override fun onCheckIsTextEditor() = true
    override fun onCreateInputConnection(info: EditorInfo): BaseInputConnection {
        info.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE
        info.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
        return object : BaseInputConnection(this, false) {
            private var composing = ""
            override fun setComposingText(value: CharSequence?, cursor: Int): Boolean {
                composing = value.toString()
                sample("text", SystemClock.uptimeMillis(), "text" to composing, "composing" to true)
                return true
            }
            override fun commitText(value: CharSequence?, cursor: Int): Boolean {
                composing = ""
                sample("text", SystemClock.uptimeMillis(), "text" to value.toString(), "composing" to false)
                return true
            }
            override fun finishComposingText(): Boolean {
                if (composing.isNotEmpty()) commitText(composing, 1)
                return true
            }
            override fun deleteSurroundingText(before: Int, after: Int): Boolean {
                repeat(before) { stroke(KeyEvent.KEYCODE_DEL) }
                repeat(after) { stroke(KeyEvent.KEYCODE_FORWARD_DEL) }
                return true
            }
            override fun performEditorAction(actionCode: Int): Boolean {
                stroke(KeyEvent.KEYCODE_ENTER)
                return true
            }
        }
    }

    private fun stroke(code: Int) {
        dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, code))
        dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, code))
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (!isEnabled || event.action !in KeyEvent.ACTION_DOWN..KeyEvent.ACTION_UP) return super.dispatchKeyEvent(event)
        val unicode = event.unicodeChar
        val printable = if (unicode >= 32 && unicode != 127) String(Character.toChars(unicode)) else null
        val (key, code, vk) = domKey(event.keyCode, printable) ?: return super.dispatchKeyEvent(event)
        val down = event.action == KeyEvent.ACTION_DOWN
        sample("key", event.eventTime, "down" to down, "key" to key, "code" to code, "keyCode" to vk,
            "modifiers" to modifiers(event.metaState))
        if (down && sendsText(event.keyCode, printable, event.isCtrlPressed || event.isMetaPressed || event.isAltPressed))
            sample("text", event.eventTime, "text" to printable!!)
        return true
    }
}

private fun modifiers(meta: Int) = (if (meta and KeyEvent.META_ALT_ON != 0) 1 else 0) or
    (if (meta and KeyEvent.META_CTRL_ON != 0) 2 else 0) or
    (if (meta and KeyEvent.META_META_ON != 0) 4 else 0) or
    (if (meta and KeyEvent.META_SHIFT_ON != 0) 8 else 0)

/** Whether a key also sends its text. Not Space: hirdd types the space with the key itself, so it
 * can also press a focused button or checkbox (as the desktop cast does). */
internal fun sendsText(code: Int, printable: String?, modified: Boolean): Boolean =
    printable != null && !modified && code != KeyEvent.KEYCODE_SPACE

internal fun domKey(code: Int, text: String?): Triple<String, String, Int>? {
    fun named(name: String, vk: Int) = Triple(name, name, vk)
    return when (code) {
        KeyEvent.KEYCODE_INSERT -> named("Insert", 45)
        in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12 -> {
            val number = code - KeyEvent.KEYCODE_F1 + 1
            named("F$number", 111 + number)
        }
        KeyEvent.KEYCODE_DEL -> named("Backspace", 8)
        KeyEvent.KEYCODE_FORWARD_DEL -> named("Delete", 46)
        KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> named("Enter", 13)
        KeyEvent.KEYCODE_TAB -> named("Tab", 9)
        KeyEvent.KEYCODE_ESCAPE -> named("Escape", 27)
        KeyEvent.KEYCODE_MOVE_HOME -> named("Home", 36)
        KeyEvent.KEYCODE_MOVE_END -> named("End", 35)
        KeyEvent.KEYCODE_PAGE_UP -> named("PageUp", 33)
        KeyEvent.KEYCODE_PAGE_DOWN -> named("PageDown", 34)
        KeyEvent.KEYCODE_DPAD_LEFT -> named("ArrowLeft", 37)
        KeyEvent.KEYCODE_DPAD_UP -> named("ArrowUp", 38)
        KeyEvent.KEYCODE_DPAD_RIGHT -> named("ArrowRight", 39)
        KeyEvent.KEYCODE_DPAD_DOWN -> named("ArrowDown", 40)
        KeyEvent.KEYCODE_SPACE -> Triple(" ", "Space", 32)
        in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z -> {
            val letter = 'A' + (code - KeyEvent.KEYCODE_A)
            Triple(text ?: letter.lowercase(), "Key$letter", letter.code)
        }
        in KeyEvent.KEYCODE_0..KeyEvent.KEYCODE_9 -> {
            val digit = '0' + (code - KeyEvent.KEYCODE_0)
            Triple(text ?: digit.toString(), "Digit$digit", digit.code)
        }
        else -> text?.let { Triple(it, "Unidentified", 0) }
    }
}
