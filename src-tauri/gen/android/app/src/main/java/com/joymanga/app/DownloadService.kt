package com.joymanga.app

import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.util.Log
import android.widget.Toast

/** Runs the foreground service and owns its wake lock. Download state lives in AndroidDownloadNotifications. */
class DownloadService : Service() {
    private var wakeLock: PowerManager.WakeLock? = null
    private var foregroundStarted = false
    private var serviceNetworkTracker: AndroidNetworkTracker? = null
    private var cancelFallbackTimeout: Runnable? = null
    private var consecutiveIdleChecks = 0
    private val handler = Handler(Looper.getMainLooper())
    private val renew = object : Runnable {
        override fun run() {
            try {
                wakeLock?.acquire(15 * 60 * 1000L)
            } catch (error: RuntimeException) {
                Log.w("JoyManga", "续期下载 WakeLock 失败", error)
            }
            handler.postDelayed(this, 10 * 60 * 1000L)
        }
    }

    // 锁屏后台 WebView.onPause() 冻结 JS 或 MainActivity 被回收期间，由原生直接向 Rust 轮询在途活跃下载数，
    // 连续两次确认归零后主动收敛通知并释放 WakeLock，彻底杜绝后台挂死 6 小时耗电。
    private val backgroundWatchdog = object : Runnable {
        override fun run() {
            if (!foregroundStarted) return
            if (mainActivityState.current == null && serviceNetworkTracker == null) {
                serviceNetworkTracker = AndroidNetworkTracker(applicationContext) { mainActivityState.current?.webView }.also {
                    it.register()
                }
            } else if (mainActivityState.current != null && serviceNetworkTracker != null) {
                onActivityActive()
            }
            if (!mainActivityState.foreground) {
                val activeInRust = NativeRuntimeBridge.activeDownloadCount()
                if (activeInRust == 0) {
                    consecutiveIdleChecks += 1
                    if (consecutiveIdleChecks >= 2) {
                        consecutiveIdleChecks = 0
                        AndroidDownloadNotifications.finishFromBackground(
                            applicationContext, NativeRuntimeBridge.downloadBatchCompleted(),
                        )
                        return
                    }
                } else {
                    consecutiveIdleChecks = 0
                    if (activeInRust > 0) {
                        AndroidDownloadNotifications.syncActiveCountFromBackground(applicationContext, activeInRust)
                    }
                }
            } else {
                consecutiveIdleChecks = 0
            }
            handler.postDelayed(this, 3_000L)
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val cancel = intent?.action == AndroidDownloadNotifications.ACTION_CANCEL
        if (!cancel) AndroidDownloadNotifications.onStartCommandReceived()

        // The latest snapshot may have changed while the service start was queued.
        val progress = AndroidDownloadNotifications.progress
        if (cancel && !foregroundStarted && progress == null && !AndroidDownloadNotifications.isServiceStartPending) {
            stopDownload(startId)
            return START_NOT_STICKY
        }
        if (!foregroundStarted && !promote(progress)) {
            stopDownload(startId)
            AndroidDownloadNotifications.onForegroundServiceUnavailable(this)
            return START_NOT_STICKY
        }
        if (progress == null) {
            stopDownload(startId)
        } else if (cancel) {
            sendCancelToWeb()
        }
        return START_NOT_STICKY
    }

    private fun promote(progress: DownloadProgress?): Boolean = try {
        val notification = if (progress == null) {
            AndroidDownloadNotifications.idleNotification(this)
        } else {
            AndroidDownloadNotifications.ongoingNotification(this, progress, canCancel = true)
        }
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(AndroidDownloadNotifications.ONGOING_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        } else {
            startForeground(AndroidDownloadNotifications.ONGOING_ID, notification)
        }
        foregroundStarted = true
        if (progress != null) {
            AndroidDownloadNotifications.onServicePromoted(this)
            acquireWakeLock()
            consecutiveIdleChecks = 0
            handler.removeCallbacks(backgroundWatchdog)
            handler.postDelayed(backgroundWatchdog, 3_000L)
        }
        true
    } catch (error: RuntimeException) {
        Log.w("JoyManga", "启动下载前台服务失败", error)
        false
    }

    private fun acquireWakeLock() {
        if (wakeLock != null) return
        try {
            wakeLock = getSystemService(PowerManager::class.java).newWakeLock(
                PowerManager.PARTIAL_WAKE_LOCK, "$packageName:downloads",
            ).apply { setReferenceCounted(false) }
            renew.run()
        } catch (error: RuntimeException) {
            Log.w("JoyManga", "获取下载 WakeLock 失败", error)
        }
    }

    internal fun onActivityActive() {
        serviceNetworkTracker?.unregister()
        serviceNetworkTracker = null
    }

    private fun clearCancelFallbackTimeout() {
        cancelFallbackTimeout?.let { handler.removeCallbacks(it) }
        cancelFallbackTimeout = null
    }

    private fun releaseResources() {
        AndroidDownloadNotifications.onServiceStopped(this)
        handler.removeCallbacks(renew)
        handler.removeCallbacks(backgroundWatchdog)
        clearCancelFallbackTimeout()
        consecutiveIdleChecks = 0
        onActivityActive()
        val lock = wakeLock
        wakeLock = null
        try {
            if (lock?.isHeld == true) lock.release()
        } catch (error: RuntimeException) {
            Log.w("JoyManga", "释放下载 WakeLock 失败", error)
        }
        if (foregroundStarted) {
            foregroundStarted = false
            stopForeground(STOP_FOREGROUND_REMOVE)
        }
    }

    internal fun stopDownload(startId: Int? = null) {
        releaseResources()
        if (startId != null) stopSelf(startId) else stopSelf()
    }

    private fun sendCancelToWeb() {
        // 前台活跃时优先走当前 WebView 以便界面同步弹 Toast；锁屏/后台 WebView 处于 onPause 冻结态，
        // 或超时未回调时，直接经 JNI 通知 Rust 取消并立即同步通知栏状态。
        val activity = mainActivityState.current
        val view = activity?.webView
        if (!mainActivityState.foreground || view == null || activity.isDestroyed || activity.isFinishing) {
            fallbackCancelViaNative()
            return
        }
        clearCancelFallbackTimeout()
        var settled = false
        val timeout = Runnable {
            if (settled) return@Runnable
            settled = true
            cancelFallbackTimeout = null
            if (AndroidDownloadNotifications.progress != null) {
                fallbackCancelViaNative()
            }
        }
        cancelFallbackTimeout = timeout
        handler.postDelayed(timeout, 600L)
        try {
            view.evaluateJavascript(
                "!window.dispatchEvent(new Event('jm-download-cancel', {cancelable:true}))",
            ) { accepted ->
                if (settled) return@evaluateJavascript
                settled = true
                clearCancelFallbackTimeout()
                if (accepted != "true" && AndroidDownloadNotifications.progress != null) {
                    fallbackCancelViaNative()
                }
            }
        } catch (error: RuntimeException) {
            settled = true
            clearCancelFallbackTimeout()
            Log.w("JoyManga", "向 WebView 转发下载取消失败，尝试原生直连取消", error)
            fallbackCancelViaNative()
        }
    }

    private fun fallbackCancelViaNative() {
        val cancelled = NativeRuntimeBridge.cancelCurrentDownload()
        val remaining = NativeRuntimeBridge.activeDownloadCount()
        if (remaining == 0) {
            consecutiveIdleChecks = 0
            AndroidDownloadNotifications.finishFromBackground(
                applicationContext,
                NativeRuntimeBridge.downloadBatchCompleted(),
            )
        } else if (remaining > 0) {
            AndroidDownloadNotifications.syncActiveCountFromBackground(applicationContext, remaining)
        }
        if (cancelled) {
            showCancelMessage("已取消当前下载任务")
        } else if (remaining != 0) {
            showCancelMessage("未收到取消确认，若仍在下载请稍后再试")
        }
    }

    private fun showCancelMessage(message: String) {
        Toast.makeText(this, message, Toast.LENGTH_LONG).show()
    }

    override fun onTimeout(startId: Int) = handleTimeout()

    override fun onTimeout(startId: Int, fgsType: Int) = handleTimeout()

    private fun handleTimeout() {
        Log.w("JoyManga", "下载前台服务达到系统时长限制，安全释放并停止")
        // ACTION_CANCEL 等后续命令可能已推进最新 startId，超时回调必须无条件停止服务，
        // 否则 stopSelf(startId) 返回 false 会触发 Android 15+ RemoteServiceException 崩溃。
        stopDownload()
        AndroidDownloadNotifications.onForegroundServiceUnavailable(this)
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        // The Rust queue persists its checkpoint. Cancel pending refreshes and release the wake lock;
        // 若 startForegroundService 仍在排队等待 onStartCommand，不能在 promote() 前提前 stopSelf()。
        val wasForeground = foregroundStarted
        val startPending = AndroidDownloadNotifications.isServiceStartPending
        AndroidDownloadNotifications.clear(this)
        if (!wasForeground && !startPending) stopDownload()
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        releaseResources()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?) = null
}
