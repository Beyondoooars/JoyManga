package com.joymanga.app

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.graphics.Color
import android.os.Build
import android.os.Bundle
import android.view.KeyEvent
import android.view.WindowManager
import android.view.inputmethod.InputMethodManager
import android.webkit.JavascriptInterface
import android.webkit.WebView
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import androidx.activity.OnBackPressedCallback
import androidx.appcompat.app.AppCompatDelegate
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.core.view.doOnLayout

internal val mainActivityState = ActivityLifecycleState<MainActivity>()

class MainActivity : TauriActivity() {
    private var appWebView: WebView? = null
    internal val webView: WebView? get() = appWebView

    // 两个辅助类在基类 AttachBaseContext 之前初始化，构造方法内禁止触碰 Context 系统服务。
    private val networkTracker = AndroidNetworkTracker(this) { appWebView }
    private val storageHelper = AndroidStorageHelper(this, { appWebView }) { mainActivityState.current === this }

    private var volumeKeyPaging = false
    private var darkSystemBars = false

    private fun applySystemBarAppearance(dark: Boolean) {
        darkSystemBars = dark
        val barColor = if (dark) Color.parseColor("#121316") else Color.WHITE
        window.statusBarColor = barColor
        window.decorView.setBackgroundColor(barColor)
        val controller = WindowCompat.getInsetsController(window, window.decorView)
        controller.isAppearanceLightStatusBars = !dark
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            window.navigationBarColor = barColor
            controller.isAppearanceLightNavigationBars = !dark
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        // 界面恒为浅色：在 super.onCreate 之前锁成浅色，避免深色模式切换时触发首帧闪烁或二次重建。
        AppCompatDelegate.setDefaultNightMode(AppCompatDelegate.MODE_NIGHT_NO)
        mainActivityState.current?.let { previous ->
            previous.storageHelper.onActivityLostCurrent()
            previous.networkTracker.unregister()
        }
        mainActivityState.created(this)
        AndroidDownloadNotifications.onActivityCreated()
        super.onCreate(savedInstanceState)
        WebView.setWebContentsDebuggingEnabled(BuildConfig.DEBUG)
        WindowCompat.setDecorFitsSystemWindows(window, true)
        if (android.os.Build.VERSION.SDK_INT >= 28) {
            window.attributes = window.attributes.apply {
                layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            }
        }
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() { dispatchBack() }
        })
        storageHelper.onCreate(intent, savedInstanceState)
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        if (mainActivityState.current === this) storageHelper.onSaveInstanceState(outState)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        storageHelper.handleViewIntent(intent)
    }

    override fun onWebViewCreate(webView: WebView) {
        super.onWebViewCreate(webView)
        storageHelper.onActivityLostCurrent()
        appWebView = webView
        storageHelper.onWebViewCreated(webView)
        webView.addJavascriptInterface(AndroidBridge(webView), "JmAndroid")
        if (mainActivityState.current === this) networkTracker.register()
        webView.doOnLayout { focusWebViewIfNeeded(webView) }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) appWebView?.let(::focusWebViewIfNeeded)
    }

    private fun focusWebViewIfNeeded(webView: WebView) {
        // Android 9+ can leave the activity without an initially focused view.
        if (mainActivityState.current !== this || appWebView !== webView ||
            isDestroyed || isFinishing || currentFocus != null ||
            !webView.isAttachedToWindow || !webView.hasWindowFocus() || !webView.isShown ||
            webView.width == 0 || webView.height == 0
        ) return
        webView.requestFocus()
    }

    override fun onStart() {
        super.onStart()
        val previous = mainActivityState.current
        if (mainActivityState.started(this)) activate(previous)
        if (mainActivityState.current === this) networkTracker.forcePushCurrentNetworkState()
    }

    override fun onResume() {
        super.onResume()
        val previous = mainActivityState.current
        if (previous !== this && mainActivityState.resumed(this)) activate(previous)
    }

    private fun activate(previous: MainActivity?) {
        if (previous !== this) {
            previous?.storageHelper?.onActivityLostCurrent()
            previous?.networkTracker?.unregister()
            if (appWebView != null) networkTracker.register()
        }
        storageHelper.onActivityCurrent()
        AndroidDownloadNotifications.onActivityStarted(this)
    }

    override fun onStop() {
        mainActivityState.stopped(this)
        super.onStop()
    }

    override fun onDestroy() {
        networkTracker.unregister()
        storageHelper.destroy()
        appWebView = null
        mainActivityState.destroyed(this)
        AndroidDownloadNotifications.onActivityDestroyed(applicationContext, isChangingConfigurations)
        super.onDestroy()
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        if (volumeKeyPaging && (keyCode == KeyEvent.KEYCODE_VOLUME_UP || keyCode == KeyEvent.KEYCODE_VOLUME_DOWN)) {
            if (event?.repeatCount == 0) {
                val direction = if (keyCode == KeyEvent.KEYCODE_VOLUME_UP) "prev" else "next"
                try {
                    appWebView?.evaluateJavascript(
                        "window.dispatchEvent(new CustomEvent('jm-volume-page', {detail:'$direction'}))",
                        null,
                    )
                } catch (_: RuntimeException) {}
            }
            return true
        }
        return super.onKeyDown(keyCode, event)
    }

    override fun onKeyUp(keyCode: Int, event: KeyEvent?): Boolean {
        if (volumeKeyPaging && (keyCode == KeyEvent.KEYCODE_VOLUME_UP || keyCode == KeyEvent.KEYCODE_VOLUME_DOWN)) {
            return true
        }
        return super.onKeyUp(keyCode, event)
    }

    private fun dispatchBack() {
        val view = appWebView ?: run { moveTaskToBack(true); return }
        if (ViewCompat.getRootWindowInsets(view)?.isVisible(WindowInsetsCompat.Type.ime()) == true) {
            (getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager).hideSoftInputFromWindow(view.windowToken, 0)
            return
        }
        try {
            view.evaluateJavascript(
                "!window.dispatchEvent(new Event('jm-android-back', {cancelable:true}))",
            ) { accepted ->
                if (accepted != "true" && !isDestroyed && !isFinishing) {
                    moveTaskToBack(true)
                }
            }
        } catch (_: RuntimeException) {
            if (!isDestroyed && !isFinishing) {
                moveTaskToBack(true)
            }
        }
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        storageHelper.onRequestPermissionsResult(requestCode, grantResults)
        AndroidDownloadNotifications.onRequestPermissionsResult(this, requestCode, grantResults)
    }

    @Deprecated("Compatible document picker result")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        storageHelper.onActivityResult(requestCode, resultCode, data)
    }

    private fun isActiveBridge(boundWebView: WebView): Boolean =
        mainActivityState.current === this && appWebView === boundWebView && !isDestroyed && !isFinishing

    inner class AndroidBridge(private val boundWebView: WebView) {
        @JavascriptInterface fun isMetered(): Boolean = networkTracker.isMetered()
        @JavascriptInterface fun isVpnActive(): Boolean = networkTracker.isVpnActive()
        @JavascriptInterface fun networkKey(): String = networkTracker.networkKey()
        @JavascriptInterface fun networkSnapshot(): String = networkTracker.networkSnapshot()

        @JavascriptInterface fun libraryPath(): String = storageHelper.libraryPath()
        @JavascriptInterface fun downloadsPath(): String = storageHelper.downloadsPath()
        @JavascriptInterface fun hasAllFilesAccess(): Boolean = storageHelper.hasAllFilesAccess()
        @JavascriptInterface fun supportsPublicStorage(): Boolean = storageHelper.supportsPublicStorage()
        @JavascriptInterface fun requestAllFilesAccess() = storageHelper.requestAllFilesAccess()
        @JavascriptInterface fun canWritePublicDownloads(): Boolean = storageHelper.canWritePublicDownloads()
        @JavascriptInterface fun notifyOpenFileReady() = storageHelper.notifyOpenFileReady(boundWebView)
        @JavascriptInterface fun notifyOpenFileReadyForPage(pageId: String) =
            storageHelper.notifyOpenFileReady(boundWebView, pageId)
        @JavascriptInterface fun pickDocuments(id: String, mode: String) = storageHelper.pickDocuments(boundWebView, id, mode)
        @JavascriptInterface fun discardImports(id: String) = storageHelper.discardImports(boundWebView, id)
        @JavascriptInterface fun exportDocuments(id: String, path: String) = storageHelper.exportDocuments(boundWebView, id, path)
        @JavascriptInterface fun inactiveStagingBytes(): Long = storageHelper.inactiveStagingBytes()
        @JavascriptInterface fun clearNativeCache() {
            // 运行在 JavaBridge 后台线程：先同步清理非活跃暂存，再异步清 WebView 磁盘缓存，
            // 避免前端紧接着调用 inactiveStagingBytes() 读到尚未删除完毕的旧字节数。
            storageHelper.clearInactiveStagingSync()
            runOnUiThread {
                if (!isActiveBridge(boundWebView)) return@runOnUiThread
                try {
                    boundWebView.clearCache(true)
                } catch (_: RuntimeException) {}
            }
        }
        @JavascriptInterface fun copyText(text: String): Boolean {
            val copied = AtomicBoolean(false)
            val latch = CountDownLatch(1)
            runOnUiThread {
                try {
                    val clipboard = getSystemService(ClipboardManager::class.java)
                    if (clipboard != null) {
                        clipboard.setPrimaryClip(ClipData.newPlainText("JoyManga", text))
                        copied.set(true)
                    }
                } catch (_: RuntimeException) {
                } finally {
                    latch.countDown()
                }
            }
            return try {
                latch.await(300, TimeUnit.MILLISECONDS) && copied.get()
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
                false
            }
        }

        @JavascriptInterface fun exitApp() {
            runOnUiThread {
                if (isActiveBridge(boundWebView)) moveTaskToBack(true)
            }
        }

        @JavascriptInterface fun downloadStatus(active: Int, speed: String, current: Int, total: Int) =
            downloadStatusWithCompletion(active, speed, current, total, notifyCompleted = false)

        @JavascriptInterface fun downloadStatusWithCompletion(
            active: Int,
            speed: String,
            current: Int,
            total: Int,
            notifyCompleted: Boolean,
        ) {
            runOnUiThread {
                if (!isActiveBridge(boundWebView)) return@runOnUiThread
                AndroidDownloadNotifications.report(this@MainActivity, active, speed, current, total, notifyCompleted)
            }
        }

        /** 阅读时保持屏幕常亮；关闭后恢复系统默认息屏策略。 */
        @JavascriptInterface fun setKeepScreenOn(enabled: Boolean) {
            runOnUiThread {
                if (!isActiveBridge(boundWebView)) return@runOnUiThread
                if (enabled) window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            }
        }

        @JavascriptInterface fun requestReaderFocus() {
            runOnUiThread { focusWebViewIfNeeded(boundWebView) }
        }

        /** 阅读器沉浸式全屏：隐藏状态栏与导航栏，内容延伸到屏幕边缘。 */
        @JavascriptInterface fun setImmersiveMode(enabled: Boolean) {
            runOnUiThread {
                if (!isActiveBridge(boundWebView)) return@runOnUiThread
                val controller = WindowCompat.getInsetsController(window, window.decorView)
                if (enabled) {
                    controller.systemBarsBehavior =
                        WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                    controller.hide(WindowInsetsCompat.Type.systemBars())
                } else {
                    controller.show(WindowInsetsCompat.Type.systemBars())
                    applySystemBarAppearance(darkSystemBars)
                }
            }
        }

        /** 同步状态栏与导航栏深浅外观，使应用内一键深浅切换不留刺眼白边。 */
        @JavascriptInterface fun setSystemBarTheme(dark: Boolean) {
            runOnUiThread {
                if (!isActiveBridge(boundWebView)) return@runOnUiThread
                applySystemBarAppearance(dark)
            }
        }

        /** 音量键翻页：由前端根据设置开启，原生侧只在开启时接管按键。 */
        @JavascriptInterface fun setVolumeKeyPaging(enabled: Boolean) {
            runOnUiThread {
                if (isActiveBridge(boundWebView)) volumeKeyPaging = enabled
            }
        }
    }
}
