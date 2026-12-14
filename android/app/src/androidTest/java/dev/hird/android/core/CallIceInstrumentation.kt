package dev.hird.android.core

import android.app.Activity
import android.app.Instrumentation
import android.os.Bundle
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** Device smoke test: exercises actual libwebrtc ICE gathering, without a provider or hub. */
class CallIceInstrumentation : Instrumentation() {
    private var mode: String? = null

    override fun onCreate(arguments: Bundle?) {
        super.onCreate(arguments)
        mode = arguments?.getString("mode")
        start()
    }

    override fun onStart() {
        if (mode == "teams-settings") {
            val result = runCatching { checkTeamsSettings() }
            finish(if (result.isSuccess) Activity.RESULT_OK else Activity.RESULT_CANCELED,
                Bundle().apply { putString("stream", "\n${result.getOrElse { it.stackTraceToString() }}\n") })
            return
        }
        if (mode == "teams-media") {
            val result = runCatching {
                check(NativeController.available)
                org.slimcore.media.MediaHost(targetContext).use { host ->
                    NativeController.teamsMediaSynthetic(host, TeamsVideoCodec::class.java)
                }
                "Teams synthetic AVC and disabled device grant checks passed"
            }
            finish(if (result.isSuccess) Activity.RESULT_OK else Activity.RESULT_CANCELED,
                Bundle().apply { putString("stream", "\n${result.getOrElse { it.stackTraceToString() }}\n") })
            return
        }
        if (mode == "ui" || mode == "proximity" || mode == "route" || mode == "route-strict" || mode == "route-webrtc" || mode == "incoming-webrtc") {
            val result = runCatching { when (mode) {
                "ui" -> checkCallUi()
                "route" -> checkCallRoute()
                "route-strict" -> checkCallRoute(requireEarpiece = true)
                "route-webrtc" -> checkWebRtcCallRoute()
                "incoming-webrtc" -> checkWebRtcCallRoute(incoming = true)
                else -> checkCallProximity()
            } }
            finish(if (result.isSuccess) Activity.RESULT_OK else Activity.RESULT_CANCELED,
                Bundle().apply { putString("stream", "\n${result.getOrElse { it.stackTraceToString() }}\n") })
            return
        }
        val done = CountDownLatch(1)
        var result = "ICE gathering did not finish"
        var success = false
        val peer = CallPeer(targetContext, object : CallPeer.Listener {
            override fun onOffer(sdp: String) {
                val error = CallSdp.checkOffer(sdp)
                success = error == null
                result = error ?: "Valid offer with ${CallSdp.candidates(sdp)} candidate(s)"
                done.countDown()
            }
            override fun onConnected() {}
            override fun onLost() {}
            override fun onFailed(why: String) {
                result = why
                done.countDown()
            }
        })
        peer.start()
        done.await(25, TimeUnit.SECONDS)
        peer.close()
        finish(if (success) Activity.RESULT_OK else Activity.RESULT_CANCELED,
            Bundle().apply { putString("stream", "\n$result\n") })
    }
}
