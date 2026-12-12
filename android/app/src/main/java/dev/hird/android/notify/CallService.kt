package dev.hird.android.notify

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Person
import android.net.Uri
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.os.SystemClock
import dev.hird.android.R
import dev.hird.android.core.CallManager
import dev.hird.android.core.CallPhase

/**
 * A voice call's foreground service (type microphone): it keeps the call, and the microphone,
 * with the screen off or another app in front. Its ongoing notification shows the thread, the
 * call's clock, and Mute and End. [CallManager] starts and stops it.
 */
class CallService : Service() {
    private var serviceCallId: String? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // An old notification must never mute or end a replacement call.
        if (intent?.action == ACTION_END || intent?.action == ACTION_MUTE) {
            if (!lifecycle.canUpdate(intent.getStringExtra("callId")) || intent.getStringExtra("callId") != TelecomCalls.activeId) {
                if (serviceCallId == null) stopSelfResult(startId)
                return START_NOT_STICKY
            }
        }
        when (intent?.action) {
            ACTION_END -> { CallManager.end(); return START_NOT_STICKY }
            ACTION_MUTE -> { CallManager.mute(!CallManager.muted); return START_NOT_STICKY }
        }
        val id = intent?.getStringExtra("callId")
        // startForegroundService is asynchronous. Even if the user cancelled before we
        // arrived, satisfy Android's promotion handshake with an ordinary notification.
        if (!lifecycle.isRequested(id) || id != TelecomCalls.activeId || !CallManager.phase.live) {
            if (serviceCallId == null) {
                runCatching { foreground(notification(this, callStyle = false), microphone = false) }
                stopSelfResult(startId)
            }
            return START_NOT_STICKY
        }
        id ?: return START_NOT_STICKY
        val result = runCatching { foreground(notification(this), microphone = true) }
            .recoverCatching { foreground(notification(this, callStyle = false), microphone = true) }
        if (result.isFailure) {
            lifecycle.finish(id)
            CallManager.foregroundFailed(id, result.exceptionOrNull()?.message)
            stopSelfResult(startId)
            return START_NOT_STICKY
        }
        serviceCallId = id
        lifecycle.promote(id)
        CallManager.foregroundReady(id)
        return START_NOT_STICKY
    }

    private fun foreground(n: Notification, microphone: Boolean) {
        if (Build.VERSION.SDK_INT >= 30) {
            val types = ServiceInfo.FOREGROUND_SERVICE_TYPE_PHONE_CALL or
                (if (microphone) ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE else 0)
            startForeground(ID, n, types)
        } else startForeground(ID, n)
    }

    override fun onDestroy() {
        val id = serviceCallId
        val wasLive = lifecycle.canUpdate(id)
        lifecycle.destroyed(id)
        if (wasLive && id != null) CallManager.foregroundFailed(id, "The Android call service stopped.")
        super.onDestroy()
    }

    companion object {
        const val ID = 40
        private const val CHANNEL = "hird.call"
        const val ACTION_END = "dev.hird.android.CALL_END"
        const val ACTION_MUTE = "dev.hird.android.CALL_MUTE"

        private val lifecycle = CallNotificationLifecycle()

        /** Start the service before opening the microphone or posting updates. */
        fun start(context: Context, id: String): Result<Unit> {
            lifecycle.request(id)
            return runCatching {
                context.startForegroundService(Intent(context, CallService::class.java).putExtra("callId", id))
                Unit
            }.onFailure { lifecycle.finish(id) }
        }

        /** Cancel this call's gate on the main thread; the caller stops a promoted service off-thread. */
        fun finish(id: String): Boolean = lifecycle.finish(id)

        /** Never publish CallStyle before startForeground has succeeded. */
        fun update(context: Context) {
            val id = TelecomCalls.activeId
            if (!CallManager.phase.live || !lifecycle.canUpdate(id)) return
            val manager = context.getSystemService(NotificationManager::class.java)
            // Some Android variants reject an update while Telecom/FGS bookkeeping catches up.
            // Fall back to a conventional ongoing notification with the same controls.
            runCatching { manager.notify(ID, notification(context)) }
                .recoverCatching { manager.notify(ID, notification(context, callStyle = false)) }
                .onFailure { android.util.Log.w("HIRD", "Could not refresh call notification", it) }
        }

        private fun notification(context: Context, callStyle: Boolean = true): Notification {
            context.getSystemService(NotificationManager::class.java).createNotificationChannel(
                NotificationChannel(CHANNEL, "Voice calls", NotificationManager.IMPORTANCE_LOW).apply {
                    description = "A voice call with a thread is running"; setShowBadge(false)
                })
            val phase = CallManager.phase
            val text = when {
                CallManager.reconnecting -> "Reconnecting…"
                phase == CallPhase.Active && CallManager.muted -> "In a call · muted"
                phase == CallPhase.Active -> "In a call"
                else -> "Connecting…"
            }
            fun actionIntent(action: String, code: Int): PendingIntent {
                val id = TelecomCalls.activeId
                return PendingIntent.getService(context, code,
                    Intent(context, CallService::class.java).setAction(action)
                        .setData(id?.let { Uri.fromParts("hird", it, null) }).putExtra("callId", id),
                    PendingIntent.FLAG_IMMUTABLE)
            }
            val end = actionIntent(ACTION_END, 42)
            val b = Notification.Builder(context, CHANNEL)
                .setSmallIcon(R.drawable.ic_stat_hird)
                .setContentTitle(listOfNotNull(CallManager.hubName, CallManager.title.ifBlank { "Voice call" }).joinToString(" · "))
                .setContentText(text)
                .setCategory(Notification.CATEGORY_CALL)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setContentIntent(CallActivity.pending(context, null, false, 40))
                .addAction(Notification.Action.Builder(null, if (CallManager.muted) "Unmute" else "Mute",
                    actionIntent(ACTION_MUTE, 41)).build())
            if (Build.VERSION.SDK_INT >= 31 && callStyle) {
                val person = Person.Builder().setName(CallManager.title.ifBlank { "HIRD voice call" }).setImportant(true).build()
                b.setStyle(Notification.CallStyle.forOngoingCall(person, end))
                    .setSubText(CallManager.hubName)
                    .setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
            } else b.addAction(Notification.Action.Builder(null, "End", end).build())
            CallManager.startedAt?.let { started ->
                // The clock: elapsedRealtime to wall time for the chronometer.
                b.setWhen(System.currentTimeMillis() - (SystemClock.elapsedRealtime() - started)).setUsesChronometer(true).setShowWhen(true)
            }
            return b.build()
        }
    }
}
