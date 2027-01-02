// 仅通过 /tests/ui.html 加载；所有 IPC 都在内存中模拟，不读写真实账号或下载文件。
import { createApp } from 'vue'
import { createPinia } from 'pinia'
import { version as appVersion } from '../package.json'
import { useStore } from '../src/store.ts'
import { installJmUi } from '../src/ui/index.ts'
import '../src/styles.css'
import '../src/ui/ui.css'

const versionTag = `v${appVersion}`
const releaseUrl = `https://github.com/Beyondoooars/JoyManga/releases/tag/${versionTag}`
const query = new URLSearchParams(location.search)
const externalOpenMode = query.get('external-open')
const searchFilterMock = query.get('search-filter-fixture') === '1'
const androidStorageMock = ['cold', 'permission', 'manual'].includes(externalOpenMode)
const privateLibraryPath = '/data/user/0/com.joymanga.app/files/library'
const publicLibraryPath = '/storage/emulated/0/Download/JoyManga'
if (androidStorageMock) {
  Object.defineProperty(navigator, 'userAgent', { value: 'Mozilla/5.0 (Linux; Android 11) Chrome/87.0 Mobile' })
}

// 离线夹具不联网请求 GitHub Release API，避免触发 CSP connect-src 报错。
const originalFetch = window.fetch.bind(window)
window.fetch = (input, init) => {
  const url = typeof input === 'string' ? input : input instanceof URL ? input.href : (input?.url ?? '')
  if (url.startsWith('https://api.github.com/repos/Beyondoooars/JoyManga/releases/latest')) {
    return Promise.resolve(
      new Response(
        JSON.stringify({
          tag_name: versionTag,
          name: versionTag,
          body: '',
          html_url: releaseUrl,
          assets: [],
        }),
        { status: 200, headers: { 'Content-Type': 'application/json' } },
      ),
    )
  }
  return originalFetch(input, init)
}

// 在线封面由 Service Worker 就地生成（见 tests/mock-sw.js）：测试页没有真实图床，
// 不拦截的话发现页/收藏页的封面墙只会显示占位图标，无法核对版面。
if ('serviceWorker' in navigator) {
  navigator.serviceWorker.register('/tests/mock-sw.js').catch((error) => console.error('封面 mock 注册失败', error))
}

