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

    fun reset() {
        progress = null
        reported = false
        foregroundServiceSuppressed = false
    }
}
