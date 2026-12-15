package dev.hird.android.ui

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.text.InputType
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.PointerIcon
import android.view.View
import android.view.ViewConfiguration
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import androidx.compose.runtime.mutableStateMapOf
import dev.hird.android.core.DesktopTile
import dev.hird.android.core.DesktopPointer
import kotlin.math.*

internal typealias Event = Map<String, Any>
private fun key(scan: Int, down: Boolean): Event = mapOf("kind" to "key", "scancode" to scan, "down" to down)
private fun button(name: String, down: Boolean): Event = mapOf("kind" to "button", "button" to name, "down" to down)
private fun wheel(vertical: Boolean, units: Int): Event =
    mapOf("kind" to "wheel", "vertical" to vertical, "units" to units.coerceIn(-32768, 32767))

/** Linux input codes 1..83, 86..88 match set 1. Navigation and right modifiers use E0. */
internal fun desktopScan(event: KeyEvent): Int? = when (event.keyCode) {
    KeyEvent.KEYCODE_DPAD_UP -> 0xe048
    KeyEvent.KEYCODE_DPAD_DOWN -> 0xe050
    KeyEvent.KEYCODE_DPAD_LEFT -> 0xe04b
    KeyEvent.KEYCODE_DPAD_RIGHT -> 0xe04d
    KeyEvent.KEYCODE_MOVE_HOME -> 0xe047
    KeyEvent.KEYCODE_MOVE_END -> 0xe04f
    KeyEvent.KEYCODE_PAGE_UP -> 0xe049
    KeyEvent.KEYCODE_PAGE_DOWN -> 0xe051
    KeyEvent.KEYCODE_INSERT -> 0xe052
    KeyEvent.KEYCODE_FORWARD_DEL -> 0xe053
    KeyEvent.KEYCODE_CTRL_RIGHT -> 0xe01d
    KeyEvent.KEYCODE_ALT_RIGHT -> 0xe038
    KeyEvent.KEYCODE_META_LEFT -> 0xe05b
    KeyEvent.KEYCODE_META_RIGHT -> 0xe05c
    KeyEvent.KEYCODE_NUMPAD_ENTER -> 0xe01c
    KeyEvent.KEYCODE_NUMPAD_DIVIDE -> 0xe035
    KeyEvent.KEYCODE_DEL -> 14
    KeyEvent.KEYCODE_ENTER -> 28
    KeyEvent.KEYCODE_ESCAPE -> 1
    KeyEvent.KEYCODE_TAB -> 15
    else -> event.scanCode.takeIf { it in 1..83 || it in 86..88 }
}

internal class DesktopKeys {
    var input: (List<Event>) -> Unit = {}
    val modifiers = mutableStateMapOf<Int, Int>()

    fun toggle(scan: Int) {
        when (modifiers[scan]) {
            null -> {
                input(listOf(key(scan, true)))
                modifiers[scan] = 1
            }
            1 -> modifiers[scan] = 2
            else -> {
                input(listOf(key(scan, false)))
                modifiers.remove(scan)
            }
        }
    }

    fun send(events: List<Event>) {
        val singles = modifiers.filterValues { it == 1 }.keys
        input(events + singles.map { key(it, false) })
        singles.forEach { modifiers.remove(it) }
    }

    fun press(scan: Int) = send(listOf(key(scan, true), key(scan, false)))

    fun secureAttention() {
        val held = listOf(29, 56).filterNot { it in modifiers }
        send(held.map { key(it, true) } + listOf(key(0xe053, true), key(0xe053, false)) +
            held.reversed().map { key(it, false) })
    }

    fun text(value: String) {
        // Windows shortcuts need a physical letter while a modifier is latched.
        val letter = value.singleOrNull()?.lowercaseChar()
        val index = letter?.let { "qwertyuiopasdfghjklzxcvbnm".indexOf(it) } ?: -1
        if (modifiers.isNotEmpty() && index >= 0) {
            press(index + when (index) { in 0..9 -> 16; in 10..18 -> 20; else -> 25 })
        } else if (value.isNotEmpty()) send(listOf(mapOf("kind" to "text", "text" to value)))
    }
}