const defaultConfig = {
  revision: 1,
  schemaVersion: 2,
  apiDomainMigrationPending: false,
  autoLogin: false,
  androidStorageInitialized: true,
  username: '',
  password: '',
  downloadDir: 'D:/模拟下载',
  proxyMode: 'NoProxy',
  proxyHost: '127.0.0.1',
  proxyPort: 7890,
  chapterConcurrency: 3,
  imgConcurrency: 8,
  apiDomainMode: 'Auto',
  customApiDomain: 'fixture.invalid',
  imageDomainMode: 'Domain1',
  customImageDomain: 'fixture.invalid',
  defaultCbzMode: 'merge',
  readingDirection: 'RightToLeft',
  readingMode: 'Paginated',
  keepScreenOn: true,
  volumeKeyPaging: false,
  downloadOnlyWifi: false,
  logLevel: 'INFO',
  imageAutoFailover: true,
  bypassProxyWhenVpn: true,
  networkTimeoutSecs: 20,
  defaultFitMode: 'width',
  readerFullscreen: true,
  invertVolumePaging: false,
  defaultSearchSort: 'Latest',
  defaultSearchLanguage: 'all',
  autoCheckUpdate: true,
}
const config = structuredClone(defaultConfig)
try {
  Object.assign(config, JSON.parse(sessionStorage.getItem('jm-ui-fixture-config') ?? '{}'))
} catch {
  // Ignore malformed session storage in UI fixtures
}
if (androidStorageMock) {
  config.androidStorageInitialized = externalOpenMode !== 'cold'
  config.downloadDir = publicLibraryPath
}
const removedComics = new Set(JSON.parse(sessionStorage.getItem('jm-ui-fixture-removed') ?? '[]'))
const comics = Array.from({ length: 25 }, (_, index) => ({
  id: 1000 + index,
  name: index === 0 ? '山间旅行' : `城市日记 ${index}`,
  author: index === 0 ? ['小林'] : ['小张'],
  tags: index === 0 ? ['Adventure', '风景'] : ['生活'],
  addtime: '',
  description: '界面测试数据',
  total_views: '0',
  likes: '0',
  series_id: '',
  comment_total: '0',
  chapterInfos: [
    {
      chapterId: 2000 + index,
      chapterTitle: '第一章',
      order: 1,
      isDownloaded: true,
      chapterDownloadDir: `D:/模拟下载/${1000 + index}/第一章`,
    },
    {
      chapterId: 3000 + index,
      chapterTitle: '第二章',
      order: 2,
      isDownloaded: index % 3 === 0,
      chapterDownloadDir: index % 3 === 0 ? `D:/模拟下载/${1000 + index}/第二章` : null,
    },
  ],
  works: [],
  actors: [],
  related_list: [],
  liked: false,
  is_favorite: false,
  is_aids: false,
  isDownloaded: true,
  comicDownloadDir: `D:/模拟下载/${1000 + index}`,
}))
const coverColors = ['#a491bc', '#8aaba6', '#bfa093', '#87a0bd', '#b393a1']
function mockImage(title, index, page = false) {
  const color = coverColors[index % coverColors.length]
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${page ? 720 : 240}" height="${page ? 1000 : 320}" viewBox="0 0 240 320"><rect width="240" height="320" fill="${color}"/><circle cx="190" cy="65" r="90" fill="white" opacity=".13"/><path d="M-20 235L100 100L270 300H-20Z" fill="white" opacity=".2"/><path d="M-20 290L130 165L270 340H-20Z" fill="#333" opacity=".12"/><text x="22" y="50" fill="white" font-size="12" font-family="sans-serif">LOCAL READING</text><text x="22" y="252" fill="white" font-size="22" font-family="sans-serif">${title}</text><text x="22" y="281" fill="white" opacity=".65" font-size="11" font-family="sans-serif">一段值得留住的故事</text></svg>`
  return `data:image/svg+xml;base64,${btoa(unescape(encodeURIComponent(svg)))}`
}
comics.forEach((comic, index) => {
  comic.localCoverData = mockImage(comic.name, index)
})
let revision = 3
const transferComic = (comic) => ({ id: comic.id, name: comic.name, comicDownloadDir: config.downloadDir })
const tasks = [
  {
    taskId: 'failed',
    revision: 1,
    state: 'Failed',
    comic: transferComic(comics[0]),
    chapterInfo: comics[0].chapterInfos[0],
    downloadedImgCount: 2,
    totalImgCount: 5,
    stage: 'downloading',
    attempts: 3,
    failure: {
      kind: 'network',
      message: '总共有 5 张图片，但只下载了 2 张。第 3 张图片读取超时，请检查网络或线路后重试。',
      retryable: true,
      stage: 'downloading',
      attempts: 3,
      line: 'img.fixture.invalid',
      at: 1,
    },
    imageFailures: [{ kind: 'network', count: 3 }],
    errorMessage: '总共有 5 张图片，但只下载了 2 张。第 3 张图片读取超时，请检查网络或线路后重试。',
  },
  {
    taskId: 'paused',
    revision: 2,
    state: 'Paused',
    comic: transferComic(comics[1]),
    chapterInfo: comics[1].chapterInfos[0],
    downloadedImgCount: 0,
    totalImgCount: 0,
    stage: 'queued',
    attempts: 1,
    failure: null,
    imageFailures: [],
    errorMessage: null,
  },
]
// ?signed-in=0 可查看未登录的「我的」页；默认展示已登录形态
const signedIn = query.get('signed-in') !== '0'
const fixtureProfile = {
  uid: '245871',
  username: '山间读者',
  email: '',
  emailverified: '',
  photo: mockImage('读者', 1, true),
  fname: '',
  gender: '',
  message: null,
  coin: 12840,
  album_favorites: 36,
  s: '',
  level_name: 'Lv.6',
  level: 6,
  nextLevelExp: 4200,
  exp: '2860',
  expPercent: 68,
  album_favorites_max: 500,
  ad_free: true,
  charge: '',
  jar: '',
  invitation_qrcode: '',
  invitation_url: '',
  invited_cnt: '0',
}
// 当月日历：1 号前补空位，1–9 号已签 7 天、漏签 2 天，之后为未结算
const fixtureCheckIn = {
  dailyId: 1,
  eventName: '每日签到',
  currentProgress: '42.86%',
  threeDaysCoin: '30',
  threeDaysExp: '15',
  sevenDaysCoin: '80',
  sevenDaysExp: '40',
  record: [
    [
      ...Array.from({ length: 8 }, (_, index) => ({
        date: String(index + 1),
        signed: index === 3 || index === 6 ? false : true,
        bonus: index === 2 || index === 6,
      })),
      ...Array.from({ length: 14 }, (_, index) => ({ date: String(index + 9), signed: null, bonus: index === 4 })),
    ],
  ],
  signedDays: 6,
  elapsedDays: 8,
}

const listeners = new Map()
// 与 ui.html 中的 Tauri 事件表同构：event -> eventId -> { handlerId }，供 unregisterListener 清理。
const eventListeners = (window.__TAURI_EVENT_LISTENERS__ ??= Object.create(null))
let listenerId = 0
function emitEvent(eventName, payload) {
  for (const listener of Object.values(eventListeners[eventName] ?? {})) {
    if (window.__TAURI_INTERNALS__.callbacks.has(listener.handlerId)) {
      window.__TAURI_INTERNALS__.runCallback(listener.handlerId, {
        event: eventName,
        id: 0,
        payload,
      })
    }
  }
}
const networkState = { vpn: false, metered: false, networkKey: 'wifi:mock' }
// 控制台可调用 __uiFixtureSetNetwork({ vpn: true }) 模拟原生推送的 VPN/计费网络事件。
window.__uiFixtureSetNetwork = ({ vpn, metered, networkKey } = {}) => {
  if (typeof networkKey === 'string') networkState.networkKey = networkKey
  if (typeof metered === 'boolean') {
    networkState.metered = metered
    window.dispatchEvent(new CustomEvent('jm-network-metered', { detail: metered }))
  }
  if (typeof vpn === 'boolean') {
    networkState.vpn = vpn
    window.dispatchEvent(
      new CustomEvent('jm-network-vpn', { detail: { active: vpn, networkKey: networkState.networkKey } }),
    )
  }
}
const pendingExternalFiles = []
let externalFileId = 0
let externalOpenReady = false
let externalPageId = null
let allFilesAccess = !androidStorageMock || externalOpenMode === 'manual'
const externalOpenTrace = []
window.__uiFixtureExternalOpenTrace = externalOpenTrace
const importsByRoot = new Map()
const staleImportScan = query.has('stale-import-scan')
let omitImportFromNextScan = false
let latestReaderLocation
let lastScannedIds = []
let cacheCleared = false
let importRootGeneration = 0
let libraryRevision = 0
function trackImportRoot(previousRoot) {
  if (previousRoot !== config.downloadDir) importRootGeneration++
}
let pausedImport
let resumeImport
let pausedPicker
let resumePicker
window.__uiFixturePausePicker = () => {
  pausedPicker = new Promise((resolve) => {
    resumePicker = resolve
  })
}
window.__uiFixtureResumePicker = () => {
  resumePicker?.()
  resumePicker = undefined
  pausedPicker = undefined
}
window.__uiFixturePauseImport = () => {
  pausedImport = new Promise((resolve) => {
    resumeImport = resolve
  })
}
window.__uiFixtureResumeImport = () => {
  resumeImport?.()
  resumeImport = undefined
  pausedImport = undefined
}
window.__uiFixtureChangeLibrary = (downloadDir, notify = true) => {
  const previousRoot = config.downloadDir
  config.downloadDir = downloadDir
  trackImportRoot(previousRoot)
  config.revision++
  if (notify) emitEvent('config-changed-event', { config: structuredClone(config) })
}
const dispatchExternalFile = (detail) =>
  window.dispatchEvent(
    new CustomEvent('jm-open-file', { cancelable: true, detail: { ...detail, pageId: externalPageId } }),
  )
