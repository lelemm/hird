package dev.hird.android.core

import android.graphics.ImageFormat
import android.media.Image
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import java.io.Closeable
import java.nio.ByteBuffer

/** Owned by one Teams media worker. All operations use Android's system AVC codecs. */
internal class TeamsVideoCodec private constructor(
    private val codec: MediaCodec,
    private val width: Int,
    private val height: Int,
    private val encode: Boolean,
) : Closeable {
    private val info = MediaCodec.BufferInfo()
    private var config = ByteArray(0)

    companion object {
        private const val AVC = MediaFormat.MIMETYPE_VIDEO_AVC
        private const val FLEXIBLE = MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible
        private const val MAX_PACKET = 4 * 1024 * 1024
        private const val WAIT_US = 8_000L

        @JvmStatic
        fun open(encode: Boolean, width: Int, height: Int, fps: Int): TeamsVideoCodec {
            require(isSizeSupported(width, height))
            require(fps in 1..60)
            val format = MediaFormat.createVideoFormat(AVC, width, height).apply {
                setInteger(MediaFormat.KEY_COLOR_FORMAT, FLEXIBLE)
                if (encode) {
                    setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline)
                    setInteger(MediaFormat.KEY_BIT_RATE, 2_000_000)
                    setInteger(MediaFormat.KEY_FRAME_RATE, fps)
                    setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
                    setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                } else {
                    setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, MAX_PACKET)
                }
            }
            val list = MediaCodecList(MediaCodecList.REGULAR_CODECS)
            val name = (if (encode) list.findEncoderForFormat(format) else list.findDecoderForFormat(format))
                ?: error("Android has no compatible AVC codec")
            val codec = MediaCodec.createByCodecName(name)
            try {
                codec.configure(format, null, null, if (encode) MediaCodec.CONFIGURE_FLAG_ENCODE else 0)
                codec.start()
                return TeamsVideoCodec(codec, width, height, encode)
            } catch (e: Exception) {
                codec.release()
                throw e
            }
        }

        private fun isSizeSupported(w: Int, h: Int): Boolean =
            maxOf(w, h) in 16..1920 && minOf(w, h) in 16..1080 && w % 2 == 0 && h % 2 == 0
    }

    // The output PTS can belong to an earlier input. Carry it with the bytes across JNI.
    class Frame(val timestampUs: Long, val width: Int, val height: Int, val bytes: ByteArray)

    fun process(bytes: ByteArray, timestampUs: Long): Frame? {
        require(timestampUs >= 0)
        if (encode) require(bytes.size == width * height * 3 / 2)
        else require(bytes.size <= MAX_PACKET && annexB(bytes))
        val input = codec.dequeueInputBuffer(WAIT_US)
        // An overloaded decoder cannot skip an inter frame and still decode its dependants.
        check(input >= 0 || encode) { "Android AVC decoder input queue is full" }
        if (input >= 0) {
            if (encode) {
                requireNotNull(codec.getInputImage(input)).use { image -> putI420(image, bytes) }
            } else {
                requireNotNull(codec.getInputBuffer(input)).apply {
                    clear()
                    require(bytes.size <= remaining())
                    put(bytes)
                }
            }
            codec.queueInputBuffer(input, 0, bytes.size, timestampUs, 0)
        }
        var wait = if (input >= 0) WAIT_US else 0L
        repeat(4) {
            val output = codec.dequeueOutputBuffer(info, wait)
            wait = 0
            when {
                output == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                    if (encode) config = readConfig(codec.outputFormat)
                }
                output < 0 -> return null
                else -> try {
                    val frame = if (encode) encoded(output) else decoded(output)
                    if (frame != null) return frame
                } finally {
                    codec.releaseOutputBuffer(output, false)
                }
            }
        }
        return null
    }

    private fun readConfig(format: MediaFormat): ByteArray {
        val data = listOfNotNull(format.getByteBuffer("csd-0"), format.getByteBuffer("csd-1"))
            .map { read(it.duplicate()) }
        require(data.sumOf { it.size } <= MAX_PACKET && data.all(::annexB))
        return data.fold(ByteArray(0), ByteArray::plus)
    }

    private fun encoded(output: Int): Frame? {
        if (info.size == 0) return null
        val payload = requireNotNull(codec.getOutputBuffer(output)).let { buffer ->
            buffer.limit(info.offset + info.size)
            buffer.position(info.offset)
            read(buffer)
        }
        require(annexB(payload)) { "Android AVC output requires Annex B start codes" }
        if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
            config = payload
            return null
        }
        val key = info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
        val bytes = if (key && !containsParameterSets(payload)) config + payload else payload
        require(bytes.size <= MAX_PACKET)
        return Frame(info.presentationTimeUs, width, height, bytes)
    }

    private fun read(buffer: ByteBuffer): ByteArray {
        require(buffer.remaining() <= MAX_PACKET)
        return ByteArray(buffer.remaining()).also { buffer.get(it) }
    }

    private fun decoded(output: Int): Frame? {
        val image = codec.getOutputImage(output) ?: return null
        return image.use {
            require(it.format == ImageFormat.YUV_420_888 && it.planes.size == 3)
            val crop = it.cropRect
            require(isSizeSupported(crop.width(), crop.height()))
            require(crop.left % 2 == 0 && crop.top % 2 == 0)
            val format = codec.getOutputFormat(output)
            val full = format.getInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED) ==
                MediaFormat.COLOR_RANGE_FULL
            val bt709 = format.getInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT601_NTSC) ==
                MediaFormat.COLOR_STANDARD_BT709
            val rgba = packRgba(it, full, bt709)
            Frame(info.presentationTimeUs, crop.width(), crop.height(), rgba)
        }
    }

    private fun putI420(image: Image, bytes: ByteArray) {
        require(image.format == ImageFormat.YUV_420_888 && image.planes.size == 3)
        require(image.width == width && image.height == height)
        var pos = 0
        image.planes.forEachIndexed { index, plane ->
            val shift = if (index == 0) 0 else 1
            val buffer = plane.buffer
            val base = buffer.position()
            repeat(height shr shift) { y ->
                val line = base + y * plane.rowStride
                repeat(width shr shift) { x ->
                    buffer.put(line + x * plane.pixelStride, bytes[pos++])
                }
            }
        }
    }

    private fun packRgba(image: Image, full: Boolean, bt709: Boolean): ByteArray {
        val crop = image.cropRect
        val planes = image.planes
        val buffers = planes.map { it.buffer }
        val offsets = buffers.map { it.position() }
        fun component(index: Int, x: Int, y: Int): Int {
            val plane = planes[index]
            return buffers[index].get(offsets[index] + y * plane.rowStride + x * plane.pixelStride).toInt() and 255
        }
        val rgba = ByteArray(crop.width() * crop.height() * 4)
        val (cr, cgu, cgv, cb) = when {
            full && bt709 -> intArrayOf(403, 48, 120, 475)
            full -> intArrayOf(359, 88, 183, 454)
            bt709 -> intArrayOf(459, 55, 136, 541)
            else -> intArrayOf(409, 100, 208, 516)
        }
        var out = 0
        for (y in crop.top until crop.bottom) {
            for (x in crop.left until crop.right) {
                val luma = component(0, x, y)
                val yy = if (full) 256 * luma else 298 * (luma - 16)
                val u = component(1, x / 2, y / 2) - 128
                val v = component(2, x / 2, y / 2) - 128
                rgba[out++] = channel(yy + cr * v)
                rgba[out++] = channel(yy - cgu * u - cgv * v)
                rgba[out++] = channel(yy + cb * u)
                rgba[out++] = -1
            }
        }
        return rgba
    }

    private fun channel(value: Int): Byte = ((value + 128) shr 8).coerceIn(0, 255).toByte()

    override fun close() = codec.release()
}

private fun annexB(bytes: ByteArray): Boolean =
    bytes.size >= 4 && bytes[0] == 0.toByte() && bytes[1] == 0.toByte() &&
        (bytes[2] == 1.toByte() || (bytes[2] == 0.toByte() && bytes[3] == 1.toByte()))

private fun containsParameterSets(bytes: ByteArray): Boolean {
    var sps = false
    var pps = false
    for (i in 2 until bytes.lastIndex) {
        if (bytes[i] == 1.toByte() && bytes[i - 1] == 0.toByte() && bytes[i - 2] == 0.toByte()) {
            when (bytes[i + 1].toInt() and 31) {
                7 -> sps = true
                8 -> pps = true
            }
            if (sps && pps) return true
        }
    }
    return false
}
