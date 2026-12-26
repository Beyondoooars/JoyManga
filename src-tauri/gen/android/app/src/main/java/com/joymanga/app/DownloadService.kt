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

    private fun releaseResources() {
        AndroidDownloadNotifications.onServiceStopped(this)
        handler.removeCallbacks(renew)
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
        // onStop keeps the current Activity so a background WebView can still handle cancellation.
        val activity = mainActivityState.current
        val view = activity?.webView
        if (view == null || activity.isDestroyed || activity.isFinishing) {
            reportCancelUnavailable()
            return
        }
        try {
            view.evaluateJavascript(
                "!window.dispatchEvent(new Event('jm-download-cancel', {cancelable:true}))",
            ) { accepted ->
                if (accepted != "true" && AndroidDownloadNotifications.progress != null) {
                    showCancelMessage("未收到取消确认，若仍在下载请稍后再试")
                }
            }
        } catch (error: RuntimeException) {
            Log.w("JoyManga", "向 WebView 转发下载取消失败", error)
            reportCancelUnavailable()
        }
    }

    private fun reportCancelUnavailable() {
        showCancelMessage("下载界面尚未就绪，取消未提交，请稍后再试")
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
        // The Rust queue persists its checkpoint. Cancel pending refreshes and release the wake lock.
        val wasForeground = foregroundStarted
        AndroidDownloadNotifications.clear(this)
        if (!wasForeground) stopDownload()
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        releaseResources()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?) = null
}
