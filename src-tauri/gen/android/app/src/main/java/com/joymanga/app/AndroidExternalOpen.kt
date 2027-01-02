package com.joymanga.app

import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Bundle
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.util.Log
import android.webkit.WebView
import android.widget.Toast
import org.json.JSONObject
import java.io.File
import java.util.UUID
import java.util.concurrent.Executors

/** Copies use application storage and can finish while the Activity and WebView are replaced. */
internal object AndroidExternalOpen {
    private const val STATE_PROCESS = "joymanga.external-open.process"
    private const val STATE_URIS = "joymanga.external-open.uris"
    private const val STATE_IDS = "joymanga.external-open.ids"
    private const val STATE_RESTORE_UNTIL = "joymanga.external-open.restore-until"
    private const val STALL_TIMEOUT_MS = 5 * 60 * 1000L
    private val processId = UUID.randomUUID().toString()
    private val savedRequests = mutableMapOf<String, Long>()
    private val handler = Handler(Looper.getMainLooper())
    private val worker = Executors.newSingleThreadExecutor()
    private val queue = ExternalOpenQueue<Uri, Result<File>, WebView>()

    fun onCreate(context: Context, intent: Intent?, savedState: Bundle?) {
        val savedProcessId = savedState?.getString(STATE_PROCESS)
        if (savedState == null) {
            onNewIntent(context, intent)
            worker.execute {
                try {
                    completions(context).read(System.currentTimeMillis(), ::logCleanupFailure)
                } catch (error: Exception) {
                    Log.w("JoyManga", "回收外部打开完成记录失败", error)
                }
            }
        } else if (savedProcessId != null && savedProcessId != processId) {
            restore(context, savedState)
        }
    }

    fun onSaveInstanceState(outState: Bundle) {
        outState.putString(STATE_PROCESS, processId)
        val requests = queue.pendingRequests()
        val restoreUntil = System.currentTimeMillis() + ExternalOpenCompletions.RESTORE_WINDOW_MS
        outState.putLong(STATE_RESTORE_UNTIL, restoreUntil)
        for (request in requests) {
            savedRequests[request.id] = maxOf(savedRequests[request.id] ?: 0, restoreUntil)
        }
        outState.putStringArrayList(STATE_URIS, ArrayList(requests.map { it.source.toString() }))
        outState.putStringArrayList(STATE_IDS, ArrayList(requests.map { it.id }))
    }

    private fun restore(context: Context, savedState: Bundle) {
        val now = System.currentTimeMillis()
        val completed = try {
            completions(context).read(now, ::logCleanupFailure)
        } catch (error: Exception) {
            Log.w("JoyManga", "读取外部打开完成记录失败", error)
            showError(context, "无法核对之前的打开记录，请从文件管理器重新打开")
            return
        }
        val restoreUntil = savedState.getLong(STATE_RESTORE_UNTIL)
        val ids = savedState.getStringArrayList(STATE_IDS).orEmpty()
        val stagingRoot = AndroidStagingFiles(context).openRoot()
        var skipped = false
        for ((index, source) in savedState.getStringArrayList(STATE_URIS).orEmpty().withIndex()) {
            val id = ids.getOrNull(index)?.takeIf(::isStagingId)
            if (id == null) {
                skipped = true
                continue
            }
            if (id in completed) continue
            val uri = Uri.parse(source)
            if (uri.scheme != ContentResolver.SCHEME_CONTENT) continue
            // Older bundles lack a save time. A recent committed copy is their only proof of pending work.
            val deadline = if (restoreUntil != 0L) restoreUntil else {
                val staged = reusableExternalCopy(File(stagingRoot, id))
                staged?.lastModified()?.plus(ExternalOpenCompletions.RESTORE_WINDOW_MS) ?: 0L
            }
            if (!ExternalOpenCompletions.canRestore(id, deadline, now, completed)) {
                skipped = true
                continue
            }
            savedRequests[id] = maxOf(savedRequests[id] ?: 0, deadline)
            enqueue(uri, id)
        }
        if (skipped) showError(context, "之前的打开请求已失效，请从文件管理器重新打开")
        pump(context)
    }

    private fun completions(context: Context) = ExternalOpenCompletions(File(context.filesDir, "android-open-completed"))

    private fun logCleanupFailure(file: File) {
        Log.w("JoyManga", "无法回收外部打开完成记录 ${file.name}")
    }

