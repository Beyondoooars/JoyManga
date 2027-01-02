package com.joymanga.app

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log

/** Main-thread owner of the latest download snapshot, including while a service start is pending. */
internal object AndroidDownloadNotifications {
    const val ONGOING_ID = 1201
    const val ACTION_CANCEL = "com.joymanga.app.DOWNLOAD_CANCEL"
    private const val CHANNEL = "joymanga_downloads"
    private const val DONE_ID = 1202
    private const val REQUEST_NOTIFICATION_PERMISSION = 101
    private const val UPDATE_DELAY_MS = 750L
    private const val ACTIVITY_HANDOFF_MS = 5_000L

    private val state = DownloadStatusState()
    private val handler = Handler(Looper.getMainLooper())
    private var update: Runnable? = null
    private var activityHandoff: Runnable? = null
    private var foregroundService: DownloadService? = null
    @Volatile private var channelCreated = false
    val progress: DownloadProgress? get() = state.progress
    val isServiceStartPending: Boolean get() = state.serviceStartPending

    fun onActivityCreated() {
        activityHandoff?.let { handler.removeCallbacks(it) }
        activityHandoff = null
        foregroundService?.onActivityActive()
    }

    fun onActivityDestroyed(context: Context, changingConfigurations: Boolean) {
        when (mainActivityState.downloadOwner(changingConfigurations)) {
            ActivityLifecycleState.DownloadOwner.ACTIVITY -> Unit
            ActivityLifecycleState.DownloadOwner.NONE -> {
                // 若 Rust 侧仍有在途下载，保留 DownloadService 由其后台看门狗与独立网络跟踪器接管，
                // 避免系统回收后台 Activity 时撤掉前台服务保护与 WakeLock。
                if (progress != null && NativeRuntimeBridge.activeDownloadCount() > 0) return
                clear(context)
            }
            ActivityLifecycleState.DownloadOwner.RECREATING -> {
                onActivityCreated()
                val handoff = Runnable {
                    activityHandoff = null
                    if (!mainActivityState.hasLiveActivities &&
                        !(progress != null && NativeRuntimeBridge.activeDownloadCount() > 0)
                    ) {
                        clear(context)
                    }
                }
                activityHandoff = handoff
                handler.postDelayed(handoff, ACTIVITY_HANDOFF_MS)
            }
        }
    }

    fun onActivityStarted(activity: MainActivity) {
        foregroundService?.onActivityActive()
        if (progress == null) return
        refresh(activity.applicationContext)
        requestPermissionIfNeeded(activity)
    }

    fun report(
        activity: MainActivity,
        active: Int,
        speed: String,
        current: Int,
        total: Int,
        notifyCompleted: Boolean,
    ) {
        val context = activity.applicationContext
        when (state.update(active, speed, current, total, notifyCompleted)) {
            DownloadStatusState.Change.UNCHANGED -> {
                if (state.needsOngoingNotification { isOngoingNotificationPresent(context) }) refresh(context)
            }
            DownloadStatusState.Change.STARTED -> {
                cancelNotification(context, DONE_ID)
                refresh(context)
            }
            DownloadStatusState.Change.PROGRESS -> scheduleRefresh(context)
            DownloadStatusState.Change.STOPPED -> stopOngoing(context)
            DownloadStatusState.Change.COMPLETED -> {
                stopOngoing(context)
                postCompletion(context)
            }
        }
        if (progress != null && mainActivityState.foreground) requestPermissionIfNeeded(activity)
    }

    fun clear(context: Context) {
        onActivityCreated()
        state.reset()
        stopOngoing(context)
    }

    /** 后台看门狗或原生取消后同步在途章节数变化，立即刷新前台服务通知。 */
    fun syncActiveCountFromBackground(context: Context, active: Int) {
        if (state.syncBackgroundActiveCount(active)) {
            refresh(context)
        }
    }

    /** 归零也可能是失败、暂停或取消。只有 Rust 确认整批完成时才补发通知。 */
    fun finishFromBackground(context: Context, confirmed: Boolean) {
        val change = state.update(0, "", 0, 0, notifyCompleted = confirmed)
        clear(context)
        if (change == DownloadStatusState.Change.COMPLETED) postCompletion(context)
    }

    private fun postCompletion(context: Context) {
        postNotification(context, DONE_ID) {
            notificationBuilder(context)
                .setSmallIcon(android.R.drawable.stat_sys_download_done)
                .setContentTitle("下载完成")
                .setContentText("点击查看下载与传输")
                .setAutoCancel(true)
                .build()
        }
    }

    fun onStartCommandReceived() {
        state.serviceStartPending = false
    }

    fun onServicePromoted(service: DownloadService) {
        state.serviceStartPending = false
        state.foregroundServiceSuppressed = false
        foregroundService = service
    }

    fun onServiceStopped(service: DownloadService) {
        if (foregroundService === service) foregroundService = null
    }

    fun onForegroundServiceUnavailable(context: Context) {
        state.serviceStartPending = false
        if (state.progress != null) {
            state.foregroundServiceSuppressed = true
        }
        showFallback(context)
    }

    fun showFallback(context: Context) {
        val latest = progress ?: return
        postNotification(context, ONGOING_ID) { ongoingNotification(context, latest, canCancel = false) }
    }

    private fun scheduleRefresh(context: Context) {
        if (update != null) return
        val runnable = Runnable { refresh(context) }
        update = runnable
        handler.postDelayed(runnable, UPDATE_DELAY_MS)
    }