/** Viewer-local content shares the desktop clipping and input surface. */
internal interface DesktopOverlay {
    fun draw(view: DesktopView, canvas: Canvas, left: Float, top: Float, scale: Float, image: Bitmap)
    fun touch(event: MotionEvent): Boolean
}

/** AndroidView supplies native tool types, key events and an IME input connection.
 * No text editor, undo buffer or local copy of what the user typed. */
internal class DesktopView(context: Context, val keys: DesktopKeys) : View(context) {
    var media: DesktopOverlay? = null
    var acknowledge: () -> Unit = {}
    var release: () -> Unit = {}
    var fullScreen: () -> Unit = {}
    var focusChanged: (Boolean) -> Unit = {}
    var direct = false
        set(value) {
            if (field != value) {
                field = value
                localTouch = false
                invalidate()
            }
        }
    private var localTouch = false
    var covered = 0
        set(value) { if (value != field) { field = value; invalidate() } }
    var zoom = 1f
        set(value) { field = value.coerceIn(1f, 8f); invalidate() }
    private var screen: Bitmap? = null
    private var pending: DesktopTile? = null
    private val paint = Paint(Paint.FILTER_BITMAP_FLAG or Paint.ANTI_ALIAS_FLAG)
    private val density = resources.displayMetrics.density
    private val arrow = Path().apply {
        moveTo(0f,0f)
        lineTo(0f,18f)
        lineTo(4f,14f)
        lineTo(7f,21f)
        lineTo(10f,20f)
        lineTo(7f,13f)
        lineTo(13f,13f)
        close()
    }
    private var cx = 0f
    private var cy = 0f
    private var left = 0f
    private var top = 0f
    private var scale = 1f
    private var pointer: DesktopPointer? = null

    fun updatePointer(next: DesktopPointer) {
        if (next === pointer) return
        next.position?.takeIf { it !== pointer?.position }?.let {
            localTouch = false
            cx = it.x.toFloat()
            cy = it.y.toFloat()
        }
        pointer = next
        invalidate()
    }

    private val ime get() = context.getSystemService(InputMethodManager::class.java)

    init {
        isFocusableInTouchMode = true
        pointerIcon = PointerIcon.getSystemIcon(context, PointerIcon.TYPE_NULL)
        setBackgroundColor(Color.BLACK)
        setOnFocusChangeListener { _, focused ->
            focusChanged(focused)
            if (!focused) releaseAll()
        }
    }

    fun releaseAll() {
        removeCallbacks(hold)
        dragging = false
        mouseButtons = 0
        keys.modifiers.clear()
        release()
    }

    private var showWhenFocused = false

    override fun onWindowFocusChanged(hasWindowFocus: Boolean) {
        super.onWindowFocusChanged(hasWindowFocus)
        if (!hasWindowFocus) releaseAll()
        else if (showWhenFocused) post { keyboard(true) }
    }

    fun keyboard(show: Boolean) {
        // A menu is a dialog window. Wait for the activity to own input again.
        showWhenFocused = show && !hasWindowFocus()
        if (showWhenFocused) return
        requestFocus()
        if (show) ime.showSoftInput(this, InputMethodManager.SHOW_IMPLICIT)
        else ime.hideSoftInputFromWindow(windowToken, 0)
    }