window.__uiFixtureOpenFile = (name = 'travel.cbz') => {
  const id = `open-${++externalFileId}`
  const detail = { id, path: `/data/staging/${id}/${name}` }
  if (externalOpenReady) dispatchExternalFile(detail)
  else pendingExternalFiles.push(detail)
}
const dispatchStoragePermission = () => {
  window.dispatchEvent(
    new CustomEvent('jm-permission-result', { detail: { request: 'storage', granted: allFilesAccess } }),
  )
}
window.__uiFixtureGrantStorage = () => {
  allFilesAccess = true
  dispatchStoragePermission()
}
if (externalOpenMode && externalOpenMode !== 'manual') window.__uiFixtureOpenFile()

if (!window.JmAndroid) {
  window.JmAndroid = {
    libraryPath: () => (androidStorageMock ? privateLibraryPath : config.downloadDir),
    pickDocuments: (requestId, mode) => {
      externalOpenTrace.push({ action: 'pick', requestId, mode })
      const paths =
        mode === 'directory'
          ? [config.downloadDir]
          : mode === 'backup'
            ? ['D:/模拟原文件/joymanga-backup.json']
            : ['D:/模拟原文件/旅行.cbz']
      void Promise.resolve(pausedPicker).then(() => {
        window.dispatchEvent(new CustomEvent('jm-mobile-result', { detail: { requestId, paths } }))
      })
    },
    discardImports: (id) => externalOpenTrace.push({ action: 'discard', id }),
    exportDocuments: (requestId) => {
      setTimeout(() => {
        window.dispatchEvent(new CustomEvent('jm-mobile-result', { detail: { requestId, exported: 1 } }))
      }, 0)
    },
    downloadStatus: () => {},
    downloadStatusWithCompletion: () => {},
    exitApp: () => {},
    setKeepScreenOn: () => {},
    setImmersiveMode: () => {},
    requestReaderFocus: () => {},
    setVolumeKeyPaging: () => {},
    downloadsPath: () => (androidStorageMock ? publicLibraryPath : config.downloadDir),
    hasAllFilesAccess: () => allFilesAccess,
    supportsPublicStorage: () => true,
    canWritePublicDownloads: () => true,
    isVpnActive: () => networkState.vpn,
    isMetered: () => networkState.metered,
    networkKey: () => networkState.networkKey,
    networkSnapshot: () =>
      JSON.stringify({ active: networkState.vpn, metered: networkState.metered, networkKey: networkState.networkKey }),
    requestAllFilesAccess: () => setTimeout(dispatchStoragePermission, 0),
    notifyOpenFileReady: () => {
      externalOpenReady = true
      externalOpenTrace.push({ action: 'ready' })
      for (const detail of pendingExternalFiles.splice(0)) dispatchExternalFile(detail)
    },
    notifyOpenFileReadyForPage: (pageId) => {
      externalPageId = pageId
      externalOpenReady = true
      externalOpenTrace.push({ action: 'ready', pageId })
      for (const detail of pendingExternalFiles.splice(0)) dispatchExternalFile(detail)
    },
    inactiveStagingBytes: () => 0,
    clearNativeCache: () => {},
    copyText: () => true,
  }
}

const libraryTagsState = {
  tags: [
    { id: 'tag-must-read', name: '必看', color: 'pink' },
    { id: 'tag-chill', name: '日常治愈', color: 'teal' },
  ],
  comicTags: {
    1000: ['tag-must-read', 'tag-chill'],
    1001: ['tag-chill'],
  },
}

