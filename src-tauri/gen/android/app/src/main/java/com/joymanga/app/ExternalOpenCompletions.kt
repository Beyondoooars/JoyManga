package com.joymanga.app

import java.io.File
import java.io.IOException

/** Empty private files record completion for as long as a saved request can be restored. */
internal class ExternalOpenCompletions(private val directory: File) {
    fun record(id: String, savedRestoreUntil: Long, now: Long) {
        if (!directory.isDirectory && !directory.mkdirs()) throw IOException("无法创建外部打开完成记录目录")
        // A restored bundle can be older than another copy saved before this completion.
        val restoreUntil = maxOf(savedRestoreUntil, now + RESTORE_WINDOW_MS)
        val marker = File(directory, "$id.$restoreUntil")
        if (!marker.createNewFile() && !marker.isFile) throw IOException("无法写入外部打开完成记录")
    }

    fun read(now: Long, onCleanupFailure: (File) -> Unit = {}): Set<String> {
        val files = directory.listFiles() ?: if (directory.exists()) {
            throw IOException("无法读取外部打开完成记录")
        } else {
            return emptySet()
        }
        return buildSet {
            for (file in files) {
                val restoreUntil = file.name.substringAfterLast('.').toLongOrNull() ?: continue
                if (restoreUntil > now) add(file.name.substringBeforeLast('.'))
                else if (!file.delete() && file.exists()) onCleanupFailure(file)
            }
        }
    }

    companion object {
        // Keep instance-state recovery and completion markers bounded by the same seven-day window.
        const val RESTORE_WINDOW_MS = 7 * 24 * 60 * 60 * 1000L

        fun canRestore(id: String, restoreUntil: Long, now: Long, completed: Set<String>): Boolean =
            restoreUntil in (now + 1)..(now + RESTORE_WINDOW_MS) && id !in completed
    }
}
