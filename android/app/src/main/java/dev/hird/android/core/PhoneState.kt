package dev.hird.android.core

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.NetworkCapabilities
import android.os.Build
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log
import androidx.core.content.ContextCompat
import dev.hird.android.BuildConfig

/** Process-wide snapshots for newly enabled hubs. Keep these independent of the active
 * screen, as every saved hub stays attached while the service is running. */
internal object PhoneState {
    private var network = LinkEvent(0, "network", 0)
    private var hasNetwork = false
    private var power: LinkEvent? = null
    private var service = false
    private var watching = false

    fun snapshot(): List<LinkEvent> {
        val now = System.currentTimeMillis()
        return listOfNotNull(
            LinkEvent(now, "app", 3),
            LinkEvent(now, "app", if (HirdRuntime.shown) 1 else 0),
            LinkEvent(now, "service", if (service) 1 else 0),
            network.copy(atMs = now),
            power?.copy(atMs = now),
        )
    }

    private fun emit(event: LinkEvent) {
        for (rt in HirdRuntime.running.values) rt.diagnostics?.event(event)
    }

    private val wake = ScreenWake()
    private var powerManager: PowerManager? = null
    private var appContext: Context? = null

    private fun screenOn() {
        if (!online) {
            val cm = appContext?.getSystemService(android.net.ConnectivityManager::class.java)
            if (cm?.activeNetwork != null) networkAvailable()
        }
        if (wake.consume(SystemClock.elapsedRealtime())) {
            // Keep the hub in notification mode until onStart actually shows it.
            HirdRuntime.controller?.send("shell.wake")
        }
    }

    fun visible(on: Boolean) {
        if (on) screenOn() else wake.hidden(SystemClock.elapsedRealtime(), powerManager?.isInteractive == false)
        emit(LinkEvent(System.currentTimeMillis(), "app", if (on) 1 else 0))
    }

    fun service(running: Boolean) {
        if (running == service) return
        service = running
        emit(LinkEvent(System.currentTimeMillis(), "service", if (running) 1 else 0))
    }

    fun watchPower(context: Context) {
        appContext = context.applicationContext
        if (watching) return
        val manager = context.getSystemService(PowerManager::class.java) ?: return
        powerManager = manager
        fun update() {
            val bits = (if (manager.isDeviceIdleMode) 1L else 0L) or (if (manager.isPowerSaveMode) 2L else 0L)
            if (bits == power?.value) return
            val event = LinkEvent(System.currentTimeMillis(), "power", bits)
            power = event
            emit(event)
        }
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                val code = when (intent.action) {
                    Intent.ACTION_SCREEN_OFF -> 4L
                    Intent.ACTION_SCREEN_ON -> 5L
                    Intent.ACTION_USER_PRESENT -> 6L
                    else -> return update()
                }
                emit(LinkEvent(System.currentTimeMillis(), "app", code))
                if (code == 4L) wake.off(SystemClock.elapsedRealtime(), HirdRuntime.shown)
                else screenOn()
            }
        }
        val filter = IntentFilter(PowerManager.ACTION_DEVICE_IDLE_MODE_CHANGED).apply {
            addAction(PowerManager.ACTION_POWER_SAVE_MODE_CHANGED)
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_SCREEN_ON)
            addAction(Intent.ACTION_USER_PRESENT)
        }
        watching = runCatching {
            ContextCompat.registerReceiver(context, receiver, filter, ContextCompat.RECEIVER_NOT_EXPORTED)
        }.isSuccess
        update()
    }

    // Called on the network callback thread. Most Android versions redact a VPN owner's
    // UID to other apps. Never infer Tailscale from VPN presence or from installed apps.
    fun capabilities(context: Context, caps: NetworkCapabilities): LinkEvent {
        var bits = LinkEvent.DEFAULT
        if (caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)) bits = bits or LinkEvent.WIFI
        if (caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)) bits = bits or LinkEvent.CELLULAR
        if (caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)) bits = bits or LinkEvent.ETHERNET
        if (caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) bits = bits or LinkEvent.VPN
        if (caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)) bits = bits or LinkEvent.VALIDATED
        val owner = if (bits and LinkEvent.VPN != 0L && Build.VERSION.SDK_INT >= 30 && caps.ownerUid >= 0)
            runCatching { context.packageManager.getPackagesForUid(caps.ownerUid)?.singleOrNull() }.getOrNull()
        else null
        return LinkEvent(System.currentTimeMillis(), "network", bits, when (owner) {
            null -> 0L
            "com.tailscale.ipn" -> 1L
            else -> 2L
        })
    }

    private val mobileVpn: Boolean get() =
        (BuildConfig.DEBUG && Log.isLoggable("hird-mobile-vpn", Log.DEBUG)) ||
            (network.value and LinkEvent.CELLULAR != 0L && network.value and LinkEvent.VPN != 0L)

    /** True until Android explicitly reports that the default network was lost (`onLost`). */
    private val online: Boolean get() = !hasNetwork || network.value != 0L

    private fun networkPayload(): Map<String, Any> = mapOf("mobileVpn" to mobileVpn, "online" to online)

    fun sendNetworkState(controller: Controller) =
        controller.send("shell.networkState", networkPayload())

    fun networkAvailable() {
        if (online) return
        hasNetwork = false
        HirdRuntime.broadcast("shell.networkState", networkPayload())
    }

    fun networkChanged(event: LinkEvent, replacement: Boolean = false) {
        if (!replacement && hasNetwork && event.value == network.value && event.detail == network.detail) return
        val beforeVpn = mobileVpn
        val beforeOnline = online
        hasNetwork = true
        network = event
        if (mobileVpn != beforeVpn || online != beforeOnline) {
            HirdRuntime.broadcast("shell.networkState", networkPayload())
        }
        emit(event)
    }
}

// onStop and SCREEN_OFF may arrive in either order. elapsedRealtime includes
// deep sleep. Only the app that was in view needs to warm its selected hub.
internal class ScreenWake {
    private var hiddenAt: Long? = null
    private var offAt: Long? = null

    fun hidden(now: Long, screenOff: Boolean) {
        hiddenAt = now
        if (screenOff && offAt == null) offAt = now
    }

    fun off(now: Long, shown: Boolean) {
        if (shown || hiddenAt?.let { now - it <= 2_000 } == true) {
            if (offAt == null) offAt = now
        }
        hiddenAt = null
    }

    fun consume(now: Long): Boolean {
        val start = offAt ?: return false
        offAt = null
        hiddenAt = null
        return now - start >= 10_000
    }
}