    fun onNewIntent(context: Context, intent: Intent?) {
        if (intent?.action != Intent.ACTION_VIEW) return
        val uri = intent.data ?: return
        if (intent.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION == 0 || !canReadExternalContent(context, uri)) {
            showError(context, "需要文件管理器授予 CBZ 文件的读取权限")
            return
        }
        enqueue(uri)
        pump(context)
    }

    fun attach(webView: WebView) = queue.attach(webView)

    fun detach(webView: WebView) = queue.detach(webView)

    fun ready(context: Context, webView: WebView, pageId: String?) {
        queue.markReady(webView, pageId)
        pump(context)
    }

    fun acknowledgeDiscard(context: Context, webView: WebView, id: String): Boolean {
        var stagingReleased = false
        val consumed = queue.acknowledgeDiscard(webView, id) { request ->
            val deadline = savedRequests[request.id]
            if (deadline != null) {
                val stagingDir = File(AndroidStagingFiles(context).openRoot(), request.id)
                stagingReleased = recordDiscardCompletionWithRetry(
                    record = { completions(context).record(request.id, deadline, System.currentTimeMillis()) },
                    releaseStagingSync = { deleteStaging(request.id, stagingDir) },
                    onRetryFailure = { error ->
                        Log.w("JoyManga", "保存外部打开完成记录失败", error)
                        showError(context, "无法保存打开记录，已清理暂存文件并继续后续请求")
                    },
                )
            }
            savedRequests.remove(request.id)
            true
        } ?: return false
        if (!stagingReleased) {
            releaseStaging(consumed.request.id, consumed.payload.getOrNull()?.parentFile)
        }
        pump(context)
        return true
    }

    private fun enqueue(uri: Uri, id: String = UUID.randomUUID().toString()) {
        if (queue.enqueue(ExternalOpenQueue.Request(id, uri))) StagingDirectories.markActive(id)
    }

    private fun canReadExternalContent(context: Context, uri: Uri): Boolean {
        if (uri.scheme != ContentResolver.SCHEME_CONTENT) return false
        val rawAuthority = uri.authority
        val authority = rawAuthority?.substringAfterLast('@')?.trim()?.takeIf { it.isNotEmpty() } ?: return false
        return try {
            val uid = Process.myUid()
            val provider = context.packageManager.resolveContentProvider(authority, 0)
            val granted =
                context.checkUriPermission(uri, Process.myPid(), uid, Intent.FLAG_GRANT_READ_URI_PERMISSION) ==
                    PackageManager.PERMISSION_GRANTED
            isExternalProviderAllowed(
                authority = rawAuthority,
                ownPackageName = context.packageName,
                ownUid = uid,
                resolvedProviderPackageName = provider?.packageName,
                resolvedProviderUid = provider?.applicationInfo?.uid,
                uriReadPermissionGranted = granted,
            )
        } catch (_: RuntimeException) {
            false
        }
    }

    // Only the head is staged and delivered. The main thread owns the queue and delivery callbacks.
    private fun pump(context: Context) {
        queue.beginCopy()?.let { request ->
            worker.execute {
                val result = stage(context, request)
                handler.post {
                    queue.finishCopy(request, result)
                    pump(context)
                }
            }
            return
        }

        val attempt = queue.beginDelivery() ?: return
        if (!isCurrentReceiver(attempt.receiver)) {
            queue.detach(attempt.receiver)
            return
        }
        val file = attempt.payload.getOrElse { error ->
            reject(context, attempt, error.message ?: "未知错误")
            return
        }
        val id = escapeJsonForJs(JSONObject.quote(attempt.id))
        val path = escapeJsonForJs(JSONObject.quote(file.absolutePath))
        val page = attempt.pageId?.let { escapeJsonForJs(JSONObject.quote(it)) } ?: "null"
        try {
            attempt.receiver.evaluateJavascript(
                "!window.dispatchEvent(new CustomEvent('jm-open-file',{cancelable:true,detail:{id:$id,path:$path,pageId:$page}}))",
            ) { result ->
                queue.confirmDelivery(attempt, accepted = result == "true")
            }
        } catch (error: RuntimeException) {
            Log.w("JoyManga", "向 WebView 推送外部文件失败", error)
            queue.confirmDelivery(attempt, accepted = false)
        }
    }

    private fun reject(
        context: Context,
        attempt: ExternalOpenQueue.Delivery<Uri, Result<File>, WebView>,
        message: String,
    ) {
        if (!isCurrentReceiver(attempt.receiver)) return
        if (!queue.rejectDelivery(attempt)) return
        savedRequests.remove(attempt.request.id)
        attempt.payload.getOrNull()?.let { releaseStaging(attempt.request.id, it.parentFile) }
        showError(context, message)
        pump(context)
    }

