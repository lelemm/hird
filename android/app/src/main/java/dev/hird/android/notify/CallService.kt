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
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // An old notification must never mute or end a replacement call.
        if (intent?.action == ACTION_END || intent?.action == ACTION_MUTE) {
            if (intent.getStringExtra("callId") != TelecomCalls.activeId || TelecomCalls.activeId == null) return START_NOT_STICKY
        }
        when (intent?.action) {
            ACTION_END -> { CallManager.end(); return START_NOT_STICKY }
            ACTION_MUTE -> { CallManager.mute(!CallManager.muted); return START_NOT_STICKY }
        }
        // startForeground first, always: a service started for the foreground that stops before
        // calling it is an error. A call that already ended then simply lets it go.
        val n = notification(this)
        runCatching {
            if (Build.VERSION.SDK_INT >= 30) startForeground(ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE or ServiceInfo.FOREGROUND_SERVICE_TYPE_PHONE_CALL)
            else startForeground(ID, n)
        }.onFailure { CallManager.end(); stopSelf(); return START_NOT_STICKY }
        if (!CallManager.phase.live) stopSelf()
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        getSystemService(NotificationManager::class.java).cancel(ID)
        super.onDestroy()
    }

    companion object {
        const val ID = 40
        private const val CHANNEL = "hird.call"
        const val ACTION_END = "dev.hird.android.CALL_END"
        const val ACTION_MUTE = "dev.hird.android.CALL_MUTE"

        /** Redraws the ongoing notification (state, mute) while the call lives. */
        fun update(context: Context) {
            if (!CallManager.phase.live) return
            context.getSystemService(NotificationManager::class.java).notify(ID, notification(context))
        }

        private fun notification(context: Context): Notification {
            context.getSystemService(NotificationManager::class.java).createNotificationChannel(
                NotificationChannel(CHANNEL, "Voice calls", NotificationManager.IMPORTANCE_LOW).apply {
                    description = "A voice call with a thread is running"; setShowBadge(false)
                })
            val phase = CallManager.phase
            val text = when {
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
            if (Build.VERSION.SDK_INT >= 31) {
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