    override fun onCheckIsTextEditor() = true
    override fun onCreateInputConnection(out: EditorInfo): BaseInputConnection {
        out.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        out.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_FLAG_NO_FULLSCREEN or
            EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING or EditorInfo.IME_ACTION_NONE
        return object : BaseInputConnection(this, false) {
            override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
                if (hasFocus()) keys.text(text?.toString().orEmpty())
                return true
            }
            override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
                if (hasFocus()) {
                    repeat(beforeLength.coerceIn(0, 100)) { keys.press(14) }
                    repeat(afterLength.coerceIn(0, 100)) { keys.press(0xe053) }
                }
                return true
            }
            override fun sendKeyEvent(event: KeyEvent) = dispatchKeyEvent(event)
        }
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (event.keyCode == KeyEvent.KEYCODE_BACK || !hasFocus()) return super.dispatchKeyEvent(event)
        val down = event.action == KeyEvent.ACTION_DOWN
        if (down && event.isCtrlPressed && event.isAltPressed) {
            when (event.keyCode) {
                KeyEvent.KEYCODE_MOVE_HOME -> { clearFocus(); return true }
                KeyEvent.KEYCODE_BREAK -> { fullScreen(); return true }
            }
        }
        val scan = desktopScan(event)
        if (scan != null) {
            if (down) keys.input(listOf(key(scan, true))) else keys.send(listOf(key(scan, false)))
        } else if (down && event.unicodeChar > 0) keys.text(String(Character.toChars(event.unicodeChar)))
        return true
    }

    fun actualSize() { zoom = zoom / scale }

    fun present(tile: DesktopTile) {
        if (pending === tile) return
        pending = tile
        val old = screen
        if (old?.width != tile.width || old.height != tile.height) {
            if (old != null || pointer?.position == null) {
                cx = (old?.let { cx / it.width } ?: .5f) * tile.width
                cy = (old?.let { cy / it.height } ?: .5f) * tile.height
            }
            screen = Bitmap.createBitmap(tile.width, tile.height, Bitmap.Config.ARGB_8888)
        }
        Canvas(screen!!).drawBitmap(tile.bitmap, tile.x.toFloat(), tile.y.toFloat(), null)
        invalidate()
    }

    override fun onDraw(canvas: Canvas) {
        val image = screen ?: return
        cx = cx.coerceIn(0f, image.width - 1f)
        cy = cy.coerceIn(0f, image.height - 1f)
        scale = min(width.toFloat() / image.width, height.toFloat() / image.height) * zoom
        fun pan(room: Int, size: Int, cursor: Float, previous: Float): Float {
            val extra = room - size * scale
            if (extra >= 0) return extra / 2
            val margin = min(room / 3f, 24 * density)
            return previous.coerceIn(margin - cursor * scale, room - margin - cursor * scale).coerceIn(extra, 0f)
        }
        left = pan(width, image.width, cx, left)
        top = pan((height - covered).coerceAtLeast(1), image.height, cy, top)
        canvas.save()
        canvas.clipRect(0, 0, width, height)
        canvas.translate(left, top)
        canvas.scale(scale, scale)
        canvas.drawBitmap(image, 0f, 0f, paint)
        canvas.restore()
        media?.draw(this, canvas, left, top, scale, image)
        val shape = pointer?.shape
        if (shape?.hidden == true && localTouch) {
            // Windows hides its mouse after an RDPEI contact. Mark the contact
            // locally until another tool or a remote position takes over.
            paint.style = Paint.Style.STROKE
            paint.color = Color.BLACK
            paint.strokeWidth = 3f * density
            canvas.drawCircle(left + cx * scale, top + cy * scale, 6f * density, paint)
            paint.color = Color.WHITE
            paint.strokeWidth = density
            canvas.drawCircle(left + cx * scale, top + cy * scale, 6f * density, paint)
        } else if (shape != null && !shape.hidden) {
            canvas.save()
            canvas.translate(left + cx * scale, top + cy * scale)
            paint.style = Paint.Style.FILL
            if (shape.bitmap != null) {
                canvas.scale(scale, scale)
                canvas.drawBitmap(shape.bitmap, -shape.hotX.toFloat(), -shape.hotY.toFloat(), paint)
            } else {
                canvas.scale(density, density)
                paint.color = Color.BLACK
                canvas.drawPath(arrow, paint)
                paint.color = Color.WHITE
                paint.style = Paint.Style.STROKE
                paint.strokeWidth = 1f
                canvas.drawPath(arrow, paint)
            }
            canvas.restore()
        }
        pending?.let {
            if (!it.drawn) {
                it.drawn = true
                acknowledge()
            }
        }
    }

    private fun move(x: Float, y: Float): Event {
        cx = x.coerceIn(0f, (screen?.width ?: 1) - 1f)
        cy = y.coerceIn(0f, (screen?.height ?: 1) - 1f)
        invalidate()
        return mapOf("kind" to "move", "x" to cx.roundToInt(), "y" to cy.roundToInt())
    }
    private fun cursor() = move(cx, cy)

    private var mouseButtons = 0
    private val buttons = arrayOf("left", "right", "middle", "back", "forward")
    private fun mouse(event: MotionEvent): Boolean {
        localTouch = false
        val events = mutableListOf(move((event.x - left) / scale, (event.y - top) / scale))
        buttons.forEachIndexed { index, name ->
            val bit = 1 shl index
            if ((mouseButtons xor event.buttonState) and bit != 0) events += button(name, event.buttonState and bit != 0)
        }
        mouseButtons = event.buttonState
        for (vertical in listOf(true, false)) {
            val units = event.getAxisValue(if (vertical) MotionEvent.AXIS_VSCROLL else MotionEvent.AXIS_HSCROLL) * 120
            if (units != 0f) events += wheel(vertical, units.roundToInt())
        }
        keys.input(events)
        return true
    }

    override fun onHoverEvent(event: MotionEvent) =
        if (event.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE) mouse(event) else super.onHoverEvent(event)
    override fun onGenericMotionEvent(event: MotionEvent) =
        if (event.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE) mouse(event) else super.onGenericMotionEvent(event)

    private fun touch(event: MotionEvent) {
        localTouch = event.actionMasked != MotionEvent.ACTION_CANCEL
        val phase = when (event.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> "started"
            MotionEvent.ACTION_POINTER_UP, MotionEvent.ACTION_UP -> "ended"
            MotionEvent.ACTION_CANCEL -> "canceled"
            else -> "moved"
        }
        val indices = if (phase == "moved" || phase == "canceled") 0 until event.pointerCount else event.actionIndex..event.actionIndex
        val contacts = indices.map { i ->
            val position = move((event.getX(i) - left) / scale, (event.getY(i) - top) / scale)
            mapOf("id" to event.getPointerId(i), "phase" to phase, "x" to position["x"], "y" to position["y"])
        }
        keys.input(listOf(mapOf("kind" to "touch", "contacts" to contacts)))
    }

    private var x0 = 0f
    private var y0 = 0f
    private var span = 0f
    private var moved = false
    private var dragging = false
    private var multi = false
    private var pinching = false
    private val slop = ViewConfiguration.get(context).scaledTouchSlop
    private val hold = Runnable {
        dragging = true
        keys.input(listOf(cursor(), button("left", true)))
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (media?.touch(event) == true) return true
        if (event.actionMasked == MotionEvent.ACTION_DOWN) requestFocus()
        if (event.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE) return mouse(event)
        if (direct) {
            touch(event)
            return true
        }
        val two = event.pointerCount >= 2
        val x = if (two) (event.x + event.getX(1)) / 2 else event.x
        val y = if (two) (event.y + event.getY(1)) / 2 else event.y
        val distance = if (two) hypot(event.x - event.getX(1), event.y - event.getY(1)) else 0f
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                multi = false
                moved = false
                pinching = false
                postDelayed(hold, ViewConfiguration.getLongPressTimeout().toLong())
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                removeCallbacks(hold)
                multi = true
            }
            MotionEvent.ACTION_MOVE -> {
                if (multi && !two) return true
                val dx = x - x0
                val dy = y - y0
                val travel = hypot(dx, dy)
                if (!moved && !dragging && max(travel, abs(distance - span)) < slop) return true
                removeCallbacks(hold)
                if (!two) {
                    val gain = (1f + travel / (48 * density)).coerceAtMost(2.5f) / scale
                    keys.input(listOf(move(cx + dx * gain, cy + dy * gain)))
                } else {
                    if (!moved) pinching = abs(distance - span) > travel
                    if (pinching && span > 0) zoom *= distance / span
                    else keys.input(listOf(cursor(), wheel(true, (dy * 3 / density).roundToInt()),
                        wheel(false, (-dx * 3 / density).roundToInt())))
                }
                moved = true
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                removeCallbacks(hold)
                if (dragging) keys.input(listOf(button("left", false)))
                else if (!moved && event.actionMasked == MotionEvent.ACTION_UP) {
                    val name = if (multi) "right" else "left"
                    keys.send(listOf(cursor(), button(name, true), button(name, false)))
                }
                dragging = false
            }
        }
        x0 = x
        y0 = y
        span = distance
        return true
    }
}
