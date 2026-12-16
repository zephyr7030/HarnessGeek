package com.harnessgeek.app

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.IBinder

/** Keeps the frontend available for a bounded reverse request when no activity is running. */
class ReverseRequestService : Service() {
    private val handler = Handler(Looper.getMainLooper())

    override fun onBind(intent: Intent): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL, getString(R.string.notice_service_channel), NotificationManager.IMPORTANCE_LOW).apply {
                setSound(null, null)
                enableVibration(false)
            }
        )
        val notification = Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_launcher_monochrome)
            .setContentTitle(getString(R.string.notice_service_title))
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setVisibility(Notification.VISIBILITY_SECRET)
            .setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_DEFERRED)
            .build()
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(FOREGROUND_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SHORT_SERVICE)
        } else {
            startForeground(FOREGROUND_ID, notification)
        }
        handler.removeCallbacksAndMessages(null)
        handler.postDelayed({ stopSelf(startId) }, SERVICE_LIMIT_MILLIS)
        (application as? RootApplication)?.graph?.connection?.pokeDaemon()
        return START_NOT_STICKY
    }

    override fun onTimeout(startId: Int) {
        handler.removeCallbacksAndMessages(null)
        stopSelf(startId)
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        handler.removeCallbacksAndMessages(null)
        stopSelf(startId)
    }

    override fun onDestroy() {
        handler.removeCallbacksAndMessages(null)
        stopForeground(STOP_FOREGROUND_REMOVE)
        super.onDestroy()
    }

    private companion object {
        const val CHANNEL = "frontend_service"
        const val FOREGROUND_ID = 2
        // The daemon normally stops the service when its last request finishes.
        const val SERVICE_LIMIT_MILLIS = 60_000L
    }
}
