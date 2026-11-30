package com.joymanga.app

import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.InterruptedIOException
import java.util.UUID

/** Tracks reserved staging directories across worker threads and Activity replacements. */
internal object StagingDirectories {
    private val active = HashSet<String>()

    fun markActive(id: String) {
        synchronized(active) { active.add(id) }
    }

    fun unmarkActive(id: String) {
        synchronized(active) { active.remove(id) }
    }

    fun isActive(id: String): Boolean = synchronized(active) { id in active }
}

internal class AndroidStagingFiles(
    private val context: Context,
    private val cancelled: () -> Boolean = { false },
) {
    // Large copies may outlive the cache directory under disk pressure.
    fun importRoot() = File(context.filesDir, "android-imports").apply { mkdirs() }
    fun openRoot() = File(context.filesDir, "android-opens").apply { mkdirs() }

    fun documentName(uri: Uri): String {
        val fallback = uri.lastPathSegment ?: "file"
        if (uri.scheme == "file") return fallback
        return context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
            if (it.moveToFirst()) it.getString(0) else null
        } ?: fallback
    }

    fun checkCopyActive() {
        if (cancelled() || Thread.currentThread().isInterrupted) throw InterruptedIOException("导入已取消")
    }

    private fun queryDocumentSize(uri: Uri): Long? = try {
        context.contentResolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)?.use {
            if (it.moveToFirst() && !it.isNull(0)) it.getLong(0).takeIf { size -> size >= 0L } else null
        }
    } catch (_: Exception) {
        null
    }

    fun copyUri(uri: Uri, target: File, limit: Long, knownSize: Long? = null) {
        checkCopyActive()
        val parent = target.parentFile ?: throw IOException("暂存路径无效")
        val declaredSize = knownSize?.takeIf { it >= 0L } ?: queryDocumentSize(uri)
        val freeSpace = parent.usableSpace
        if (declaredSize != null) {
            require(declaredSize <= limit) { "所选文件超过大小上限" }
            require(freeSpace >= declaredSize + STAGING_RESERVE_BYTES) { "设备可用存储空间不足，请清理空间后重试" }
        } else {
            require(freeSpace >= STAGING_RESERVE_BYTES) { "设备可用存储空间不足，请清理空间后重试" }
        }
        val part = File(parent, ".part-" + UUID.randomUUID())
        try {
            context.contentResolver.openInputStream(uri).use { input ->
                require(input != null) { "文件提供器无法读取所选文件" }
                FileOutputStream(part).use { output ->
                    val buffer = ByteArray(64 * 1024)
                    var total = 0L
                    var lastSpaceCheck = 0L
                    while (true) {
                        checkCopyActive()
                        val count = input.read(buffer)
                        if (count < 0) break
                        total += count
                        require(total <= limit) { "所选文件超过大小上限" }
                        if (total - lastSpaceCheck >= SPACE_RECHECK_INTERVAL_BYTES) {
                            lastSpaceCheck = total
                            require(parent.usableSpace >= STAGING_RESERVE_BYTES) { "设备可用存储空间不足，已中止导入" }
                        }
                        output.write(buffer, 0, count)
                    }
                    output.fd.sync()
                }
            }
            require(part.renameTo(target)) { "无法提交导入临时文件" }
        } finally { part.delete() }
    }

    companion object {
        private const val STAGING_RESERVE_BYTES = 64L * 1024 * 1024L
        private const val SPACE_RECHECK_INTERVAL_BYTES = 4L * 1024 * 1024L
    }
}
