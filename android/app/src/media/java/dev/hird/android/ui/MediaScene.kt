package dev.hird.android.ui

import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.Rect
import android.os.Bundle
import android.os.Debug
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.Process
import android.util.Log
import android.view.PixelCopy
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import dev.hird.android.core.DesktopTile
import dev.hird.android.core.FrameJson
import dev.hird.android.core.NativeController
import dev.hird.android.core.ViewStore
import java.nio.ByteBuffer
import java.util.concurrent.Semaphore
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

/** Separate developer APK. No hub, controller, launcher or application data. */
class MediaScene : ComponentActivity() {
    private val store = ViewStore()
    private val timer = Handler(Looper.getMainLooper())
    private val ack = Semaphore(0)
    private val logging = HandlerThread("media-diagnostics")
    private lateinit var writer: Handler
    private lateinit var media: DesktopMedia
    private var count = 0
    private var busy = false
    private var telemetry = false
    private var picturesDrawn = 0L
    private var end = Long.MAX_VALUE
    private var last: DesktopView? = null
    private var drawn: Array<DesktopMedia.Tile>? = null
    private external fun pictures()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        count = intent.getIntExtra("streams", 1).coerceIn(0, 4)
        busy = intent.getBooleanExtra("busy", false)
        telemetry = intent.getBooleanExtra("diagnosticTelemetry", false)
        val seconds = intent.getIntExtra("seconds", 10).coerceIn(1, 3600)
        val w = intent.getIntExtra("width", 1280)
        val h = intent.getIntExtra("height", 720)
        val fps = intent.getIntExtra("fps", 30)
        media = DesktopMedia(count, intent.getBooleanExtra("floating", false),
            intent.getBooleanExtra("clip", false), telemetry, ::record)
        val d = FrameJson.parseToJsonElement("""{"stream":1,"selected":{},"entry":{"state":"connected"},
            "thread":{"title":"Offline test","id":"test"}}""")
        store.ingest("""{"views":{"shell":{"threadId":"test"}}}""")
        setContent {
            HirdTheme(null) {
                val config = LocalConfiguration.current
                val metrics = LocalMetrics.current
                val form = FormFactor.of(config.screenWidthDp.toFloat(), config.screenHeightDp.toFloat(), metrics)
                with(LocalDensity.current) {
                    media.touchSize = metrics.touch.toPx()
                    media.textSize = LocalType.current.small.fontSize.toPx()
                }
                media.panel = LocalHird.current.panel.toArgb()
                media.muted = LocalHird.current.muted.toArgb()
                DesktopPlace(form, store, d, { command, _ ->
                    if (command == "desktop.ack") {
                        picturesDrawn++
                        ack.release()
                    }
                }, {}, {}, { T("Offline chat") }, media, intent.getBooleanExtra("dock", false))
            }
        }
        if (telemetry) {
            logging.start()
            writer = Handler(logging.looper)
        }
        thread(name = "picture-fixture") {
            check(NativeController.available)
            if (count > 0) thread(name = "media-receiver") {
                val produced = media.runSource(w, h, fps, count, intent.getBooleanExtra("script", false), telemetry)
                if (telemetry) Log.i(TAG, "produced $produced")
            }
            pictures()
        }
        timer.postDelayed({
            if (media.stopped) return@postDelayed
            end = System.nanoTime() + seconds * 1_000_000_000L
            if (telemetry) report("start")
            timer.postDelayed({
                media.stopped = true
                if (telemetry) {
                    report("end")
                    timer.postDelayed(::verify, 500)
                }
            }, seconds * 1000L)
        }, 3000)
    }

    private fun report(phase: String) {
        val elapsed = System.nanoTime()
        val cpu = Process.getElapsedCpuTime()
        val count = picturesDrawn
        writer.post {
            val gc = Debug.getRuntimeStat("art.gc.gc-count")?.toLongOrNull() ?: 0
            val blocked = Debug.getRuntimeStat("art.gc.blocking-gc-count")?.toLongOrNull() ?: 0
            Log.i(TAG, "$phase $elapsed $cpu $count $gc $blocked")
        }
    }

    // Decoder worker. As in Transport, copy into DesktopTile here, then
    // publish to the store on main. Admit at most one outstanding picture.
    private fun picture(buffer: ByteBuffer): Boolean {
        if (media.stopped) return false
        val tile = DesktopTile(buffer)
        runOnUiThread { if (!media.stopped) store.desktopTile = tile }
        return busy && ack.tryAcquire(2, TimeUnit.SECONDS) && !media.stopped
    }

    private fun record(view: DesktopView, start: Long, cpu: Long, tiles: Array<DesktopMedia.Tile>) {
        last = view
        drawn = tiles
        if (start >= end || end == Long.MAX_VALUE) return
        val frames = LongArray(tiles.size * 2)
        for ((i, tile) in tiles.withIndex()) {
            val frame = tile.frame ?: continue
            frames[2 * i] = frame.sequence
            frames[2 * i + 1] = frame.ready
        }
        view.viewTreeObserver.registerFrameCommitCallback {
            val commit = System.nanoTime()
            writer.post { Log.i(TAG, "draw $start $cpu $commit ${frames.joinToString(" ")}") }
        }
    }

    // Verify the final stable rendered pattern, after the measurement interval.
    private fun verify() {
        val view = last ?: return
        val tiles = drawn ?: return
        val at = IntArray(2)
        view.getLocationInWindow(at)
        val area = Rect(at[0], at[1], at[0] + view.width, at[1] + view.height)
        val bitmap = Bitmap.createBitmap(view.width, view.height, Bitmap.Config.ARGB_8888)
        PixelCopy.request(window, area, bitmap, { result ->
            var verified = 0
            if (result == PixelCopy.SUCCESS) for (tile in tiles) {
                val frame = tile.frame ?: continue
                val dest = tile.dest
                var bits = 0L
                for (i in 0..63) {
                    val x = (dest.left + (i % 16 + .5f) * dest.width() / 16).toInt()
                    val y = (dest.top + (i / 16 + .5f) * dest.height() / 4).toInt()
                    if (x in 0 until bitmap.width && y in 0 until bitmap.height &&
                        Color.red(bitmap.getPixel(x, y)) >= 128) bits = bits or (1L shl i)
                }
                if ((bits and 0xffffffffL) == frame.sequence && bits ushr 32 == frame.timestamp) verified++
            }
            Log.i(TAG, "verified $verified $count")
        }, writer)
    }

    override fun onStop() {
        timer.removeCallbacksAndMessages(null)
        media.stopped = true
        ack.release()
        super.onStop()
        finish()
    }

    override fun onDestroy() {
        if (telemetry) logging.quitSafely()
        super.onDestroy()
    }

    private companion object { const val TAG = "HirdMedia" }
}