    private fun cancelRefresh() {
        update?.let { handler.removeCallbacks(it) }
        update = null
    }

    private fun refresh(context: Context) {
        cancelRefresh()
        val latest = progress ?: return
        when (state.presentation(mainActivityState.foreground, foregroundService != null)) {
            DownloadStatusState.Presentation.WAIT -> Unit
            DownloadStatusState.Presentation.FOREGROUND_NOTIFICATION ->
                postNotification(context, ONGOING_ID) { ongoingNotification(context, latest, canCancel = true) }
            DownloadStatusState.Presentation.START_SERVICE -> startService(context)
            DownloadStatusState.Presentation.FALLBACK_NOTIFICATION -> showFallback(context)
        }
    }

    private fun startService(context: Context) {
        try {
            val intent = Intent(context, DownloadService::class.java)
            val component = if (Build.VERSION.SDK_INT >= 26) {
                context.startForegroundService(intent)
            } else {
                context.startService(intent)
            }
            state.serviceStartPending = component != null
            if (!state.serviceStartPending) {
                onForegroundServiceUnavailable(context)
            }
        } catch (error: RuntimeException) {
            Log.w("JoyManga", "下载前台服务启动失败", error)
            onForegroundServiceUnavailable(context)
        }
    }

    private fun stopOngoing(context: Context) {
        cancelRefresh()
        // A pending start must reach onStartCommand so it can acknowledge startForegroundService.
        foregroundService?.stopDownload()
        cancelNotification(context, ONGOING_ID)
    }

    private fun cancelNotification(context: Context, id: Int) {
        try {
            context.getSystemService(NotificationManager::class.java).cancel(id)
        } catch (error: RuntimeException) {
            Log.w("JoyManga", "清除下载通知失败", error)
        }
    }

    private fun isOngoingNotificationPresent(context: Context): Boolean = try {
        context.getSystemService(NotificationManager::class.java).activeNotifications.any { it.id == ONGOING_ID }
    } catch (error: RuntimeException) {
        Log.w("JoyManga", "检查下载通知失败", error)
        true
    }

    private fun postNotification(context: Context, id: Int, build: () -> Notification) {
        try {
            context.getSystemService(NotificationManager::class.java).notify(id, build())
        } catch (error: RuntimeException) {
            Log.w("JoyManga", "发送下载通知失败", error)
        }
    }

    fun idleNotification(context: Context): Notification = notificationBuilder(context)
        .setSmallIcon(android.R.drawable.stat_sys_download)
        .setContentTitle("下载已停止")
        .setOngoing(true)
        .build()

    @Suppress("DEPRECATION")
    fun ongoingNotification(context: Context, progress: DownloadProgress, canCancel: Boolean): Notification {
        val (active, speed, current, total) = progress
        val builder = notificationBuilder(context)
            .setSmallIcon(android.R.drawable.stat_sys_download)
            .setContentTitle("正在下载 $active 个章节")
            .setContentText(speed.ifBlank { "点击查看下载与传输" })
            .setOngoing(true)
        if (canCancel) {
            builder.addAction(
                0,
                "取消当前",
                PendingIntent.getService(
                    context,
                    1,
                    Intent(context, DownloadService::class.java).setAction(ACTION_CANCEL),
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                ),
            )
        }
        if (total > 0) {
            val percent = (current.toLong() * 100 / total).coerceIn(0, 100).toInt()
            builder.setProgress(100, percent, false).setSubText("$current / $total 页")
        } else {
            builder.setProgress(0, 0, true)
        }
        return builder.build()
    }

    @Suppress("DEPRECATION")
    private fun notificationBuilder(context: Context): Notification.Builder {
        val builder = if (Build.VERSION.SDK_INT >= 26) {
            if (!channelCreated) {
                context.getSystemService(NotificationManager::class.java).createNotificationChannel(
                    NotificationChannel(CHANNEL, "漫画下载", NotificationManager.IMPORTANCE_LOW),
                )
                channelCreated = true
            }
            Notification.Builder(context, CHANNEL)
        } else {
            Notification.Builder(context)
        }
        val open = Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP)
        return builder.setOnlyAlertOnce(true).setContentIntent(
            PendingIntent.getActivity(context, 0, open, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE),
        )
    }

    private fun currentVersionName(): String = BuildConfig.VERSION_NAME

    private fun requestPermissionIfNeeded(activity: MainActivity) {
        if (Build.VERSION.SDK_INT < 33 ||
            activity.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED
        ) return
        val version = currentVersionName()
        val prefs = activity.getSharedPreferences("joymanga_permissions", Context.MODE_PRIVATE)
        if (prefs.getString("notifications_prompted_version", null) == version) return
        activity.requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), REQUEST_NOTIFICATION_PERMISSION)
    }

    fun onRequestPermissionsResult(activity: MainActivity, requestCode: Int, grantResults: IntArray) {
        if (requestCode != REQUEST_NOTIFICATION_PERMISSION || grantResults.isEmpty()) return
        val prefs = activity.getSharedPreferences("joymanga_permissions", Context.MODE_PRIVATE)
        prefs.edit().putString("notifications_prompted_version", currentVersionName()).apply()
        if (grantResults[0] == PackageManager.PERMISSION_GRANTED && progress != null) {
            refresh(activity.applicationContext)
        }
    }
}
