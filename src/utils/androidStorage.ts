import { isAndroid } from '../composables/useIsMobile.ts'

export type PickMode = 'cbz' | 'backup' | 'directory'
export interface MobileResult {
  requestId: string
  paths?: string[]
  cancelled?: boolean
  error?: string
  exported?: number
  phase?: 'copying'
}

declare global {
  interface Window {
    JmAndroid?: {
      libraryPath(): string
      pickDocuments(requestId: string, mode: string): void
      discardImports(requestId: string): void
      exportDocuments(requestId: string, path: string): void
      downloadStatus(active: number, speed: string, current: number, total: number): void
      downloadStatusWithCompletion?(
        active: number,
        speed: string,
        current: number,
        total: number,
        notifyCompleted: boolean,
      ): void
      exitApp(): void
      setKeepScreenOn(enabled: boolean): void
      setImmersiveMode(enabled: boolean): void
      setSystemBarTheme?(dark: boolean): void
      requestReaderFocus?(): void
      setVolumeKeyPaging(enabled: boolean): void
      downloadsPath(): string
      hasAllFilesAccess(): boolean
      supportsPublicStorage(): boolean
      canWritePublicDownloads(): boolean
      isVpnActive?(): boolean
      isMetered?(): boolean
      networkKey?(): string | null
      /** 一次 JsBridge 调用同时返回 VPN 与网络标识（JSON 字符串）。 */
      networkSnapshot?(): string
      requestAllFilesAccess(): void
      notifyOpenFileReady(): void
      notifyOpenFileReadyForPage?(pageId: string): void
      inactiveStagingBytes?(): number
      clearNativeCache?(): void
      copyText?(text: string): boolean
    }
  }
}