function createSearchFilterFixture() {
  const requests = []
  let pageGate
  let resumePage
  window.__uiFixtureSearchTrace = requests
  window.__uiFixtureHoldSearchPage = () => {
    pageGate = new Promise((resolve) => {
      resumePage = resolve
    })
  }
  window.__uiFixtureResumeSearchPage = () => {
    resumePage?.()
    resumePage = undefined
    pageGate = undefined
  }
  function item(id, name, category, categorySub = null) {
    return {
      id,
      name,
      author: '小林',
      image: '',
      category: { id: null, title: category },
      categorySub: { id: null, title: categorySub },
      liked: false,
      isFavorite: false,
      updateAt: 10000 - id,
      isDownloaded: false,
      comicDownloadDir: '',
    }
  }
  const firstPage = [
    item(2000, '【全彩】【汉化】山间旅行', '冒险', '奇幻'),
    item(2001, '【全彩】【日文】夏の思い出', '冒险'),
    item(2002, '【汉化】普通冒险故事', '冒险'),
    item(2003, '【全彩工作室】【汉化】森林漫步', '—'),
    item(2004, '【全彩】【汉化】校园生活', '校园'),
    ...Array.from({ length: 75 }, (_, index) => item(2005 + index, `【日文】测试单行册 ${index + 1}`, '日常', '日文')),
  ]
  const secondPage = [
    item(2080, '【汉化】【全彩】太空之旅', '科幻', '太空歌剧'),
    item(2081, '【日文】星空の物語', '科幻'),
  ]
  const convertedPage = [
    { ...firstPage[0], category: { id: null, title: '重复副本分类' } },
    item(2200, '【英文】Historical Journey', '历史'),
  ]
  const variant = (searchQuery, content, total, hasMore) => ({ SearchResult: { searchQuery, content, total, hasMore } })
  return async (args) => {
    if (args.originalPage === 2) await pageGate
    const original =
      args.originalPage === null
        ? null
        : variant(
            args.keyword,
            args.originalPage === 1 ? firstPage : secondPage,
            firstPage.length + secondPage.length,
            args.originalPage === 1,
          )
    const converted = args.convertedPage === null ? null : variant('漫畫', convertedPage, convertedPage.length, false)
    return { original, converted, originalError: null, convertedError: null, convertedKeyword: '漫畫', warnings: [] }
  }
}
const searchFixture = searchFilterMock ? createSearchFilterFixture() : null

type FixtureReadingScope = {
  progress: Record<string, Record<string, unknown>>
  bookmarks: Array<{ id: string; comicId?: number; [key: string]: unknown }>
  bookViewers: Record<string, string>
  forgotten: Set<string>
}

const fixtureReadingStore = {
  localStorageMigrated: false,
  legacy: {
    progress: {} as Record<string, Record<string, unknown>>,
    bookmarks: [] as Array<{ id: string; comicId?: number; [key: string]: unknown }>,
    bookViewers: {} as Record<string, string>,
  },
  libraries: new Map<string, FixtureReadingScope>(),
}

function mergeFixtureReadingState(rootKey: string) {
  const scope = fixtureReadingStore.libraries.get(rootKey)
  const isForgotten = (cid: string) => scope?.forgotten.has(cid) ?? false
  const progress: Record<string, Record<string, unknown>> = {}
  for (const [cid, item] of Object.entries(fixtureReadingStore.legacy.progress)) {
    if (!isForgotten(cid)) progress[cid] = structuredClone(item)
  }
  for (const [cid, item] of Object.entries(scope?.progress ?? {})) {
    if (!isForgotten(cid)) progress[cid] = structuredClone(item)
  }
  const seenBookmarks = new Set<string>()
  const bookmarks: Array<{ id: string; comicId?: number; [key: string]: unknown }> = []
  for (const bm of [...(scope?.bookmarks ?? []), ...fixtureReadingStore.legacy.bookmarks]) {
    if (isForgotten(String(bm.comicId)) || seenBookmarks.has(bm.id)) continue
    seenBookmarks.add(bm.id)
    bookmarks.push(structuredClone(bm))
  }
  const bookViewers: Record<string, string> = {}
  for (const [cid, viewer] of Object.entries(fixtureReadingStore.legacy.bookViewers)) {
    if (!isForgotten(cid)) bookViewers[cid] = viewer
  }
  for (const [cid, viewer] of Object.entries(scope?.bookViewers ?? {})) {
    if (!isForgotten(cid)) bookViewers[cid] = viewer
  }
  return {
    version: 1,
    progress,
    bookmarks,
    ...(Object.keys(bookViewers).length > 0 ? { bookViewers } : {}),
  }
}

