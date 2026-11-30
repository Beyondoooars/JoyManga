package com.joymanga.app

/** Activity callbacks and consumers run on the main thread. */
internal class ActivityLifecycleState<T : Any> {
    enum class DownloadOwner { ACTIVITY, RECREATING, NONE }

    private val liveActivities = mutableListOf<T>()
    val hasLiveActivities: Boolean get() = liveActivities.isNotEmpty()
    var current: T? = null
        private set
    var foreground = false
        private set

    fun created(activity: T) {
        liveActivities.add(activity)
        current = activity
        foreground = false
    }

    fun started(activity: T): Boolean {
        if (current !== activity && foreground) return false
        return resumed(activity)
    }

    fun resumed(activity: T): Boolean {
        if (liveActivities.none { it === activity }) return false
        current = activity
        foreground = true
        return true
    }

    fun stopped(activity: T) {
        if (current === activity) foreground = false
    }

    fun destroyed(activity: T): Boolean {
        liveActivities.removeAll { it === activity }
        if (current !== activity) return false
        current = null
        foreground = false
        return true
    }

    fun downloadOwner(changingConfigurations: Boolean): DownloadOwner = when {
        hasLiveActivities -> DownloadOwner.ACTIVITY
        changingConfigurations -> DownloadOwner.RECREATING
        else -> DownloadOwner.NONE
    }
}