    private fun isCurrentReceiver(view: WebView): Boolean {
        val activity = mainActivityState.current ?: return false
        return activity.webView === view && !activity.isFinishing && !activity.isDestroyed
    }

    private fun showError(context: Context, message: String) {
        Toast.makeText(context, "打开文件失败：$message", Toast.LENGTH_LONG).show()
    }

    private fun releaseStaging(id: String, directory: File?) {
        worker.execute { deleteStaging(id, directory) }
    }

    private fun deleteStaging(id: String, directory: File?) {
        try {
            if (directory?.deleteRecursively() == false) Log.w("JoyManga", "无法删除外部文件暂存目录")
        } catch (error: Exception) {
            Log.w("JoyManga", "清理外部文件暂存目录失败", error)
        } finally {
            StagingDirectories.unmarkActive(id)
        }
    }

    private fun stage(context: Context, request: ExternalOpenQueue.Request<Uri>): Result<File> {
        val signal = CancellationSignal()
        lateinit var transfer: SafTransfer
        val timeout = Runnable { transfer.cancel() }
        val renewTimeout = {
            handler.removeCallbacks(timeout)
            handler.postDelayed(timeout, STALL_TIMEOUT_MS)
            Unit
        }
        transfer = SafTransfer(signal) { renewTimeout() }
        renewTimeout()
        val files = AndroidStagingFiles(context, transfer)
        var staging: File? = null
        return try {
            staging = File(files.openRoot(), request.id)
            reusableExternalCopy(staging)?.let { return Result.success(it) }
            require(canReadExternalContent(context, request.source)) { "文件读取授权已失效，请从文件管理器重新打开" }
            val name = safeFileName(files.documentName(request.source))
            require(name.endsWith(".cbz", ignoreCase = true)) { "只支持打开 CBZ 文件" }
            require(!staging.exists() || staging.deleteRecursively()) { "无法清理未完成的外部文件暂存目录" }
            require(staging.mkdirs()) { "无法创建外部文件暂存目录" }
            val target = File(staging, name)
            files.copyUri(request.source, target, 2L * 1024 * 1024 * 1024)
            Result.success(target)
        } catch (error: Exception) {
            deleteStaging(request.id, staging)
            Result.failure(error)
        } finally {
            handler.removeCallbacks(timeout)
        }
    }
}

internal fun reusableExternalCopy(directory: File): File? =
    directory.listFiles()?.singleOrNull { it.isFile && it.extension.equals("cbz", ignoreCase = true) }

internal fun isExternalProviderAllowed(
    authority: String?,
    ownPackageName: String,
    ownUid: Int,
    resolvedProviderPackageName: String?,
    resolvedProviderUid: Int?,
    uriReadPermissionGranted: Boolean,
): Boolean {
    val cleanAuthority = authority?.substringAfterLast('@')?.trim().orEmpty()
    if (cleanAuthority.isEmpty()) return false
    // 拦截指向本应用自身 Provider 的混淆代理人请求；跨用户空间（工作资料 / 私密空间 / 应用分身）下
    // 源空间的文件管理器未安装在当前空间时 resolveContentProvider 会返回 null，此时本应用自身包必定可解析，
    // null 足以排除自身 Provider，应交由内核级 checkUriPermission 裁决。
    if (cleanAuthority.equals(ownPackageName, ignoreCase = true) ||
        cleanAuthority.startsWith("$ownPackageName.", ignoreCase = true)
    ) {
        return false
    }
    if (resolvedProviderPackageName != null && resolvedProviderPackageName == ownPackageName) {
        return false
    }
    if (resolvedProviderUid != null && resolvedProviderUid == ownUid) {
        return false
    }
    return uriReadPermissionGranted
}

private fun isStagingId(id: String): Boolean = try {
    UUID.fromString(id).toString() == id
} catch (_: IllegalArgumentException) {
    false
}

internal fun recordDiscardCompletionWithRetry(
    record: () -> Unit,
    releaseStagingSync: () -> Unit,
    onRetryFailure: (Exception) -> Unit,
): Boolean {
    try {
        record()
        return false
    } catch (_: Exception) {
        releaseStagingSync()
        try {
            record()
        } catch (retryError: Exception) {
            onRetryFailure(retryError)
        }
        return true
    }
}
