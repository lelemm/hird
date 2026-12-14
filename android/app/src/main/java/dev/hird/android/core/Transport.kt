package dev.hird.android.core

import android.util.Log
import java.io.BufferedReader
import java.io.InputStreamReader
import java.io.OutputStreamWriter
import java.net.InetSocketAddress
import java.net.Socket
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue

/**
 * Carries newline-free JSON frames from a controller and JSON commands to it. The UI does not
 * know which transport is in use. Callbacks arrive on a background thread.
 */
interface FrameTransport {
    fun start(onFrame: (String) -> Unit, onStatus: (String?) -> Unit)
    fun send(json: String)
    fun stop()
}

/**
 * In-process: the controller in `libhird_android.so`. Starting it can take a while, so it starts
 * on the command thread, never the UI thread (invariant 7); commands sent before then wait, in
 * order, and are handed over once the handle exists.
 */
class NativeTransport(private val config: String) : FrameTransport {
    internal var onDesktopTile: (DesktopTile) -> Unit = {}
    internal var onCastTile: (DesktopTile) -> Unit = {}
    private var handle = 0L // writer thread only
    @Volatile private var running = false
    private val writer = Executors.newSingleThreadExecutor { r -> Thread(r, "hird-commands").apply { isDaemon = true } }

    override fun start(onFrame: (String) -> Unit, onStatus: (String?) -> Unit) {
        running = true
        writer.execute {
            val h = try {
                if (!NativeController.available) error("libhird_android could not be loaded")
                NativeController.start(config)
            } catch (e: Throwable) {
                onFrame(jsonOf("stopped" to mapOf("error" to (e.message ?: e.javaClass.simpleName))).toString())
                return@execute
            }
            handle = h
            Thread({
                var first = true
                while (running) {
                    val frame = try { NativeController.waitFrame(h, 500) } catch (e: Throwable) {
                        onStatus("The controller stopped: ${e.message}"); break
                    } ?: continue
                    if (first) { onStatus(null); first = false }
                    if (frame == "{\"desktopTile\":true}") {
                        NativeController.desktopTile(h)?.let { onDesktopTile(DesktopTile(it)) }
                    } else if (frame == "{\"castTile\":true}") {
                        NativeController.castTile(h)?.let { onCastTile(DesktopTile(it)) }
                    } else onFrame(frame)
                }
            }, "hird-frames").apply { isDaemon = true; start() }
        }
    }

    // All JNI commands go through one FIFO, including audio and its final stop. The native
    // controller queues commands, but obtaining its registry lock can still wait on startup.
    // Neither that lock nor a backlog of audio may hold the UI thread.
    @Synchronized override fun send(json: String) {
        if (!running) return
        writer.execute {
            if (handle != 0L) {
                try { NativeController.command(handle, json) }
                catch (e: Exception) { Log.w("hird", "command refused: ${e.message}") }
            }
        }
    }

    @Synchronized override fun stop() {
        if (!running) return
        running = false
        writer.execute {
            if (handle != 0L) NativeController.stop(handle)
            handle = 0
        }
        writer.shutdown()
    }

}

/**
 * Development: a desktop-built controller (`hird --view-controller fleet dark`) bridged to TCP and
 * reached through `adb reverse`. Each connection is one controller. It reconnects after a drop.
 */
class TcpTransport(
    private val host: String,
    private val port: Int,
    private val initialCommand: () -> String,
) : FrameTransport {
    @Volatile private var running = false
    @Volatile private var socket: Socket? = null
    private val outbox = LinkedBlockingQueue<String>()
    private val writer = Executors.newSingleThreadExecutor { r -> Thread(r, "hird-commands").apply { isDaemon = true } }

    override fun start(onFrame: (String) -> Unit, onStatus: (String?) -> Unit) {
        running = true
        Thread({
            var delay = 500L
            while (running) {
                try {
                    onStatus("Connecting to the controller at $host:$port…")
                    val s = Socket()
                    s.connect(InetSocketAddress(host, port), 3000)
                    s.tcpNoDelay = true
                    socket = s
                    outbox.clear() // never replay commands meant for an earlier controller
                    val reader = BufferedReader(InputStreamReader(s.getInputStream(), Charsets.UTF_8), 1 shl 16)
                    val out = OutputStreamWriter(s.getOutputStream(), Charsets.UTF_8)
                    // Replay current UI state, not a queued click targeting an old connection.
                    out.write(initialCommand()); out.write("\n"); out.flush()
                    writer.execute { drain(out) }
                    var first = true
                    while (running) {
                        val line = reader.readLine() ?: break
                        if (first) { onStatus(null); first = false; delay = 500 }
                        if (line.isNotBlank()) onFrame(line)
                    }
                } catch (e: Exception) {
                    Log.w("hird", "dev transport: ${e.message}")
                }
                socket?.runCatching { close() }
                socket = null
                if (!running) break
                onStatus("No controller at $host:$port. Retrying…")
                Thread.sleep(delay)
                delay = (delay * 2).coerceAtMost(5000)
            }
        }, "hird-frames").apply { isDaemon = true; start() }
    }

    private fun drain(out: OutputStreamWriter) {
        try {
            while (running && socket != null) {
                val next = outbox.poll(250, java.util.concurrent.TimeUnit.MILLISECONDS) ?: continue
                out.write(next); out.write("\n"); out.flush()
            }
        } catch (e: Exception) {
            Log.w("hird", "dev transport write: ${e.message}")
        }
    }

    override fun send(json: String) { outbox.offer(json) }

    override fun stop() {
        running = false
        socket?.runCatching { close() }
        writer.shutdownNow()
    }
}
