package dev.hird.android.core

import android.graphics.Bitmap
import java.nio.ByteBuffer
import java.nio.ByteOrder

/** Runs on hird-frames. JNI prefixes the decoded RGBA tile with the stream and six u16s. */
internal class DesktopTile(buffer: ByteBuffer) {
    val stream = buffer.order(ByteOrder.LITTLE_ENDIAN).int.toLong() and 0xffffffffL
    val width = buffer.short.toInt()
    val height = buffer.short.toInt()
    val x = buffer.short.toInt()
    val y = buffer.short.toInt()
    val bitmap = Bitmap.createBitmap(buffer.short.toInt(), buffer.short.toInt(), Bitmap.Config.ARGB_8888)
        .apply { copyPixelsFromBuffer(buffer) }
    var drawn = false
}
