package com.joymanga.app

internal data class DownloadProgress(
    val active: Int,
    val speed: String,
    val current: Int,
    val total: Int,
)

internal class DownloadStatusState {
    enum class Change { UNCHANGED, STARTED, PROGRESS, STOPPED, COMPLETED }
    enum class Presentation { WAIT, FOREGROUND_NOTIFICATION, START_SERVICE, FALLBACK_NOTIFICATION }

    private var reported = false
    var serviceStartPending = false
    var foregroundServiceSuppressed = false
    var progress: DownloadProgress? = null
        private set

    fun presentation(foreground: Boolean, serviceRunning: Boolean): Presentation = when {
        progress == null -> Presentation.WAIT
        serviceRunning -> Presentation.FOREGROUND_NOTIFICATION
        serviceStartPending -> Presentation.WAIT
        foregroundServiceSuppressed -> Presentation.FALLBACK_NOTIFICATION
        foreground -> Presentation.START_SERVICE
        else -> Presentation.FALLBACK_NOTIFICATION
    }

    fun needsOngoingNotification(isPresent: () -> Boolean): Boolean =
        progress != null && !serviceStartPending && !isPresent()

    fun update(active: Int, speed: String, current: Int, total: Int, notifyCompleted: Boolean): Change {
        val previous = progress
        val wasReported = reported
        reported = true
        progress = if (active > 0) {
            DownloadProgress(active, speed.take(80), current.coerceAtLeast(0), total.coerceAtLeast(0))
        } else {
            null
        }

        val change = when {
            progress == null && previous != null && notifyCompleted -> Change.COMPLETED
            progress == null && (previous != null || !wasReported) -> Change.STOPPED
            progress == previous -> Change.UNCHANGED
            previous == null -> Change.STARTED
            else -> Change.PROGRESS
        }
        if (change == Change.STARTED || change == Change.STOPPED || change == Change.COMPLETED) {
            foregroundServiceSuppressed = false
        }
        return change
    }

    /**
     * 后台 WebView 冻结或 Activity 被回收期间，按 Rust 真实在途章节数刷新通知，
     * 并清空切入后台前残留的旧速率与单章页码，避免通知栏长期卡在锁屏前的旧计数。
     */
    fun syncBackgroundActiveCount(active: Int): Boolean {
        val current = progress ?: return false
        if (active <= 0 || current.active == active) return false
        progress = DownloadProgress(active = active, speed = "", current = 0, total = 0)
        return true
    }

    fun reset() {
        progress = null
        reported = false
        foregroundServiceSuppressed = false
    }
}
