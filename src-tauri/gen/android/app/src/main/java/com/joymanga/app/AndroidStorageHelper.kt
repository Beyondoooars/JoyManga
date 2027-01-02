package com.joymanga.app

import android.Manifest
import android.app.Activity
import android.content.ContentValues
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.CancellationSignal
import android.os.Environment
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.Settings
import android.util.Log
import android.webkit.WebView
import android.widget.Toast
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.util.UUID
import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException

internal class AndroidStorageHelper(
    private val activity: Activity,
    private val webViewProvider: () -> WebView?,
    private val isCurrentActivity: () -> Boolean,
) {
    private inner class Picker(val receiver: WebView, val id: String, val mode: String, val exportPath: String? = null) {
        var pageId: String? = null
        val transfer = SafTransfer(CancellationSignal()) { copyProgress(this) }
        var delivered = false
    }

    private val pickerRequests = SafPickerRequests<Picker>()
    private val importOwners = mutableMapOf<String, Picker>()
    private var readyWebView: WebView? = null
    private var readyPageId: String? = null
    private val worker = Executors.newSingleThreadExecutor()
    @Volatile private var destroyed = false
    private val stagingFiles = AndroidStagingFiles(activity)

    fun onCreate(intent: Intent?, savedState: Bundle?) {
        AndroidExternalOpen.onCreate(activity.applicationContext, intent, savedState)
        val isNewProcess = savedState == null || savedState.getString(STATE_PICKER_PROCESS) != pickerProcessId
        scheduleStartupCleanup(isNewProcess = isNewProcess, isColdStart = savedState == null)
        if (savedState != null) {
            pickerRequests.restoreNextCode(savedState.getInt(STATE_NEXT_PICKER_CODE))
            if (savedState.getBoolean(STATE_INTERRUPTED_PICKER) && isNewProcess) {
                showInterruptedPicker()
            }
        }
    }

    fun onSaveInstanceState(outState: Bundle) {
        AndroidExternalOpen.onSaveInstanceState(outState)
        outState.putString(STATE_PICKER_PROCESS, pickerProcessId)
        outState.putInt(STATE_NEXT_PICKER_CODE, pickerRequests.nextCode)
        outState.putBoolean(STATE_INTERRUPTED_PICKER, pickerRequests.current != null || importOwners.isNotEmpty())
    }

    fun onWebViewCreated(webView: WebView) {
        if (readyWebView !== webView) {
            readyWebView = null
            readyPageId = null
        }
        val obsoleteImports = importOwners.filterValues { it.receiver !== webView }.keys
        val pickerInterrupted = pickerRequests.current?.receiver?.let { it !== webView } == true
        if (pickerInterrupted) pickerRequests.clear()
        obsoleteImports.forEach(::retireImport)
        if (pickerInterrupted || obsoleteImports.isNotEmpty()) showInterruptedPicker()
        onActivityCurrent()
    }

    fun onActivityLostCurrent() {
        webViewProvider()?.let(AndroidExternalOpen::detach)
    }

    fun onActivityCurrent() {
        val view = webViewProvider() ?: return
        if (!isCurrentView(view)) return
        if (AndroidExternalOpen.attach(view) && readyWebView === view) {
            AndroidExternalOpen.ready(activity.applicationContext, view, readyPageId)
        }
    }

    fun handleViewIntent(intent: Intent) = AndroidExternalOpen.onNewIntent(activity.applicationContext, intent)

    fun destroy() {
        destroyed = true
        onActivityLostCurrent()
        readyWebView = null
        readyPageId = null
        val interrupted = pickerRequests.current != null || importOwners.isNotEmpty()
        pickerRequests.clear()
        importOwners.keys.toList().forEach(::retireImport)
        if (interrupted && !activity.isFinishing) showInterruptedPicker()
        // Let the queued staging deletions finish. Copies observe destroyed and stop at the next check.
        worker.shutdown()
    }

    private fun submitStorageTask(task: () -> Unit): Boolean {
        if (destroyed || activity.isFinishing) return false
        return try {
            worker.execute { if (!destroyed) task() }
            true
        } catch (_: RejectedExecutionException) {
            false
        }
    }

    private fun scheduleStartupCleanup(isNewProcess: Boolean, isColdStart: Boolean) {
        if (!isNewProcess) return
        submitStorageTask {
            val cutoff = System.currentTimeMillis() - 10 * 60 * 1000L
            // 新进程中上一进程遗留的非活跃导入暂存已无拷贝线程持有，无条件立即释放空间；
            // 外部打开暂存在全新冷启动（savedState == null，待恢复项已在 AndroidExternalOpen.onCreate 中 markActive）
            // 或超过 10 分钟且不在活跃集合内时立即清理。
            try {
                stagingFiles.importRoot().listFiles()
                    ?.filter { !StagingDirectories.isActive(it.name) }
                    ?.forEach { it.deleteRecursively() }
            } catch (_: Exception) {}
            try {
                stagingFiles.openRoot().listFiles()
                    ?.filter {
                        !StagingDirectories.isActive(it.name) &&
                            (isColdStart || it.lastModified() < cutoff)
                    }
                    ?.forEach { it.deleteRecursively() }
            } catch (_: Exception) {}
            try { File(activity.cacheDir, "android-imports").deleteRecursively() } catch (_: Exception) {}
            // 清理旧版本应用内更新器留下的缓存安装包、偏好配置与通知渠道
            try { File(activity.cacheDir, "updates").deleteRecursively() } catch (_: Exception) {}
            try { activity.deleteSharedPreferences("joymanga_updates") } catch (_: Exception) {}
            if (Build.VERSION.SDK_INT >= 26) {
                try {
                    activity.getSystemService(android.app.NotificationManager::class.java)
                        ?.deleteNotificationChannel("joymanga_updates")
                } catch (_: Exception) {}
            }
        }
    }

    fun inactiveStagingBytes(): Long {
        fun sumFileBytes(target: File): Long =
            if (!target.exists()) 0L
            else if (target.isFile) target.length()
            else target.listFiles()?.sumOf(::sumFileBytes) ?: 0L

        var total = 0L
        for (root in listOf(stagingFiles.importRoot(), stagingFiles.openRoot())) {
            val children = try { root.listFiles() } catch (_: Exception) { null } ?: continue
            for (child in children) {
                if (!StagingDirectories.isActive(child.name)) {
                    total += sumFileBytes(child)
                }
            }
        }
        return total
    }

    fun clearInactiveStagingSync() {
        for (root in listOf(stagingFiles.importRoot(), stagingFiles.openRoot())) {
            try {
                root.listFiles()
                    ?.filter { !StagingDirectories.isActive(it.name) }
                    ?.forEach { it.deleteRecursively() }
            } catch (_: Exception) {}
        }
        try { File(activity.cacheDir, "android-imports").deleteRecursively() } catch (_: Exception) {}
    }

    fun libraryPath(): String = libraryRoot().absolutePath

    fun downloadsPath(): String = publicLibraryRoot().absolutePath

    fun hasAllFilesAccess(): Boolean =
        when {
            // isExternalStorageManager 是 API 30 新增，API 29 调用会抛 NoSuchMethodError
            Build.VERSION.SDK_INT >= 30 -> Environment.isExternalStorageManager()
            Build.VERSION.SDK_INT < 29 ->
                activity.checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED
            // Android 10 既没有 MANAGE_EXTERNAL_STORAGE，WRITE_EXTERNAL_STORAGE 又被 maxSdkVersion=28 屏蔽
            else -> false
        }

    fun supportsPublicStorage(): Boolean =
        Build.VERSION.SDK_INT >= 30 || Build.VERSION.SDK_INT < 29

    fun requestAllFilesAccess() {
        activity.runOnUiThread {
            when {
                Build.VERSION.SDK_INT >= 30 -> {
                    try {
                        activity.startActivity(
                            Intent(
                                Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                                Uri.parse("package:${activity.packageName}"),
                            ),
                        )
                    } catch (_: Exception) {
                        try {
                            activity.startActivity(Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION))
                        } catch (_: Exception) {}
                    }
                }
                Build.VERSION.SDK_INT < 29 ->
                    activity.requestPermissions(arrayOf(Manifest.permission.WRITE_EXTERNAL_STORAGE), REQUEST_STORAGE_PERMISSION)
                // API 29：没有任何可授予的公共存储权限，前端已隐藏该选项
            }
        }
    }

    fun canWritePublicDownloads(): Boolean = try {
        val dir = publicLibraryRoot()
        if (!dir.exists() && !dir.mkdirs()) {
            false
        } else {
            val probe = File(dir, ".write_test_${UUID.randomUUID()}")
            try {
                probe.writeText("test")
                true
            } finally {
                probe.delete()
            }
        }
    } catch (_: Exception) {
        false
    }

    fun notifyOpenFileReady(webView: WebView, pageId: String? = null) {
        if (pageId != null && !validId(pageId)) return
        activity.runOnUiThread {
            if (destroyed || activity.isFinishing || webViewProvider() !== webView) return@runOnUiThread
            if (readyWebView === webView && readyPageId != pageId) {
                val replaced = importOwners.filterValues { it.receiver === webView }.keys.toList()
                if (pickerRequests.current?.receiver === webView) pickerRequests.clear()
                replaced.forEach(::retireImport)
                if (replaced.isNotEmpty()) showInterruptedPicker()
            }
            readyWebView = webView
            readyPageId = pageId
            if (isCurrentActivity()) AndroidExternalOpen.ready(activity.applicationContext, webView, pageId)
        }
    }

    private fun isCurrentView(webView: WebView) =
        !destroyed && !activity.isFinishing && webViewProvider() === webView && isCurrentActivity()

    fun pickDocuments(webView: WebView, id: String, mode: String) {
        if (!validId(id)) return
        val picker = Picker(webView, id, mode)
        if (mode !in listOf("cbz", "backup", "directory")) {
            result(picker, error = "文件选择模式无效")
            return
        }
        activity.runOnUiThread { beginPicker(picker) }
    }

    fun discardImports(webView: WebView, id: String) {
        if (!validId(id)) return
        activity.runOnUiThread {
            if (isCurrentView(webView) &&
                AndroidExternalOpen.acknowledgeDiscard(activity.applicationContext, webView, id)
            ) return@runOnUiThread
            if (pickerRequests.current?.let { it.id == id && it.receiver === webView } == true) pickerRequests.clear()
            if (importOwners[id]?.receiver === webView) retireImport(id, acknowledged = true)
        }
    }

    fun exportDocuments(webView: WebView, id: String, path: String) {
        if (!validId(id)) return
        val picker = Picker(webView, id, "export-directory", path)
        activity.runOnUiThread {
            if (!isCurrentView(webView)) return@runOnUiThread
            if (Build.VERSION.SDK_INT >= 29) {
                if (importOwners.putIfAbsent(id, picker) != null) return@runOnUiThread
                picker.pageId = readyPageId
                copyProgress(picker)
                if (!submitStorageTask {
                        try { result(picker, exported = publishDownloads(File(path), picker.transfer)) }
                        catch (error: Exception) { result(picker, error = error.message ?: "导出失败") }
                    }
                ) {
                    result(picker, error = "应用正在关闭，已取消导出")
                }
            } else {
                beginPicker(picker)
            }
        }
    }

    /** 运行时权限结果回传：API 29 以下的存储授权没有可见性变化事件，前端靠这个事件完成引导。 */
    fun onRequestPermissionsResult(requestCode: Int, grantResults: IntArray) {
        if (requestCode != REQUEST_STORAGE_PERMISSION) return
        val granted = grantResults.isNotEmpty() && grantResults.all { it == PackageManager.PERMISSION_GRANTED }
        activity.runOnUiThread {
            val view = webViewProvider() ?: return@runOnUiThread
            if (!isCurrentView(view)) return@runOnUiThread
            try {
                view.evaluateJavascript(
                    "window.dispatchEvent(new CustomEvent('jm-permission-result', {detail:{request:'storage',granted:$granted}}))",
                    null,
                )
            } catch (_: RuntimeException) {}
        }
    }

    fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        val picker = pickerRequests.take(requestCode) ?: return
        if (!isCurrentView(picker.receiver)) {
            retireImport(picker.id)
            showInterruptedPicker()
            return
        }
        if (resultCode != Activity.RESULT_OK || data == null) {
            result(picker, cancelled = true)
            return
        }
        val uris = buildList {
            data.clipData?.let { clip ->
                for (index in 0 until clip.itemCount) {
                    clip.getItemAt(index).uri?.let(::add)
                }
            }
            if (isEmpty()) data.data?.let(::add)
        }
        if (uris.isEmpty()) {
            result(picker, cancelled = true)
            return
        }
        val isStagingPicker = picker.mode != "export-directory"
        copyProgress(picker)
        val submitted = submitStorageTask {
            if (isStagingPicker) StagingDirectories.markActive(picker.id)
            try {
                picker.transfer.checkActive()
                if (picker.mode == "export-directory") {
                    val uri = uris.first()
                    val count = publishToTree(File(picker.exportPath!!), uri, picker.transfer)
                    result(picker, exported = count)
                    return@submitStorageTask
                }
                require(uris.size <= 100) { "单次最多选择 100 个文件" }
                val files = AndroidStagingFiles(activity, picker.transfer)
                val staging = File(files.importRoot(), picker.id).apply { mkdirs() }
                val paths = if (picker.mode == "directory") {
                    val source = uris.first()
                    val root = DocumentsContract.buildDocumentUriUsingTree(source, DocumentsContract.getTreeDocumentId(source))
                    val target = File(staging, safeFileName(files.documentName(root))).apply { mkdirs() }
                    val counter = intArrayOf(0)
                    copyTree(files, source, root, target, 0, counter)
                    listOf(target.absolutePath)
                } else uris.map { uri ->
                    val name = safeFileName(files.documentName(uri))
                    val expected = if (picker.mode == "backup") ".json" else ".cbz"
                    require(name.endsWith(expected, ignoreCase = true)) { "请选择 $expected 文件" }
                    val target = uniqueFile(staging, name)
                    files.copyUri(uri, target, if (picker.mode == "backup") 8 * 1024 * 1024L else 2 * 1024 * 1024 * 1024L)
                    target.absolutePath
                }
                result(picker, paths = paths)
            } catch (error: Exception) {
                if (isStagingPicker) deleteImport(picker.id)
                result(picker, error = error.message ?: "读取所选文件失败")
            }
        }
        if (!submitted) {
            result(picker, error = "应用正在关闭，已取消读取所选文件")
        }
    }

    private fun retireImport(id: String, acknowledged: Boolean = false) {
        val picker = importOwners.remove(id) ?: return
        if (!picker.delivered) picker.transfer.cancel()
        if (picker.mode == "export-directory") return
        // Keep delivered input for a Rust IPC that can outlive its original page.
        if (picker.delivered && !acknowledged) StagingDirectories.unmarkActive(id)
        else cleanupImport(id)
    }

    private fun copyProgress(picker: Picker) {
        activity.runOnUiThread {
            if (!isCurrentPickerPage(picker) || importOwners[picker.id] !== picker || picker.delivered) return@runOnUiThread
            val detail = escapeJsonForJs(
                JSONObject().put("requestId", picker.id).put("phase", "copying").toString(),
            )
            try {
                picker.receiver.evaluateJavascript(
                    "window.dispatchEvent(new CustomEvent('jm-mobile-result', {detail:$detail}))", null,
                )
            } catch (error: RuntimeException) {
                Log.w("JoyManga", "发送文件复制进度失败", error)
            }
        }
    }

    private fun isCurrentPickerPage(picker: Picker): Boolean =
        isCurrentView(picker.receiver) && (picker.pageId == null || picker.pageId == readyPageId)

    private fun showInterruptedPicker() {
        Toast.makeText(activity.applicationContext, "文件选择未完成：界面已重建，请重新选择", Toast.LENGTH_LONG).show()
    }

    private fun deleteImport(id: String) {
        try {
            if (!File(stagingFiles.importRoot(), id).deleteRecursively()) Log.w("JoyManga", "无法删除导入暂存目录")
        } catch (error: Exception) {
            Log.w("JoyManga", "清理导入暂存目录失败", error)
        } finally {
            StagingDirectories.unmarkActive(id)
        }
    }

    private fun cleanupImport(id: String) {
        val clean = Runnable { deleteImport(id) }
        try {
            worker.execute(clean)
        } catch (_: RejectedExecutionException) {
            Thread(clean, "jm-staging-cleanup").start()
        }
    }

    private fun result(
        picker: Picker,
        paths: List<String>? = null,
        error: String? = null,
        cancelled: Boolean = false,
        exported: Int? = null,
    ) {
        val id = picker.id
        val payload = escapeJsonForJs(
            JSONObject().put("requestId", id).put("cancelled", cancelled).apply {
                if (paths != null) put("paths", JSONArray(paths))
                if (error != null) put("error", error)
                if (exported != null) put("exported", exported)
            }.toString(),
        )
        activity.runOnUiThread {
            if (!isCurrentPickerPage(picker)) {
                if (importOwners[id] === picker) {
                    retireImport(id)
                    showInterruptedPicker()
                }
                return@runOnUiThread
            }
            if (paths != null) {
                if (importOwners[id] !== picker) return@runOnUiThread
                picker.delivered = true
            } else if (importOwners[id] === picker) {
                importOwners.remove(id)
            }
            try {
                picker.receiver.evaluateJavascript(
                    "window.dispatchEvent(new CustomEvent('jm-mobile-result', {detail:$payload}))",
                    null,
                )
            } catch (error: RuntimeException) {
                picker.delivered = false
                if (importOwners[id] === picker) retireImport(id)
                Log.w("JoyManga", "发送文件选择结果失败", error)
                showInterruptedPicker()
            }
        }
    }

    private fun libraryRoot() =
        File(activity.getExternalFilesDir(null) ?: activity.filesDir, "library").apply { mkdirs() }

    private fun publicLibraryRoot() =
        File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), "JoyManga")
    private fun validId(id: String): Boolean = try { UUID.fromString(id); true } catch (_: Exception) { false }

    @Suppress("DEPRECATION")
    private fun beginPicker(picker: Picker) {
        if (!isCurrentView(picker.receiver)) return
        if (picker.id in importOwners) return
        val requestCode = pickerRequests.begin(picker)
        if (requestCode == null) {
            result(picker, error = "已有文件选择窗口，请先完成或取消")
            return
        }
        picker.pageId = readyPageId
        importOwners[picker.id] = picker
        val tree = picker.mode == "directory" || picker.mode == "export-directory"
        val intent = if (tree) Intent(Intent.ACTION_OPEN_DOCUMENT_TREE) else Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "*/*"
            putExtra(Intent.EXTRA_ALLOW_MULTIPLE, picker.mode == "cbz")
            when (picker.mode) {
                "cbz" -> putExtra(
                    Intent.EXTRA_MIME_TYPES,
                    arrayOf("application/zip", "application/x-cbz", "application/vnd.comicbook+zip", "application/octet-stream"),
                )
                "backup" -> putExtra(
                    Intent.EXTRA_MIME_TYPES,
                    arrayOf("application/json", "text/json", "text/plain", "application/octet-stream"),
                )
            }
        }
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
        if (picker.mode == "export-directory") intent.addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
        try {
            activity.startActivityForResult(intent, requestCode)
        } catch (error: Exception) {
            pickerRequests.clear()
            result(picker, error = error.message ?: "无法打开系统文件选择器")
        }
    }

    private fun uniqueFile(parent: File, name: String): File {
        var file = File(parent, name)
        if (file.exists()) file = File(parent, UUID.randomUUID().toString().take(8) + "-" + name)
        return file
    }

    private fun copyTree(files: AndroidStagingFiles, tree: Uri, document: Uri, target: File, depth: Int, counter: IntArray) {
        require(depth <= 10) { "目录层级过深" }
        val children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, DocumentsContract.getDocumentId(document))
        val projection = arrayOf(
            DocumentsContract.Document.COLUMN_DOCUMENT_ID,
            DocumentsContract.Document.COLUMN_DISPLAY_NAME,
            DocumentsContract.Document.COLUMN_MIME_TYPE,
            DocumentsContract.Document.COLUMN_SIZE,
        )
        files.transfer.checkActive()
        activity.contentResolver.query(children, projection, null, null, null, files.transfer.signal)?.use { cursor ->
            val idIndex = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_DOCUMENT_ID)
            if (idIndex < 0) return@use
            val nameIndex = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_DISPLAY_NAME)
            val mimeIndex = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_MIME_TYPE)
            val sizeIndex = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_SIZE)
            while (cursor.moveToNext()) {
                files.transfer.advanced()
                require(++counter[0] <= 10000) { "目录中文件过多" }
                val documentId = if (!cursor.isNull(idIndex)) cursor.getString(idIndex)?.takeIf { it.isNotBlank() } else null
                if (documentId == null) continue
                val uri = DocumentsContract.buildDocumentUriUsingTree(tree, documentId)
                val rawName = if (nameIndex >= 0 && !cursor.isNull(nameIndex)) cursor.getString(nameIndex) else null
                val type = if (mimeIndex >= 0 && !cursor.isNull(mimeIndex)) cursor.getString(mimeIndex) else null
                val size = if (sizeIndex >= 0 && !cursor.isNull(sizeIndex)) cursor.getLong(sizeIndex).takeIf { it >= 0L } else null
                if (type == DocumentsContract.Document.MIME_TYPE_DIR) {
                    if (rawName?.trimStart()?.startsWith(".") == true) continue
                    val directory = uniqueFile(target, safeFileName(rawName ?: "file")).apply { mkdirs() }
                    copyTree(files, tree, uri, directory, depth + 1, counter)
                } else {
                    val name = safeFileName(rawName ?: "file")
                    if (name.endsWith(".cbz", true) || listOf(".jpg", ".jpeg", ".png", ".webp", ".gif").any { name.endsWith(it, true) }) {
                        files.copyUri(
                            uri,
                            uniqueFile(target, name),
                            if (name.endsWith(".cbz", true)) 2 * 1024 * 1024 * 1024L else 32 * 1024 * 1024L,
                            knownSize = size,
                        )
                    }
                }
            }
        } ?: throw IOException("文件提供器无法读取目录")
    }

    private fun exportFiles(path: File): List<File> {
        val canonical = path.canonicalFile
        // 书库可能是应用专用目录、公共 Download/JoyManga，或用户通过目录选择器挑的
        // 其他公共目录；三者都允许导出（无存储权限时公共路径的读取会自然失败）。
        // 只发布 cbz/json/txt，避免把目录里的其他文件一起复制出去。
        val allowed = listOfNotNull(
            activity.dataDir,
            activity.filesDir,
            activity.getExternalFilesDir(null),
            Environment.getExternalStorageDirectory(),
            File("/storage"),
        ).map { it.canonicalFile }
        require(allowed.any { canonical.path == it.path || canonical.path.startsWith(it.path + File.separator) }) {
            "请先将文件导出到应用专用目录或公共存储"
        }
        val allowedExtensions = setOf("cbz", "json", "txt")
        val files = if (canonical.isFile) {
            if (canonical.extension.lowercase() in allowedExtensions) listOf(canonical) else emptyList()
        } else {
            canonical.walkTopDown()
                .filter { it.isFile && it.extension.lowercase() in allowedExtensions }
                .take(1001)
                .toList()
        }
        require(files.size <= 1000) { "单次最多导出 1000 个文件" }
        return files
    }

    private fun mime(file: File) = when (file.extension.lowercase()) {
        "json" -> "application/json"
        "txt" -> "text/plain"
        else -> "application/zip"
    }

    private fun publishDownloads(path: File, transfer: SafTransfer): Int {
        transfer.checkActive()
        val files = exportFiles(path)
        require(files.isNotEmpty()) { "没有可导出的 CBZ/备份文件" }
        for (file in files) {
            transfer.checkActive()
            val values = ContentValues().apply {
                put(MediaStore.MediaColumns.DISPLAY_NAME, file.name)
                put(MediaStore.MediaColumns.MIME_TYPE, mime(file))
                put(MediaStore.MediaColumns.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS + "/JoyManga")
                put(MediaStore.MediaColumns.IS_PENDING, 1)
            }
            val uri = activity.contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                ?: throw IOException("创建公共下载文件失败")
            try {
                activity.contentResolver.openFileDescriptor(uri, "w", transfer.signal).use { descriptor ->
                    require(descriptor != null) { "无法写入公共文件" }
                    transfer.useProviderStream(FileOutputStream(descriptor.fileDescriptor)) { output ->
                        file.inputStream().use { transfer.copy(it, output) }
                        output.fd.sync()
                    }
                }
                transfer.checkActive()
                require(activity.contentResolver.update(uri, ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }, null, null) == 1) {
                    "发布公共文件失败"
                }
            } catch (error: Exception) {
                runCatching { activity.contentResolver.delete(uri, null, null) }
                throw error
            }
        }
        return files.size
    }

    private fun publishToTree(path: File, tree: Uri, transfer: SafTransfer): Int {
        transfer.checkActive()
        val files = exportFiles(path)
        require(files.isNotEmpty()) { "没有可导出的文件" }
        val parent = DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))
        for (file in files) {
            transfer.checkActive()
            val staged = DocumentsContract.createDocument(activity.contentResolver, parent, mime(file), ".part-" + UUID.randomUUID())
                ?: throw IOException("文件提供器无法创建文件")
            try {
                val descriptor = activity.contentResolver.openAssetFileDescriptor(staged, "w", transfer.signal)
                    ?: throw IOException("无法写入所选文件夹")
                descriptor.use {
                    transfer.useProviderStream(it.createOutputStream()) { output ->
                        file.inputStream().use { input -> transfer.copy(input, output) }
                    }
                }
                transfer.checkActive()
                require(DocumentsContract.renameDocument(activity.contentResolver, staged, file.name) != null) {
                    "此位置不支持完整文件提交，请换一个系统文件夹"
                }
            } catch (error: Exception) {
                runCatching { DocumentsContract.deleteDocument(activity.contentResolver, staged) }
                throw error
            }
        }
        return files.size
    }

    companion object {
        private val pickerProcessId = UUID.randomUUID().toString()
        private const val STATE_PICKER_PROCESS = "joymanga.storage.picker-process"
        private const val STATE_NEXT_PICKER_CODE = "joymanga.storage.next-picker-code"
        private const val STATE_INTERRUPTED_PICKER = "joymanga.storage.interrupted-picker"
        private const val REQUEST_STORAGE_PERMISSION = 102
    }
}

/** Restoring the next code keeps a late result from unlocking a new selection. */
internal class SafPickerRequests<T : Any> {
    private var pending: Pair<Int, T>? = null
    val current: T? get() = pending?.second
    var nextCode = FIRST_CODE
        private set

    fun restoreNextCode(code: Int) {
        nextCode = code.takeIf { it in FIRST_CODE..LAST_CODE } ?: FIRST_CODE
    }

    fun begin(request: T): Int? {
        if (pending != null) return null
        val code = nextCode
        pending = code to request
        nextCode = if (code == LAST_CODE) FIRST_CODE else code + 1
        return code
    }

    fun take(code: Int): T? {
        val request = pending ?: return null
        if (request.first != code) return null
        clear()
        return request.second
    }

    fun clear() {
        pending = null
    }

    private companion object {
        const val FIRST_CODE = 3102
        const val LAST_CODE = 8191
    }
}

/** Escapes U+2028/U+2029 so JSON literals embedded in evaluateJavascript stay valid on older WebViews. */
internal fun escapeJsonForJs(json: String): String =
    json.replace("\u2028", "\\u2028").replace("\u2029", "\\u2029")