window.__uiFixtureInvoke = async (command, args) => {
  if (searchFixture && (command === 'search_dual' || command === 'get_comic')) {
    window.__uiFixtureSearchTrace.push({ command, ...args })
    if (command === 'search_dual') return searchFixture(args)
  }
  if (command === 'plugin:event|listen') {
    const id = ++listenerId
    listeners.set(id, args)
    const byEvent = (eventListeners[args.event] ??= Object.create(null))
    byEvent[id] = { target: args.target, handlerId: args.handler }
    return id
  }
  if (command === 'plugin:event|unlisten') {
    const removed = listeners.delete(args.eventId)
    if (args.event) {
      const byEvent = eventListeners[args.event]
      if (byEvent) delete byEvent[args.eventId]
    } else {
      for (const bucket of Object.values(eventListeners)) {
        delete bucket[args.eventId]
      }
    }
    return removed
  }
  if (command === 'plugin:app|version') return appVersion
  if (command === 'fetch_latest_release')
    return {
      tagName: versionTag,
      body: '',
      htmlUrl: releaseUrl,
      assets: [],
    }
  if (command === 'get_library_tags') return structuredClone(libraryTagsState)
  if (command === 'create_library_tag') {
    const id = `tag-${Date.now()}-${Math.random().toString(16).slice(2, 6)}`
    libraryTagsState.tags.push({ id, name: String(args.name ?? '').trim(), color: String(args.color ?? 'pink') })
    return structuredClone(libraryTagsState)
  }
  if (command === 'update_library_tag') {
    const target = libraryTagsState.tags.find((t) => t.id === args.tagId)
    if (target) {
      target.name = String(args.name ?? '').trim()
      target.color = String(args.color ?? target.color)
    }
    return structuredClone(libraryTagsState)
  }
  if (command === 'delete_library_tag') {
    libraryTagsState.tags = libraryTagsState.tags.filter((t) => t.id !== args.tagId)
    for (const [comicId, ids] of Object.entries(libraryTagsState.comicTags)) {
      const next = ids.filter((id) => id !== args.tagId)
      if (next.length > 0) libraryTagsState.comicTags[comicId] = next
      else delete libraryTagsState.comicTags[comicId]
    }
    return structuredClone(libraryTagsState)
  }
  if (command === 'get_reading_state') {
    const rootKey = String(args.libraryRoot ?? config.downloadDir).trim()
    return {
      state: mergeFixtureReadingState(rootKey),
      localStorageMigrated: fixtureReadingStore.localStorageMigrated,
    }
  }
  if (command === 'save_reading_state') {
    const rootKey = String(args.libraryRoot ?? config.downloadDir).trim()
    const incoming = structuredClone(args.state ?? { version: 1, progress: {}, bookmarks: [] })
    const scope = fixtureReadingStore.libraries.get(rootKey) ?? {
      progress: {},
      bookmarks: [],
      bookViewers: {},
      forgotten: new Set<string>(),
    }
    for (const cid of Object.keys(incoming.progress ?? {})) scope.forgotten.delete(cid)
    for (const bm of incoming.bookmarks ?? []) scope.forgotten.delete(String(bm.comicId))
    for (const cid of Object.keys(incoming.bookViewers ?? {})) scope.forgotten.delete(cid)
    for (const forgottenId of args.forgottenComicIds ?? []) {
      const key = String(forgottenId)
      delete incoming.progress?.[key]
      if (Array.isArray(incoming.bookmarks)) {
        incoming.bookmarks = incoming.bookmarks.filter((bm: { comicId?: number }) => String(bm.comicId) !== key)
      }
      if (incoming.bookViewers) delete incoming.bookViewers[key]
      scope.forgotten.add(key)
    }
    scope.progress = incoming.progress ?? {}
    scope.bookmarks = incoming.bookmarks ?? []
    scope.bookViewers = incoming.bookViewers ?? {}
    fixtureReadingStore.libraries.set(rootKey, scope)
    return {
      state: mergeFixtureReadingState(rootKey),
      localStorageMigrated: fixtureReadingStore.localStorageMigrated,
    }
  }
  if (command === 'import_legacy_reading_state') {
    const incoming = structuredClone(args.state ?? { version: 1, progress: {}, bookmarks: [] })
    Object.assign(fixtureReadingStore.legacy.progress, incoming.progress ?? {})
    const seen = new Set(fixtureReadingStore.legacy.bookmarks.map((b: { id: string }) => b.id))
    for (const bm of incoming.bookmarks ?? []) {
      if (!seen.has(bm.id)) {
        seen.add(bm.id)
        fixtureReadingStore.legacy.bookmarks.push(bm)
      }
    }
    Object.assign(fixtureReadingStore.legacy.bookViewers, incoming.bookViewers ?? {})
    fixtureReadingStore.localStorageMigrated = true
    return {
      state: mergeFixtureReadingState(config.downloadDir),
      localStorageMigrated: true,
    }
  }
  if (command === 'set_comic_tags') {
    const removeSet = new Set(args.removeTagIds ?? [])
    for (const comicId of args.comicIds ?? []) {
      const key = String(comicId)
      const current = (libraryTagsState.comicTags[key] ?? []).filter((id) => !removeSet.has(id))
      for (const addId of args.addTagIds ?? []) {
        if (!current.includes(addId)) current.push(addId)
      }
      if (current.length > 0) libraryTagsState.comicTags[key] = current
      else delete libraryTagsState.comicTags[key]
    }
    return structuredClone(libraryTagsState)
  }
  if (command === 'close_reader_archive') return null
  if (command === 'get_config') return structuredClone(config)
  if (command === 'initialize_android_storage') {
    const previousRoot = config.downloadDir
    if (args.expectedRoot != null && args.expectedRoot !== previousRoot) {
      return Promise.reject({ err_title: '更改书库失败', err_message: '当前书库已切换，请重新选择目录' })
    }
    externalOpenTrace.push({ action: 'initialize', libraryDir: args.libraryDir })
    config.revision++
    config.downloadDir = args.libraryDir
    trackImportRoot(previousRoot)
    config.androidStorageInitialized = true
    sessionStorage.setItem('jm-ui-fixture-config', JSON.stringify(config))
    return structuredClone(config)
  }
  if (command === 'get_startup_notices') return []
  // 目录切换只在内存中返回规范路径，不创建或读写真实目录。
  if (command === 'list_directory_entries') return []
  if (command === 'validate_download_dir') return { canonicalPath: args.path }
  // 初始化会读取会话与域名预设，缺任一项整页都会停在「应用初始化失败」。
  if (command === 'get_session') return { sessionEpoch: 1, profile: signedIn ? fixtureProfile : null }
  if (command === 'get_user_profile') return fixtureProfile
  // 「我的」与签到卡需要这些数据才能渲染出已登录形态
  if (command === 'get_daily_check_in') return fixtureCheckIn
  if (command === 'daily_check_in') return { justSigned: false, message: '今日已签到', state: fixtureCheckIn }
  if (command === 'cancel_login' || command === 'logout') return null
  if (command === 'get_api_domain_presets')
    return [
      { mode: 'Domain1', label: '线路 1', domain: 'api.fixture.invalid' },
      { mode: 'Domain2', label: '线路 2', domain: 'api2.fixture.invalid' },
    ]
  if (command === 'get_image_domain_presets')
    return [
      { mode: 'Domain1', label: '官方', domain: 'img.fixture.invalid' },
      { mode: 'Domain2', label: '线路 2', domain: 'fast.fixture.invalid' },
    ]
  // 这些命令在 bindings 里被包成 Result，IPC 返回值就是 data 本身
  if (command === 'get_api_domain_status' || command === 'refresh_api_domains_now')
    return { label: '动态域名', state: 'Passed', elapsedMs: 12, message: '动态域名 4 个已就绪，刚刚更新' }
  if (command === 'check_network')
    return {
      api: { label: '接口线路', state: 'Passed', elapsedMs: 18, message: '接口连通正常（模拟）' },
      image: { label: '图片线路', state: 'Passed', elapsedMs: 24, message: '图片下载正常（模拟）' },
      domain: { label: '域名解析', state: 'Passed', elapsedMs: 9, message: '域名状态正常（模拟）' },
    }
  if (command === 'set_network_metered' || command === 'set_network_vpn' || command === 'cancel_image_speed_test')
    return null
  if (command === 'get_logs_dir_size') return 188743
  if (command === 'get_cache_size') return cacheCleared ? 0 : 2516582
  if (command === 'clear_logs') return null
  if (command === 'clear_cache') {
    cacheCleared = true
    return null
  }
  if (command === 'backup_app_data') return `${config.downloadDir}/joymanga-backup-mock.json`
  if (command === 'restore_app_data')
    return { config: structuredClone(config), readingState: null, archiveIntentsRestored: 0, backupVersion: 2 }
  if (command === 'reset_app_state') {
    const previousRoot = config.downloadDir
    Object.assign(config, structuredClone(defaultConfig), { revision: ++revision })
    trackImportRoot(previousRoot)
    sessionStorage.setItem('jm-ui-fixture-config', JSON.stringify(config))
    return structuredClone(config)
  }
  if (command === 'export_logs')
    return {
      success: true,
      filePath: `${config.downloadDir}/logs/joymanga-diag-mock.json`,
      message: '诊断包已导出（模拟）',
    }
  if (command === 'test_image_download_speed')
    return {
      sampleRequests: 4,
      vpnActive: false,
      best: 'Domain2',
      results: [
        {
          mode: 'Domain2',
          label: '线路 2',
          domain: 'fast.fixture.invalid',
          bytes: 1048576,
          elapsedMs: 320,
          bytesPerSecond: 3276800,
          successfulSamples: 3,
          error: null,
        },
        {
          mode: 'Domain1',
          label: '线路 1',
          domain: 'slow.fixture.invalid',
          bytes: 0,
          elapsedMs: 0,
          bytesPerSecond: null,
          successfulSamples: 0,
          error: '连接超时',
        },
      ],
    }
  if (command === 'get_downloaded_comics') {
    const imported = importsByRoot.get(config.downloadDir)
    const rawComics = !omitImportFromNextScan && imported ? [imported, ...comics] : comics
    omitImportFromNextScan = false
    // 模拟后端复核本批已提交路径后合并目录枚举漏掉的条目。
    const localComics = imported && rawComics === comics ? [imported, ...comics] : rawComics
    const visible = localComics.filter((comic) => !removedComics.has(comic.id))
    lastScannedIds = visible.map((comic) => comic.id)
    externalOpenTrace.push({
      action: 'scan',
      libraryDir: config.downloadDir,
      rawIds: rawComics.map((comic) => comic.id),
      ids: lastScannedIds,
    })
    return { comics: structuredClone(visible), complete: true, root: config.downloadDir, revision: libraryRevision }
  }
  if (command === 'get_archive_snapshot') return { revision: 0, events: [] }
  if (command === 'get_download_tasks') return structuredClone(tasks)
  if (command === 'save_config') {
    const previousRoot = config.downloadDir
    Object.assign(config, structuredClone(args.config))
    trackImportRoot(previousRoot)
    config.revision = (config.revision ?? 0) + 1
    sessionStorage.setItem('jm-ui-fixture-config', JSON.stringify(config))
    // 真实命令返回保存后的配置；前端 applyConfig 依赖它同步权威版本。
    return structuredClone(config)
  }
  if (command === 'get_weekly_info')
    return {
      categories: Array.from({ length: 12 }, (_, index) => ({
        id: String(258 - index),
        time: `2026年第${258 - index}期`,
      })),
      type: [
        { id: 'hanman', title: '韩漫' },
        { id: 'manga', title: '日漫' },
      ],
    }
  if (command === 'get_weekly')
    return {
      total: comics.length,
      list: comics.map((comic) => ({
        id: comic.id,
        name: comic.name,
        author: comic.author.join('、'),
        description: '',
        image: '',
        category: { title: '模拟分类' },
        category_sub: { title: '日常' },
        liked: false,
        is_favorite: false,
        update_at: 0,
        is_downloaded: true,
        comic_download_dir: comic.comicDownloadDir,
      })),
    }
  if (command === 'remove_library_comic') {
    if (args.expectedRoot !== config.downloadDir) {
      throw { err_title: '移除漫画失败', err_message: '书库目录已切换，请重新选择要删除的漫画', kind: 'Unknown' }
    }
    removedComics.add(args.comicId)
    sessionStorage.setItem('jm-ui-fixture-removed', JSON.stringify([...removedComics]))
    return null
  }
  if (command === 'login') return { profile: fixtureProfile, sessionEpoch: 2, switchedApiDomainMode: null }
  // 简繁双变体搜索：原文命中全部条目，繁体变体只命中奇数条目（用于核对去重与语言筛选）。
  if (command === 'search_dual') {
    const keyword = String(args.keyword ?? '')
    const traditional = keyword.replace(
      /[汉画龙东后发]/g,
      (char) => ({ 汉: '漢', 画: '畫', 龙: '龍', 东: '東', 后: '後', 发: '發' })[char],
    )
    const convertedKeyword = traditional !== keyword ? traditional : null
    const searchLanguages = [
      { id: 'chinese', title: '汉化', mark: '汉化' },
      { id: 'japanese', title: '日语', mark: '日文' },
      { id: 'english', title: '英文', mark: '英文' },
      { id: 'korean', title: '韩语', mark: '韩文' },
    ]
    const toItem = (comic, index, suffix) => {
      const language = searchLanguages[index % searchLanguages.length]
      const colorMark = index % 5 === 0 ? '【全彩】' : ''
      return {
        id: comic.id,
        name: `${colorMark}【${language.mark}】${comic.name}${suffix}`,
        author: comic.author.join('、'),
        image: '',
        category: { title: '模拟分类' },
        categorySub: { id: language.id, title: language.title },
        liked: false,
        isFavorite: false,
        updateAt: index,
        isDownloaded: true,
        comicDownloadDir: comic.comicDownloadDir,
      }
    }
    return {
      original: {
        SearchResult: {
          searchQuery: keyword,
          total: comics.length,
          hasMore: false,
          content: comics
            .map((comic, index) => toItem(comic, index, ''))
            .filter(
              (item) =>
                !keyword ||
                !comics.some((c) => c.name.includes(keyword)) ||
                item.name.includes(keyword) ||
                item.author.includes(keyword),
            ),
        },
      },
      originalError: null,
      converted:
        convertedKeyword === null
          ? null
          : {
              SearchResult: {
                searchQuery: convertedKeyword,
                total: 13,
                hasMore: false,
                content: comics
                  .filter((_, index) => index % 2 === 1)
                  .map((comic, index) => toItem(comic, index * 2 + 1, '')),
              },
            },
      convertedError: null,
      convertedKeyword,
      warnings: convertedKeyword === null ? [] : ['已按简体与繁体两种写法取回结果，重复作品只保留一次。'],
    }
  }
  if (command === 'diagnose_library') return { kind: 'Empty', message: '书库目录为空，先下载或导入漫画。', skipped: [] }
  if (command === 'get_favorite_folder')
    return {
      folderList: [],
      total: 1,
      count: 20,
      list: [
        {
          id: comics[0].id,
          name: comics[0].name,
          author: comics[0].author.join('、'),
          category: { title: '模拟分类' },
          categorySub: { title: '' },
          isDownloaded: true,
          comicDownloadDir: comics[0].comicDownloadDir,
        },
      ],
    }
  if (command === 'get_comic') {
    const found = comics.find((comic) => comic.id === args.aid)
    return structuredClone(found ?? { ...comics[0], id: args.aid, name: `模拟漫画 ${args.aid}` })
  }
  if (command === 'set_favorite_comic') {
    const comic = comics.find((item) => item.id === args.comicId)
    if (comic) comic.is_favorite = Boolean(args.desired)
    const eventPayload = {
      comicId: args.comicId,
      isFavorite: Boolean(args.desired),
      sessionEpoch: args.sessionEpoch,
    }
    emitEvent('favorite-changed-event', eventPayload)
    return eventPayload
  }
  if (command === 'get_chapter_reader_data') {
    externalOpenTrace.push({ action: 'read', ...args })
    const imported = importsByRoot.get(config.downloadDir)
    if (args.readerToken) {
      const location = latestReaderLocation
      if (
        location?.token !== args.readerToken ||
        location.root !== config.downloadDir ||
        location.generation !== importRootGeneration ||
        location.comicId !== args.comicId ||
        removedComics.has(args.comicId)
      ) {
        throw { err_title: '读取本地漫画失败', err_message: '外部阅读位置已失效', kind: 'Unknown' }
      }
    } else if (args.comicId === -100 && !lastScannedIds.includes(args.comicId)) {
      throw { err_title: '读取本地漫画失败', err_message: '扫描尚未发现新导入的漫画', kind: 'Unknown' }
    }
    return {
      comicId: args.comicId,
      chapterId: args.chapterId,
      comicTitle:
        (imported?.id === args.comicId ? imported : comics.find((comic) => comic.id === args.comicId))?.name ??
        '模拟漫画',
      chapterTitle: '第一章',
      imagePaths: ['fixture-page-1', 'fixture-page-2', 'fixture-page-3', 'fixture-page-4', 'fixture-page-5'],
      pageSizes: Array.from({ length: 5 }, () => ({ width: 720, height: 1080 })),
      totalImages: 5,
      prevChapter: null,
      nextChapter: null,
    }
  }
  if (command === 'get_reader_image_error') return null
  if (command === 'import_local_comics') {
    const root = config.downloadDir
    const expectedRoot = args.expectedRoot ?? root
    const generation = importRootGeneration
    externalOpenTrace.push({
      action: 'import',
      paths: args.paths,
      expectedRoot,
      libraryDir: root,
      forReading: args.forReading,
    })
    const rejectRootChange = () =>
      Promise.reject({ err_title: '导入失败', err_message: '书库位置已变化，请重新选择文件' })
    if (expectedRoot !== root) return rejectRootChange()
    await pausedImport
    if (config.downloadDir !== root || importRootGeneration !== generation) return rejectRootChange()
    if (args.paths.some((path) => path.endsWith('/corrupt.cbz'))) {
      return { imported: 0, skipped: 0, errors: ['无效的 CBZ'], comicIds: [] }
    }
    removedComics.delete(-100)
    const existing = importsByRoot.get(root)
    const archivePath = `${root}/本地导入/local-100/book.cbz`
    const book = existing ?? {
      ...structuredClone(comics[0]),
      id: -100,
      name: '导入的旅行漫画',
      comicDownloadDir: archivePath,
      chapterInfos: [
        { chapterId: -101, chapterTitle: '第一章', order: 1, isDownloaded: true, chapterDownloadDir: archivePath },
      ],
    }
    if (!existing) {
      importsByRoot.set(root, book)
      omitImportFromNextScan = staleImportScan
      externalOpenTrace.push({ action: 'commit', libraryDir: root })
    }
    const report = { imported: existing ? 0 : 1, skipped: existing ? 1 : 0, errors: [], comicIds: [book.id] }
    emitEvent('library-imports-committed-event', { root, revision: ++libraryRevision })
    if (!args.forReading) return report
    const readerTarget = {
      token: `reader-${externalOpenTrace.length}`,
      comicId: book.id,
      comicTitle: book.name,
      chapterIds: book.chapterInfos.map((chapter) => chapter.chapterId),
    }
    latestReaderLocation = { token: readerTarget.token, root, generation, comicId: book.id }
    return { ...report, readerTarget }
  }
  if (command === 'promote_comic_archive') {
    if (args.expectedRoot !== config.downloadDir) {
      throw { err_title: '整本整理失败', err_message: '书库目录已切换，请重新选择要整理的漫画', kind: 'Unknown' }
    }
    return null
  }
  if (command === 'download_comic' || command === 'download_all_favorites') return null
  if (command === 'create_download_tasks') {
    for (const chapterId of args.chapterIds) {
      await window.__uiFixtureInvoke('create_download_task', { ...args, chapterId })
    }
    return { created: args.chapterIds.length, skipped: 0, failed: [] }
  }
  if (command === 'create_download_task' || command === 'retry_download_task') {
    let task = tasks.find((item) => item.chapterInfo.chapterId === args.chapterId)
    if (task) {
      task.taskId = 'task-' + args.chapterId + '-' + revision
      task.state = 'Pending'
      task.errorMessage = null
      task.stage = 'queued'
      task.failure = null
      task.attempts = 1
      task.imageFailures = []
      task.revision = ++revision
    } else {
      const sourceComic =
        args.comic ?? comics.find((item) => item.chapterInfos.some((c) => c.chapterId === args.chapterId)) ?? comics[0]
      const chapterInfo = sourceComic.chapterInfos?.find((c) => c.chapterId === args.chapterId) ?? {
        chapterId: args.chapterId,
        chapterTitle: '第一章',
        order: 1,
        isDownloaded: false,
        chapterDownloadDir: null,
      }
      task = {
        taskId: `task-${args.chapterId}`,
        revision: ++revision,
        state: 'Pending',
        comic: transferComic(sourceComic),
        chapterInfo: structuredClone(chapterInfo),
        downloadedImgCount: 0,
        totalImgCount: 5,
        stage: 'queued',
        attempts: 1,
        failure: null,
        imageFailures: [],
        errorMessage: null,
      }
      tasks.push(task)
    }
    emitEvent('download-task-event', { event: 'Create', data: structuredClone(task) })
    return null
  }
  if (['pause_download_task', 'resume_download_task', 'cancel_download_task'].includes(command)) {
    const task = tasks.find((item) => item.chapterInfo.chapterId === args.chapterId)
    if (!task || task.taskId !== args.taskId || task.comic.comicDownloadDir !== config.downloadDir)
      throw new Error('模拟任务已失效')
    task.state =
      command === 'cancel_download_task' ? 'Cancelled' : command === 'pause_download_task' ? 'Paused' : 'Pending'
    task.errorMessage = null
    task.stage = 'queued'
    task.failure = null
    task.attempts = 1
    task.imageFailures = []
    task.revision = ++revision
    emitEvent('download-task-event', {
      event: 'Update',
      data: {
        chapterId: task.chapterInfo.chapterId,
        revision: task.revision,
        state: task.state,
        stage: task.stage,
        downloadedImgCount: task.downloadedImgCount,
        totalImgCount: task.totalImgCount,
        failure: task.failure,
        attempts: task.attempts,
        imageFailures: structuredClone(task.imageFailures),
        errorMessage: task.errorMessage,
      },
    })
    return null
  }
  throw new Error(`测试页面未模拟此操作：${command}`)
}
const pinia = createPinia()
// 初始页可用 ?tab=settings 之类的查询参数指定，方便逐个页面截图核对
const initialTab = query.get('tab')
const store = useStore(pinia)
store.currentTabName = ['search', 'favorite', 'downloaded', 'account', 'settings'].includes(initialTab ?? '')
  ? initialTab
  : 'downloaded'
// ?comic=1000 直接打开章节详情页，方便核对详情页头与章节列表
const initialComicId = Number(query.get('comic'))
if (Number.isSafeInteger(initialComicId) && initialComicId > 0) {
  const comic = comics.find((item) => item.id === initialComicId) ?? comics[0]
  store.showComic(comic, false)
}
// 测试 WebView 冷启动时，先准备 UA 与原生桥，再加载 App 及环境检测模块。
void import('../src/App.vue').then(({ default: App }) => createApp(App).use(pinia).use(installJmUi).mount('#app'))
