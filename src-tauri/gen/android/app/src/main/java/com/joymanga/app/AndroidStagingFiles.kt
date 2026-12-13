package com.joymanga.app

import android.content.Context
import android.net.Uri
import android.os.CancellationSignal
import android.util.Log
import android.provider.OpenableColumns
import java.io.Closeable
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.InterruptedIOException
import java.io.OutputStream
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

/** One request owns its provider calls, open stream and copy progress. */
internal class SafTransfer(
    val signal: CancellationSignal? = null,
    private val cancelProvider: (() -> Unit)? = signal?.let { it::cancel },
    private val onProgress: () -> Unit = {},
) {
    @Volatile private var cancelled = false
    private var providerStream: Closeable? = null
    private var lastProgress = System.nanoTime()

    fun cancel() {
        val stream = synchronized(this) {
            if (cancelled) return
            cancelled = true
            providerStream
        }
        // A stalled provider cancellation must not delay closing its pipe, or vice versa.
        cancelProvider?.let { cancel ->
            Thread({
                try { cancel() } catch (error: RuntimeException) { Log.w("JoyManga", "取消文件提供器请求失败", error) }
            }, "jm-saf-cancel").start()
        }
        if (stream != null) {
            Thread({
                try { stream.close() } catch (error: IOException) { Log.w("JoyManga", "关闭文件提供器流失败", error) }
            }, "jm-saf-close").start()
        }
    }

    fun checkActive() {
        if (cancelled || Thread.currentThread().isInterrupted) throw InterruptedIOException("文件操作已取消")
    }

    fun advanced() {
        checkActive()
        val now = System.nanoTime()
        if (now - lastProgress >= 2_000_000_000L) {
            lastProgress = now
            onProgress()
        }
    }

    fun <T : Closeable, R> useProviderStream(stream: T, action: (T) -> R): R = stream.use {
        synchronized(this) {
            checkActive()
            providerStream = stream
        }
        try { action(it) } finally { synchronized(this) { providerStream = null } }
    }

    fun copy(input: InputStream, output: OutputStream, beforeWrite: (Long) -> Unit = {}) {
        val buffer = ByteArray(64 * 1024)
        var total = 0L
        while (true) {
            checkActive()
            val count = input.read(buffer)
            checkActive()
            if (count < 0) break
            if (count == 0) continue
            total += count
            beforeWrite(total)
            output.write(buffer, 0, count)
            advanced()
        }
    }
}

internal class AndroidStagingFiles(
    private val context: Context,
    val transfer: SafTransfer = SafTransfer(),
) {
    // Large copies may outlive the cache directory under disk pressure.
    fun importRoot() = File(context.filesDir, "android-imports").apply { mkdirs() }
    fun openRoot() = File(context.filesDir, "android-opens").apply { mkdirs() }

    fun documentName(uri: Uri): String {
        transfer.checkActive()
        val fallback = uri.lastPathSegment?.takeIf { it.isNotBlank() } ?: "file"
        if (uri.scheme == "file") return fallback
        val queried = try {
            context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null, transfer.signal)?.use { cursor ->
                val nameIndex = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (nameIndex >= 0 && cursor.moveToFirst() && !cursor.isNull(nameIndex)) {
                    cursor.getString(nameIndex)?.takeIf { it.isNotBlank() }
                } else {
                    null
                }
            }
        } catch (error: Exception) {
            transfer.checkActive()
            Log.w("JoyManga", "查询文件显示名称失败，使用回退名称", error)
            null
        }
        return queried ?: fallback
    }

    private fun queryDocumentSize(uri: Uri): Long? = try {
        context.contentResolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null, transfer.signal)?.use { cursor ->
            val sizeIndex = cursor.getColumnIndex(OpenableColumns.SIZE)
            if (sizeIndex >= 0 && cursor.moveToFirst() && !cursor.isNull(sizeIndex)) {
                cursor.getLong(sizeIndex).takeIf { size -> size >= 0L }
            } else {
                null
            }
        }
    } catch (_: Exception) {
        null
    }

    fun copyUri(uri: Uri, target: File, limit: Long, knownSize: Long? = null) {
        transfer.checkActive()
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
            val descriptor = context.contentResolver.openAssetFileDescriptor(uri, "r", transfer.signal)
                ?: throw IOException("文件提供器无法读取所选文件")
            descriptor.use {
                transfer.useProviderStream(it.createInputStream()) { input ->
                    FileOutputStream(part).use { output ->
                        var lastSpaceCheck = 0L
                        transfer.copy(input, output) { total ->
                            require(total <= limit) { "所选文件超过大小上限" }
                            if (total - lastSpaceCheck >= SPACE_RECHECK_INTERVAL_BYTES) {
                                lastSpaceCheck = total
                                require(parent.usableSpace >= STAGING_RESERVE_BYTES) { "设备可用存储空间不足，已中止导入" }
                            }
                        }
                        output.fd.sync()
                    }
                }
            }
            transfer.checkActive()
            require(part.renameTo(target)) { "无法提交导入临时文件" }
        } finally { part.delete() }
    }

    companion object {
        private const val STAGING_RESERVE_BYTES = 64L * 1024 * 1024L
        private const val SPACE_RECHECK_INTERVAL_BYTES = 4L * 1024 * 1024L
    }
}