function createRequestId(): string {
  if (typeof crypto.randomUUID === 'function') return crypto.randomUUID()

  const bytes = crypto.getRandomValues(new Uint8Array(16))
  bytes[6] = (bytes[6] & 0x0f) | 0x40
  bytes[8] = (bytes[8] & 0x3f) | 0x80

  const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('')
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`
}

function request(action: (id: string) => void): Promise<MobileResult> {
  if (!isAndroid || !window.JmAndroid) return Promise.reject(new Error('Android 文件服务尚未就绪，请重新打开应用'))
  const requestId = createRequestId()
  return new Promise((resolve, reject) => {
    let copying = false
    let timeout: ReturnType<typeof setTimeout>
    const cleanup = () => {
      clearTimeout(timeout)
      window.removeEventListener('jm-mobile-result', listener)
      window.removeEventListener('pagehide', onPageHide)
    }
    const cancel = (message: string) => {
      cleanup()
      try {
        window.JmAndroid?.discardImports(requestId)
      } catch (error) {
        console.error('取消原生文件操作失败', error)
      }
      reject(new Error(message))
    }
    const onPageHide = () => cancel('文件操作已因页面关闭而取消')
    const armTimer = () => {
      clearTimeout(timeout)
      timeout = setTimeout(
        () => {
          // 系统选择器遮住 WebView 时允许用户继续挑选。复制阶段只按实际进展计时。
          if (!copying && document.visibilityState === 'hidden') armTimer()
          else cancel(copying ? '文件复制长时间没有进展，已取消，请重试' : '等待系统文件选择器超时，请重试')
        },
        5 * 60 * 1000,
      )
    }
    const listener = (event: Event) => {
      const result = (event as CustomEvent<MobileResult | null | undefined>).detail
      if (!result || result.requestId !== requestId) return
      if (result.phase === 'copying') {
        copying = true
        armTimer()
        return
      }
      cleanup()
      if (result.error) reject(new Error(result.error))
      else resolve(result)
    }
    window.addEventListener('jm-mobile-result', listener)
    window.addEventListener('pagehide', onPageHide)
    armTimer()
    try {
      action(requestId)
    } catch (error) {
      cleanup()
      reject(error)
    }
  })
}

export async function withAndroidSelection<T>(
  mode: PickMode,
  action: (paths: string[]) => Promise<T>,
): Promise<T | undefined> {
  const result = await request((id) => window.JmAndroid!.pickDocuments(id, mode))
  try {
    if (result.cancelled || !result.paths?.length) return
    return await action(result.paths)
  } finally {
    window.JmAndroid?.discardImports(result.requestId)
  }
}

export function exportToAndroidDownloads(path: string) {
  return request((id) => window.JmAndroid!.exportDocuments(id, path))
}

/** 公共下载目录下的默认书库（Download/JoyManga）绝对路径；桥不可用时返回空串。 */
export function downloadsPath() {
  return window.JmAndroid?.downloadsPath() ?? ''
}

/** 原生桥是否已注入到当前 WebView。 */
export function hasAndroidBridge(): boolean {
  return typeof window !== 'undefined' && window.JmAndroid !== undefined
}

/** 应用专属私有书库目录路径；桥不可用时返回空串。 */
export function libraryPath(): string {
  return window.JmAndroid?.libraryPath() ?? ''
}

/** 清理单次外部打开或 SAF 选择产生的原生暂存副本。 */
export function discardAndroidImports(requestId: string): void {
  try {
    window.JmAndroid?.discardImports(requestId)
  } catch (error) {
    console.error('清理原生暂存文件失败', error)
  }
}

/** 同步下载进度与完成态到 Android 前台服务通知。 */
export function reportAndroidDownloadStatus(
  active: number,
  speed: string,
  current: number,
  total: number,
  notifyCompleted: boolean,
): void {
  if (!isAndroid || !window.JmAndroid) return
  if (window.JmAndroid.downloadStatusWithCompletion) {
    window.JmAndroid.downloadStatusWithCompletion(active, speed, current, total, notifyCompleted)
  } else {
    window.JmAndroid.downloadStatus(active, speed, current, total)
  }
}

/** 请求 Android WebView 重新聚焦以接收外接键盘/音量键输入。 */
export function requestAndroidReaderFocus(): void {
  if (!isAndroid) return
  window.JmAndroid?.requestReaderFocus?.()
}

/** 尝试调用 Android 原生剪贴板复制文本；不可用时返回 false 以便回退 Web API。 */
export function copyTextViaAndroidBridge(text: string): boolean {
  try {
    return typeof window !== 'undefined' && typeof window.JmAndroid?.copyText === 'function'
      ? window.JmAndroid.copyText(text)
      : false
  } catch {
    return false
  }
}

/** 同步 Android 原生状态栏与导航栏深浅外观；非 Android 或旧桥安全忽略。 */
export function setAndroidSystemBarTheme(dark: boolean): void {
  if (!isAndroid) return
  try {
    window.JmAndroid?.setSystemBarTheme?.(dark)
  } catch (error) {
    console.error('同步系统栏主题失败', error)
  }
}

/** 将应用退到后台（Android 双击返回退出）。 */
export function exitAndroidApp(): boolean {
  if (!hasAndroidBridge()) return false
  window.JmAndroid!.exitApp()
  return true
}

/** 监听 Android 系统返回键事件。 */
export function onAndroidBack(handler: (event: Event) => void): () => void {
  window.addEventListener('jm-android-back', handler)
  return () => window.removeEventListener('jm-android-back', handler)
}

/** 监听 Android 下载通知栏「取消当前」动作事件。 */
export function onAndroidDownloadCancel(handler: (event: Event) => void): () => void {
  window.addEventListener('jm-download-cancel', handler)
  return () => window.removeEventListener('jm-download-cancel', handler)
}

/**
 * 当前书库目录是否需要「所有文件访问」权限。
 * 应用内部私有目录、外部应用专属目录（Android/data/<pkg>/files）及空路径无需该权限。
 */
export function requiresAllFilesAccess(downloadDir: string): boolean {
  const trimmed = downloadDir.trim()
  if (trimmed === '') return false
  const normalized = trimmed.replace(/\\/g, '/').replace(/\/+$/, '')
  const privatePath = (window.JmAndroid?.libraryPath() ?? '').trim().replace(/\\/g, '/').replace(/\/+$/, '')
  if (privatePath !== '' && (normalized === privatePath || normalized.startsWith(`${privatePath}/`))) {
    return false
  }
  if (normalized.startsWith('/data/')) return false
  if (/\/Android\/data\/[^/]+\/files(\/|$)/.test(normalized)) return false
  return true
}

/**
 * 文件是否已经位于公共下载目录内。
 *
 * 书库就在公共下载时，备份/诊断日志本来就已经是用户可见文件；再走一次
 * MediaStore 发布只会生成 `xxx (1).json` 这样的副本。
 */
export function isUnderPublicDownloads(path: string): boolean {
  const root = downloadsPath()
  return root !== '' && (path === root || path.startsWith(`${root}/`))
}

/** 是否已持有「所有文件访问」权限；桥不可用或调用异常时视为未授权。 */
export function hasAllFilesAccess() {
  try {
    return window.JmAndroid?.hasAllFilesAccess() ?? false
  } catch (error) {
    console.error('读取公共存储权限失败', error)
    return false
  }
}

/** 当前系统是否支持公共下载书库（Android 10 上不可用，应直接使用应用专用目录）。 */
export function supportsPublicStorage() {
  try {
    return window.JmAndroid?.supportsPublicStorage() ?? false
  } catch (error) {
    console.error('读取公共存储支持状态失败', error)
    return false
  }
}

/** 公共下载目录当前是否可写；写探测失败时前端退回应用专用目录。 */
export function canWritePublicDownloads() {
  try {
    return window.JmAndroid?.canWritePublicDownloads() ?? false
  } catch (error) {
    console.error('检测公共下载目录可写性失败', error)
    return false
  }
}

/** 跳转到系统设置申请「所有文件访问」权限（结果由用户在系统页决定）。 */
export function requestAllFilesAccess() {
  window.JmAndroid?.requestAllFilesAccess()
}

/**
 * 申请「所有文件访问」并等待用户从系统页返回。
 *
 * Android 11+ 跳系统设置页，返回应用时 WebView 重新可见；API 29 以下弹运行时
 * 权限对话框，结果经 `jm-permission-result` 回传。两条路径以先到者为准，
 * 用户拒绝也立即结算——否则 API 29 以下没有可见性变化事件，启动会一直卡在加载页。
 */
export function requestAllFilesAccessAndWait(): Promise<boolean> {
  if (hasAllFilesAccess()) return Promise.resolve(true)
  return new Promise((resolve) => {
    let settled = false
    let retryTimer: ReturnType<typeof setTimeout> | undefined
    const finish = (granted: boolean) => {
      if (settled) return
      settled = true
      clearTimeout(retryTimer)
      retryTimer = undefined
      document.removeEventListener('visibilitychange', onVisibility)
      removePermissionListener()
      resolve(granted)
    }
    const onVisibility = () => {
      if (document.visibilityState !== 'visible') return
      // 从设置页返回时系统的权限状态可能稍后才刷新，延后一拍再读。
      // 只保留最后一次待执行的检查：句柄被覆盖会让兜底定时器再也清不掉。
      clearTimeout(retryTimer)
      retryTimer = setTimeout(() => finish(hasAllFilesAccess()), 300)
    }
    const removePermissionListener = onPermissionResult((granted) => {
      // 拒绝也要结算：API 29 以下没有可见性变化事件，只能靠这次回调
      finish(granted)
    })
    document.addEventListener('visibilitychange', onVisibility)
    requestAllFilesAccess()
    // 兜底：系统页打不开时应用始终可见，按当前状态结算，不能让启动停在加载页。
    // 用户还停留在系统页（应用不可见）则继续等，返回后由可见性回调给出结果。
    const fallback = () => {
      if (settled) return
      if (document.visibilityState !== 'visible') {
        retryTimer = setTimeout(fallback, 90_000)
        return
      }
      finish(hasAllFilesAccess())
    }
    retryTimer = setTimeout(fallback, 90_000)
  })
}

/** 监听运行时权限结果（API 29 以下的存储授权没有可见性变化事件）。返回取消监听的函数。 */
export function onPermissionResult(listener: (granted: boolean) => void): () => void {
  const handler = (event: Event) => {
    const detail = (event as CustomEvent<{ request?: string; granted?: boolean }>).detail
    if (detail?.request === 'storage') listener(detail.granted === true)
  }
  window.addEventListener('jm-permission-result', handler)
  return () => window.removeEventListener('jm-permission-result', handler)
}

/**
 * 阅读时的常亮与音量键，全部由 Android 原生层处理。
 */
export function setKeepScreenOn(enabled: boolean) {
  window.JmAndroid?.setKeepScreenOn(enabled)
}

/**
 * 沉浸式全屏：隐藏状态栏与导航栏。
 *
 * 仅在原生桥可用时生效；浏览器/测试环境下由阅读器自身的全屏样式兜底。
 */
export function setImmersiveMode(enabled: boolean) {
  try {
    window.JmAndroid?.setImmersiveMode(enabled)
  } catch (error) {
    console.error('切换沉浸式全屏失败', error)
  }
}

export function setVolumeKeyPaging(enabled: boolean) {
  if (isAndroid) window.JmAndroid?.setVolumeKeyPaging(enabled)
}

/**
 * Android 原生侧会把当前网络是否计费通过事件推上来（启动与切换网络时各一次）。
 * 非 Android 环境（开发/测试）直接视为不计费。返回值用于取消订阅。
 */
export function watchNetworkMetered(handler: (metered: boolean) => void): () => void {
  if (!isAndroid) {
    handler(false)
    return () => {}
  }
  const listener = (event: Event) => handler(Boolean((event as CustomEvent<boolean>).detail))
  window.addEventListener('jm-network-metered', listener)
  try {
    let metered: boolean | undefined
    if (typeof window.JmAndroid?.isMetered === 'function') {
      metered = window.JmAndroid.isMetered()
    } else {
      const snapshot = window.JmAndroid?.networkSnapshot?.()
      if (typeof snapshot === 'string') {
        const state = JSON.parse(snapshot) as { metered?: unknown }
        if (typeof state.metered === 'boolean') {
          metered = state.metered
        }
      }
    }
    if (metered !== undefined) {
      handler(Boolean(metered))
    }
  } catch (error) {
    console.error('读取网络计费状态失败', error)
  }
  return () => window.removeEventListener('jm-network-metered', listener)
}

/**
 * 监听系统 VPN 状态与当前默认网络标识（启动与切换网络时各一次）。
 *
 * 后端在 VPN 开启时跳过手动 HTTP 代理：VPN 已在系统层接管流量，再连本机代理端口
 * 往往连不上，表现就是「开了 VPN 反而上不了网」。默认网络标识用于识别 Wi-Fi 与
 * 蜂窝互切：VPN 布尔值不变时，后端仍能据此丢弃旧网络的线路健康状态。
 * 非 Android 环境恒为 false / null。返回值用于取消订阅。
 */
export function watchNetworkVpn(handler: (active: boolean, networkKey: string | null) => void): () => void {
  if (!isAndroid) {
    handler(false, null)
    return () => {}
  }
  const listener = (event: Event) => {
    const detail = (event as CustomEvent<unknown>).detail
    // 新版原生推送 { active, networkKey }；旧版只推布尔值，保留兼容。
    if (typeof detail === 'boolean') {
      handler(detail, null)
      return
    }
    if (detail !== null && typeof detail === 'object') {
      const state = detail as { active?: unknown; networkKey?: unknown }
      handler(state.active === true, typeof state.networkKey === 'string' ? state.networkKey : null)
    }
  }
  window.addEventListener('jm-network-vpn', listener)
  // 冷启动时原生在页面注册监听之前就推送过事件，错过了就再也没有下一次
  // （除非用户又切换一次网络）。这里主动拉一次当前状态兜底。
  // 原生同时提供网络标识：界面不可见时丢弃的切换事件，也能在恢复后识别。
  // 新版原生用一次调用同时返回两个值；旧版原生没有 networkSnapshot，
  // 回退到两次调用，只比较 VPN 状态，不误判网络切换。
  try {
    const snapshot = window.JmAndroid?.networkSnapshot?.()
    if (typeof snapshot === 'string') {
      const state = JSON.parse(snapshot) as { active?: unknown; networkKey?: unknown }
      handler(state.active === true, typeof state.networkKey === 'string' ? state.networkKey : null)
    } else {
      handler(window.JmAndroid?.isVpnActive?.() ?? false, window.JmAndroid?.networkKey?.() ?? null)
    }
  } catch (error) {
    console.error('读取 VPN 状态失败', error)
  }
  return () => window.removeEventListener('jm-network-vpn', listener)
}

let activeOpenFileListener: ((event: Event) => void) | undefined

/**
 * 「用 JoyManga 打开 CBZ」：原生把外部文件复制到暂存区后推送此事件。
 * 返回取消订阅函数；回调负责导入并在结束后调用 `discardImports(id)`。
 */
export function onOpenFile(handler: (detail: { id?: string; path: string }) => void): () => void {
  const bridge = window.JmAndroid
  const pageId = typeof bridge?.notifyOpenFileReadyForPage === 'function' ? createRequestId() : null
  const listener = (event: Event) => {
    const detail = (event as CustomEvent<{ id?: string; path?: string; pageId?: string | null }>).detail
    if (
      event.defaultPrevented ||
      (detail?.pageId ?? null) !== pageId ||
      typeof detail?.path !== 'string' ||
      !detail.path
    )
      return
    handler({ id: detail.id, path: detail.path })
    event.preventDefault()
  }
  if (activeOpenFileListener) window.removeEventListener('jm-open-file', activeOpenFileListener)
  activeOpenFileListener = listener
  window.addEventListener('jm-open-file', listener)
  // WebView 创建早于页面加载，原生在监听器注册前派发的事件会丢失。
  // 注册完成后主动通知原生，把冷启动/早期到达的「用 JoyManga 打开」补发过来。
  try {
    if (pageId !== null) bridge?.notifyOpenFileReadyForPage?.(pageId)
    else bridge?.notifyOpenFileReady()
  } catch (error) {
    console.error('通知原生打开文件监听器就绪失败', error)
  }
  return () => {
    if (activeOpenFileListener !== listener) return
    window.removeEventListener('jm-open-file', listener)
    activeOpenFileListener = undefined
  }
}

/** 音量键翻页事件（Android 原生转发），返回取消订阅函数 */
export function onVolumeKeyPage(handler: (action: 'next' | 'prev') => void): () => void {
  const listener = (event: Event) => {
    const detail = (event as CustomEvent<'next' | 'prev'>).detail
    if (detail === 'next' || detail === 'prev') handler(detail)
  }
  window.addEventListener('jm-volume-page', listener)
  return () => window.removeEventListener('jm-volume-page', listener)
}

/** 读取 Android 原生暂存目录（非活跃 SAF 导入/外部打开副本）占用的字节数。 */
export function getAndroidInactiveStagingBytes(): number {
  if (!isAndroid) return 0
  try {
    const bytes = window.JmAndroid?.inactiveStagingBytes?.()
    return typeof bytes === 'number' && Number.isFinite(bytes) && bytes > 0 ? bytes : 0
  } catch {
    return 0
  }
}

/** 触发 Android 原生 WebView.clearCache(true) 与非活跃 SAF 暂存目录回收。 */
export function clearAndroidNativeCache(): void {
  if (!isAndroid) return
  try {
    window.JmAndroid?.clearNativeCache?.()
  } catch (error) {
    console.error('清理原生缓存失败', error)
  }
}

/** 从后台恢复前台时主动读取一次原生网络快照，防止锁屏期间 WebView 冻结丢失计费/VPN 推送。 */
export function readAndroidNetworkSnapshot(): { active: boolean; metered: boolean; networkKey: string | null } | null {
  if (!isAndroid || !window.JmAndroid) return null
  try {
    const raw = window.JmAndroid.networkSnapshot?.()
    if (typeof raw === 'string') {
      const parsed = JSON.parse(raw) as { active?: unknown; metered?: unknown; networkKey?: unknown }
      return {
        active: parsed.active === true,
        metered: parsed.metered === true,
        networkKey: typeof parsed.networkKey === 'string' ? parsed.networkKey : null,
      }
    }
    return {
      active: window.JmAndroid.isVpnActive?.() ?? false,
      metered: window.JmAndroid.isMetered?.() ?? false,
      networkKey: window.JmAndroid.networkKey?.() ?? null,
    }
  } catch {
    return null
  }
}
