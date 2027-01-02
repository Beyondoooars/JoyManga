<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, onUnmounted, ref, useTemplateRef, watch } from 'vue'
import {
  commands,
  type ChapterReaderData,
  type ChapterNavInfo,
  type ReadingDirection,
  type ReadingMode,
} from '../bindings.ts'
import { useStore } from '../store.ts'
import ReaderPageGrid from './ReaderPageGrid.vue'
import { getErrorMessage } from '../utils/errors.ts'
import { imageUrlFor } from '../utils/imageCache.ts'
import { bookmarkId, type BookViewer, type ReadingBookmark, type ReadingProgress } from '../utils/readingState.ts'
import JmIcon from '../components/JmIcon.vue'
import { JmButton, JmSlider, JmSpin, JmSwitch } from '../ui/index.ts'
import { useBackHandler } from '../composables/useAndroidBack.ts'
import { isAndroid } from '../composables/useIsMobile.ts'
import {
  onVolumeKeyPage,
  requestAndroidReaderFocus,
  setImmersiveMode,
  setKeepScreenOn,
  setVolumeKeyPaging,
} from '../utils/androidStorage.ts'
import { isTauriRuntime } from '../utils/runtime.ts'
import { pageActionForTapZone, pageActionForKey, type PageAction } from '../utils/readerNav.ts'
import { FIT_MODE_LABELS, type FitMode } from '../utils/readerZoom.ts'
import { useReaderScroll } from '../composables/useReaderScroll.ts'
import { useReaderTransform } from '../composables/useReaderTransform.ts'

const store = useStore()

const hudVisible = ref(true)

// 全屏：进入阅读器按全局默认配置决定是否沉浸式全屏，头部按钮可临时切换
const fullscreen = ref(store.config?.readerFullscreen ?? true)

function applyFullscreen() {
  setImmersiveMode(fullscreen.value)
}

function toggleFullscreen() {
  fullscreen.value = !fullscreen.value
  applyFullscreen()
}

function toggleHud() {
  if (panel.value) {
    panel.value = null
    return
  }
  hudVisible.value = !hudVisible.value
}

useBackHandler(() => {
  if (panel.value) {
    panel.value = null
    focusReader()
    return true
  }
  store.closeReader()
  return true
}, 100)

const loading = ref(false)
const error = ref<string | null>(null)
const chapterData = ref<ChapterReaderData | null>(null)
// 浏览器的图片解码缓存负责内存占用，这里只需记录哪些页编码失败，用于显示重试入口。
const imageErrors = ref<Map<string, string>>(new Map())
// 阅读进度写入防抖（见 saveProgress / flushProgress）
let progressSaveTimer: ReturnType<typeof setTimeout> | undefined
let pendingProgress: ReadingProgress | undefined
const panel = ref<'bookmarks' | 'settings' | 'pages' | null>(null)

function togglePanel(next: NonNullable<typeof panel.value>) {
  resetGestureState()
  panel.value = panel.value === next ? null : next
}

const bookViewerOptions: Array<{ value: BookViewer | 'default'; label: string }> = [
  { value: 'default', label: '跟随全局' },
  { value: 'RightToLeft', label: '右往左' },
  { value: 'LeftToRight', label: '左往右' },
  { value: 'Scroll', label: '上下滚动' },
]

function selectFitMode(mode: FitMode) {
  fitMode.value = mode
  resetZoom()
}
let chapterGeneration = 0

const currentPage = ref(1)
const sliderPage = ref(1)
let sliderCommitTimer: ReturnType<typeof setTimeout> | undefined

function clearSliderCommitTimer() {
  if (sliderCommitTimer !== undefined) {
    clearTimeout(sliderCommitTimer)
    sliderCommitTimer = undefined
  }
}

watch(
  currentPage,
  (page) => {
    clearSliderCommitTimer()
    sliderPage.value = page
  },
  { flush: 'sync' },
)

const bookViewer = computed<BookViewer | 'default'>({
  get: () => store.readingState.bookViewers?.[String(store.activeReaderTarget?.comicId)] ?? 'default',
  set: (mode) => {
    const id = store.activeReaderTarget?.comicId
    if (id !== undefined) store.setBookViewer(id, mode === 'default' ? null : mode)
  },
})
const readingMode = computed<ReadingMode>(() =>
  bookViewer.value === 'default'
    ? (store.config?.readingMode ?? 'Paginated')
    : bookViewer.value === 'Scroll'
      ? 'Scroll'
      : 'Paginated',
)
const readingDirection = computed<ReadingDirection>(() =>
  bookViewer.value === 'RightToLeft' || bookViewer.value === 'LeftToRight'
    ? bookViewer.value
    : (store.config?.readingDirection ?? 'RightToLeft'),
)

const readerWindow = useTemplateRef<HTMLElement>('readerWindow')
let previousFocus: HTMLElement | null = null
const scrollViewer = useTemplateRef<HTMLElement>('scrollViewer')
const viewerBody = useTemplateRef<HTMLElement>('viewerBody')

const {
  scrollPageStyles,
  isScrollPageMounted,
  enterScrollMode,
  leaveScrollMode,
  observeScrollPages,
  scrollToPage,
  cancelScrollSettle,
  onScrollPageImageLoad,
  onScrollPageImageError,
  onScrollTouchStart,
  onScrollTouchEnd,
  onScrollTouchCancel,
  handleScrollViewerClick,
  scrollByViewport,
  resetScrollState,
} = useReaderScroll({
  scrollViewer,
  chapterData,
  currentPage,
  onPageChange: preloadCurrentRange,
  onToggleHud: toggleHud,
  onMarkImageError: markImageError,
  onBoundaryChapter: (direction) => {
    const target = direction === 1 ? chapterData.value?.nextChapter : chapterData.value?.prevChapter
    if (!target) return false
    goToChapter(target, direction === -1 ? Number.MAX_SAFE_INTEGER : undefined)
    return true
  },
})

const preferredFitMode = computed<FitMode>(() => store.config?.defaultFitMode ?? 'width')

const {
  fitMode,
  zoom,
  isInteracting,
  swipeOffsetX,
  isSwipingAnim,
  justSwiped,
  resetZoom,
  onViewerDoubleClick,
  resetGestureState,
  onTouchStart,
  onTouchMove,
  onTouchEnd,
  onTouchCancel,
  handleViewerBodyClick,
} = useReaderTransform({
  viewerBody,
  currentPage,
  readingDirection,
  initialFitMode: preferredFitMode,
  onPageAction: runPageAction,
  onToggleHud: toggleHud,
})

watch(readingMode, (mode) => {
  resetZoom()
  if (mode === 'Scroll') enterScrollMode()
  else leaveScrollMode()
})

const currentImagePath = computed(() => {
  if (!chapterData.value) return null
  return chapterData.value.imagePaths[currentPage.value - 1] ?? null
})

const currentBookmarkId = computed(() =>
  chapterData.value ? bookmarkId(chapterData.value.comicId, chapterData.value.chapterId, currentPage.value) : '',
)
const currentIsBookmarked = computed(() =>
  store.readingState.bookmarks.some((item) => item.id === currentBookmarkId.value),
)
const comicBookmarks = computed(() => {
  const comicId = chapterData.value?.comicId ?? store.activeReaderTarget?.comicId
  if (comicId === undefined) return []
  return store.readingState.bookmarks.filter((item) => item.comicId === comicId)
})

function progressSnapshot(): ReadingProgress | undefined {
  const chapter = chapterData.value
  if (!chapter || loading.value || error.value || chapter.imagePaths.length === 0) return
  return {
    comicId: chapter.comicId,
    chapterId: chapter.chapterId,
    comicTitle: chapter.comicTitle,
    chapterTitle: chapter.chapterTitle,
    page: currentPage.value,
    totalPages: chapter.totalImages,
    updatedAt: Date.now(),
  }
}

function saveProgress() {
  const progress = progressSnapshot()
  if (!progress) return
  // 每次翻页都写会做「排序 1000 条 + 全量 JSON.stringify + 同步 localStorage」，
  // 长阅读时会拖慢翻页。这里防抖 300ms，并在关闭阅读器、切章或页面离开前台时立即落盘。
  pendingProgress = progress
  if (progressSaveTimer !== undefined) clearTimeout(progressSaveTimer)
  progressSaveTimer = setTimeout(flushProgress, 300)
}

/** 立即写入尚未落盘的阅读进度（防抖窗口内的最后一次改动）。 */
function flushProgress() {
  if (progressSaveTimer !== undefined) {
    clearTimeout(progressSaveTimer)
    progressSaveTimer = undefined
  }
  if (pendingProgress) {
    store.saveReadingProgress(pendingProgress)
    pendingProgress = undefined
    void store.flushReadingStateSave()
  }
}

function handleVisibilityChange() {
  if (document.visibilityState === 'hidden') flushProgress()
  else if (document.visibilityState === 'visible') {
    if (store.activeReaderTarget) applyFullscreen()
    focusReader()
  }
}

function toggleCurrentBookmark() {
  const progress = progressSnapshot()
  if (progress) store.toggleReadingBookmark(progress)
}

// 翻页时同步记录待保存的页码，生命周期事件可立即写入；实际落盘仍然防抖。
watch(currentPage, saveProgress, { flush: 'sync' })

/**
 * 页面图片地址：直接交给浏览器按 `jmimg://` 协议加载，由原生/后端返回原始字节。
 *
 * 之前是先 base64 传输再转 Blob URL，一张 2MB 的图在峰值时会同时占用
 * 字符串、二进制和 Blob 三份内存；协议直取只保留浏览器解码后的位图。
 */
function imageSrc(filePath: string): string {
  return imageUrlFor(filePath, imageRetryToken.value.get(filePath) ?? 0)
}

/** 读取失败后点「重新读取」时递增，让 `<img>` 换一个地址重新发起请求。 */
const imageRetryToken = ref<Map<string, number>>(new Map())

function markImageError(filePath: string) {
  if (!chapterData.value?.imagePaths.includes(filePath)) return
  const generation = chapterGeneration
  const retryToken = imageRetryToken.value.get(filePath) ?? 0
  imageErrors.value.set(filePath, '图片无法解码，文件可能已损坏')
  void commands
    .getReaderImageError(filePath)
    .then((detail) => {
      if (!detail) return
      if (generation !== chapterGeneration) return
      if ((imageRetryToken.value.get(filePath) ?? 0) !== retryToken) return
      if (!imageErrors.value.has(filePath)) return
      imageErrors.value.set(filePath, detail)
    })
    .catch((err) => {
      console.error('读取图片错误详情失败', err)
    })
}

function retryImage(filePath: string) {
  imageErrors.value.delete(filePath)
  imageRetryToken.value.set(filePath, (imageRetryToken.value.get(filePath) ?? 0) + 1)
}

/** 相邻页由浏览器在空闲时预取，翻页时通常已经在缓存里（仅单页模式启用，避免与滚动窗口竞争）。 */
const preloadedImages = new Map<string, HTMLImageElement>()

function clearPreloadedImages() {
  for (const img of preloadedImages.values()) {
    img.src = ''
  }
  preloadedImages.clear()
}

function preloadCurrentRange() {
  if (readingMode.value !== 'Paginated') {
    clearPreloadedImages()
    return
  }
  const chapter = chapterData.value
  if (!chapter) return
  const paths = chapter.imagePaths
  const idx = currentPage.value - 1
  const start = Math.max(0, idx - 1)
  const end = Math.min(paths.length, idx + (isAndroid ? 2 : 3))
  const activeUrls = new Set<string>()
  for (let i = start; i < end; i++) {
    if (i === idx) continue
    const src = imageSrc(paths[i])
    activeUrls.add(src)
    if (!preloadedImages.has(src)) {
      const image = new Image()
      image.src = src
      preloadedImages.set(src, image)
    }
  }
  for (const [src, img] of preloadedImages) {
    if (!activeUrls.has(src)) {
      img.src = ''
      preloadedImages.delete(src)
    }
  }
}

async function loadChapter(target: NonNullable<typeof store.activeReaderTarget>) {
  const { comicId, chapterId, page = 1, readerToken } = target
  flushProgress()
  const generation = ++chapterGeneration
  const isCurrent = () => generation === chapterGeneration && store.activeReaderTarget === target
  loading.value = true
  error.value = null
  // 换章时上一章的纠偏目标、观察器与手势状态已失效，统一清理
  resetScrollState(true)
  clearSliderCommitTimer()
  clearPreloadedImages()
  panel.value = null
  resetZoom()
  resetGestureState()
  currentPage.value = 1
  imageErrors.value.clear()
  imageRetryToken.value.clear()
  chapterData.value = null

  try {
    const res = await commands.getChapterReaderData(comicId, chapterId, readerToken ?? null)
    if (!isCurrent()) return
    if (res.status === 'ok') {
      chapterData.value = res.data
      currentPage.value = Math.max(1, Math.min(page, res.data.totalImages))
      if (res.data.imagePaths.length === 0) {
        // 空章节给出明确提示，避免阅读区一片空白且无任何说明
        error.value = '本章没有可显示的图片，文件可能不完整'
      } else {
        preloadCurrentRange()
      }
    } else {
      error.value = `${res.error.err_title}：${res.error.err_message}`
    }
  } catch (err) {
    if (isCurrent()) error.value = `加载章节数据失败：${getErrorMessage(err)}`
  } finally {
    if (isCurrent()) {
      loading.value = false
      await nextTick()
      if (isCurrent()) {
        saveProgress()
        // 滚动模式需要等所有页节点渲染完再建立观察器与定位
        if (readingMode.value === 'Scroll') {
          observeScrollPages()
          scrollToPage(currentPage.value)
        }
      }
    }
  }
}

function retryChapter() {
  const target = store.activeReaderTarget
  if (target) void loadChapter(target)
}

function goToPage(page: number) {
  if (!chapterData.value) return
  currentPage.value = Math.max(1, Math.min(page, chapterData.value.totalImages))
  preloadCurrentRange()
  // 滚动模式下页码滑块/书签跳转要等 DOM 更新后再将对应页滚进视野
  if (readingMode.value === 'Scroll') {
    const targetPage = currentPage.value
    void nextTick(() => {
      if (readingMode.value === 'Scroll') scrollToPage(targetPage)
    })
  }
}

function jumpToBookmark(bookmark: ReadingBookmark) {
  panel.value = null
  if (
    chapterData.value &&
    chapterData.value.comicId === bookmark.comicId &&
    chapterData.value.chapterId === bookmark.chapterId
  ) {
    goToPage(bookmark.page)
    return
  }
  const target = store.activeReaderTarget
  const token = target?.comicId === bookmark.comicId ? target.readerToken : undefined
  store.openReader(bookmark.comicId, bookmark.chapterId, bookmark.comicTitle, bookmark.page, token)
}

function selectPreview(page: number) {
  goToPage(page)
  panel.value = null
  focusReader()
}

function onSliderUpdate(page: number) {
  sliderPage.value = page
  clearSliderCommitTimer()
  if (Math.abs(page - currentPage.value) <= 1) {
    goToPage(page)
    return
  }
  sliderCommitTimer = setTimeout(() => {
    sliderCommitTimer = undefined
    goToPage(sliderPage.value)
  }, 80)
}

function prevPage() {
  if (currentPage.value > 1) {
    goToPage(currentPage.value - 1)
  } else if (chapterData.value?.prevChapter) {
    goToChapter(chapterData.value.prevChapter, Number.MAX_SAFE_INTEGER)
  }
}

function nextPage() {
  if (!chapterData.value) return
  if (currentPage.value + 1 <= chapterData.value.totalImages) {
    goToPage(currentPage.value + 1)
  } else if (chapterData.value.nextChapter) {
    goToChapter(chapterData.value.nextChapter)
  }
}

function goToChapter(nav: ChapterNavInfo, targetPage?: number) {
  if (!chapterData.value) return
  const target = store.activeReaderTarget
  const token = target?.comicId === chapterData.value.comicId ? target.readerToken : undefined
  store.openReader(chapterData.value.comicId, nav.chapterId, chapterData.value.comicTitle, targetPage, token)
}

let keepScreenOnWatch: (() => void) | undefined
let volumeKeyWatch: (() => void) | undefined
let unsubscribeVolumeKeys: (() => void) | undefined

function runPageAction(action: PageAction): void {
  if (panel.value) return
  // 滚动模式下「上一页/下一页」是滚动一屏，而不是切换单页显示
  if (readingMode.value === 'Scroll') {
    scrollByViewport(action === 'next' ? 1 : -1)
    return
  }
  if (action === 'next') nextPage()
  else prevPage()
}

function tapLeft(): void {
  runPageAction(pageActionForTapZone('left'))
}

function tapRight(): void {
  runPageAction(pageActionForTapZone('right'))
}

function usesOwnPageKeys(target: HTMLElement | null) {
  return (
    target?.isContentEditable ||
    !!target?.closest?.(
      'input, textarea, select, .jm-ui-slider, [role="slider"], [role="textbox"], [role="combobox"], [role="spinbutton"]',
    )
  )
}

function focusReader(entering = false) {
  const reader = readerWindow.value
  if (!reader || !store.activeReaderTarget || document.visibilityState !== 'visible') return
  // 元素焦点和 Android 的 WebView 焦点分别补齐，原生端会保留已有焦点。
  try {
    requestAndroidReaderFocus()
  } catch (error) {
    console.error('请求阅读器原生焦点失败', error)
  }
  const active = document.activeElement as HTMLElement | null
  if (active && active !== document.body && active !== document.documentElement) {
    // 打开后保留阅读控件或输入焦点。切章和回到前台时只补空缺焦点。
    if (!entering || reader.contains(active) || usesOwnPageKeys(active)) return
    previousFocus = active
  }
  reader.focus({ preventScroll: true })
}

watch(
  loading,
  (isLoading) => {
    if (!isLoading) focusReader()
  },
  { flush: 'post' },
)

function handleKeyDown(e: KeyboardEvent) {
  if (!store.activeReaderTarget || e.defaultPrevented || e.isComposing || e.ctrlKey || e.metaKey || e.altKey) return
  const target = e.target as HTMLElement | null
  if (usesOwnPageKeys(target) || (e.key === ' ' && target?.closest?.('button, [role="button"], summary'))) return
  const action = pageActionForKey(e.key)
  if (!action) return
  // 空格/PageDown/PageUp 会滚动页面，必须阻止默认行为
  if (e.key === ' ' || e.key === 'PageDown' || e.key === 'PageUp') e.preventDefault()
  runPageAction(action)
}

watch(
  () => store.activeReaderTarget,
  (target, previous) => {
    if (target) {
      if (!previous) {
        fullscreen.value = store.config?.readerFullscreen ?? true
        fitMode.value = store.config?.defaultFitMode ?? 'width'
        applyFullscreen()
      }
      loadChapter(target)
    } else {
      flushProgress()
      chapterGeneration++
      resetScrollState(true)
      clearSliderCommitTimer()
      clearPreloadedImages()
      panel.value = null
      resetZoom()
      resetGestureState()
      imageErrors.value.clear()
      imageRetryToken.value.clear()
      chapterData.value = null
    }
  },
  { immediate: true },
)

onMounted(() => {
  window.addEventListener('keydown', handleKeyDown)
  document.addEventListener('visibilitychange', handleVisibilityChange)
  window.addEventListener('pagehide', flushProgress)
  // 阅读器打开即保持常亮（可在设置关闭）；音量键仅 Android 生效
  keepScreenOnWatch = watch(
    () => [store.config?.keepScreenOn ?? true, Boolean(store.activeReaderTarget)] as const,
    ([keepScreenOn, reading]) => setKeepScreenOn(keepScreenOn && reading),
    { immediate: true },
  )
  volumeKeyWatch = watch(
    () =>
      [
        store.config?.volumeKeyPaging ?? false,
        Boolean(store.activeReaderTarget) && panel.value === null && !loading.value && !error.value,
      ] as const,
    ([enabled, active]) => setVolumeKeyPaging(enabled && active),
    { immediate: true },
  )
  // 阅读器一打开就按配置应用全屏状态；退出时必须恢复系统栏
  applyFullscreen()
  focusReader(true)
  unsubscribeVolumeKeys = onVolumeKeyPage((action) => {
    const effective = store.config?.invertVolumePaging ? (action === 'next' ? 'prev' : 'next') : action
    runPageAction(effective)
  })
})

onBeforeUnmount(() => {
  if (previousFocus?.isConnected && readerWindow.value?.contains(document.activeElement)) {
    previousFocus.focus({ preventScroll: true })
  }
})

onUnmounted(() => {
  flushProgress()
  keepScreenOnWatch?.()
  keepScreenOnWatch = undefined
  volumeKeyWatch?.()
  volumeKeyWatch = undefined
  setKeepScreenOn(false)
  // 退出阅读器恢复系统栏
  setImmersiveMode(false)
  resetScrollState(true)
  clearSliderCommitTimer()
  clearPreloadedImages()
  resetGestureState()
  setVolumeKeyPaging(false)
  unsubscribeVolumeKeys?.()
  unsubscribeVolumeKeys = undefined
  chapterGeneration++
  window.removeEventListener('keydown', handleKeyDown)
  document.removeEventListener('visibilitychange', handleVisibilityChange)
  window.removeEventListener('pagehide', flushProgress)
  imageErrors.value.clear()
  imageRetryToken.value.clear()
  chapterData.value = null
  if (isTauriRuntime() && typeof commands.closeReaderArchive === 'function') {
    void Promise.resolve(commands.closeReaderArchive()).catch(() => {})
  }
})
</script>

<template>
  <div class="reader-backdrop" @click="store.closeReader">
    <div ref="readerWindow" class="reader-window maximized" tabindex="-1" @click.stop>
      <!-- Window Header (悬浮叠层：显隐不挤压漫画正文高度) -->
      <header class="reader-header" :class="{ 'is-hidden': !hudVisible }">
        <div class="header-title">
          <span class="comic-name" :title="chapterData?.comicTitle || store.activeReaderTarget?.comicTitle">
            {{ chapterData?.comicTitle || store.activeReaderTarget?.comicTitle || '漫画阅读器' }}
          </span>
          <span class="chapter-name" v-if="chapterData" :title="chapterData.chapterTitle">
            · {{ chapterData.chapterTitle }}
          </span>
        </div>

        <div class="header-actions">
          <button
            type="button"
            :class="['action-btn', { active: currentIsBookmarked }]"
            :title="currentIsBookmarked ? '移除当前页书签' : '添加当前页书签'"
            :aria-label="currentIsBookmarked ? '移除当前页书签' : '添加当前页书签'"
            :aria-pressed="currentIsBookmarked"
            @click="toggleCurrentBookmark">
            <JmIcon name="bookmark" :size="18" :variant="currentIsBookmarked ? 'solid' : 'outline'" />
          </button>
          <button
            type="button"
            :class="['action-btn', { active: panel === 'bookmarks' }]"
            title="查看本书书签"
            aria-label="查看本书书签"
            :aria-expanded="panel === 'bookmarks'"
            @click="togglePanel('bookmarks')">
            <JmIcon name="list" :size="18" />
          </button>

          <button
            type="button"
            :class="['action-btn', { active: panel === 'settings' }]"
            title="阅读设置"
            aria-label="阅读设置"
            :aria-expanded="panel === 'settings'"
            @click="togglePanel('settings')">
            <JmIcon name="sliders" :size="18" />
          </button>

          <button
            type="button"
            :class="['action-btn', { active: fullscreen }]"
            :title="fullscreen ? '退出全屏' : '全屏阅读'"
            :aria-label="fullscreen ? '退出全屏' : '全屏阅读'"
            :aria-pressed="fullscreen"
            @click="toggleFullscreen">
            <JmIcon :name="fullscreen ? 'minimize' : 'maximize'" :size="18" />
          </button>

          <button
            type="button"
            class="action-btn close-btn"
            title="关闭"
            aria-label="关闭阅读器"
            @click="store.closeReader">
            <JmIcon name="close" :size="18" />
          </button>
        </div>
      </header>

      <!-- Viewer Body -->
      <div v-if="store.readingPersistenceError" class="reading-notice" role="alert">
        {{ store.readingPersistenceError }}
      </div>
      <aside v-if="panel === 'bookmarks'" class="reader-bookmarks">
        <div class="bookmark-heading">
          书签
          <span v-if="comicBookmarks.length">{{ comicBookmarks.length }}</span>
        </div>
        <p v-if="!comicBookmarks.length">暂无书签</p>
        <div v-for="bookmark in comicBookmarks" :key="bookmark.id" class="bookmark-row">
          <button type="button" @click="jumpToBookmark(bookmark)">
            {{ bookmark.chapterTitle }} · P{{ bookmark.page }}
          </button>
          <button
            type="button"
            title="删除书签"
            aria-label="删除书签"
            @click="store.removeReadingBookmark(bookmark.id)">
            <JmIcon name="close" :size="14" />
          </button>
        </div>
      </aside>
      <aside v-if="panel === 'settings'" class="reader-bookmarks reader-settings" aria-label="阅读设置">
        <div class="settings-panel-head">
          <strong>阅读设置</strong>
        </div>
        <div class="setting-block">
          <span class="setting-label">阅读方式 · 仅本书</span>
          <div class="setting-grid" role="group" aria-label="本书阅读方式">
            <button
              v-for="opt in bookViewerOptions"
              :key="opt.value"
              type="button"
              class="setting-chip"
              :class="{ 'is-active': bookViewer === opt.value }"
              :aria-pressed="bookViewer === opt.value"
              @click="bookViewer = opt.value">
              {{ opt.label }}
            </button>
          </div>
        </div>
        <div v-if="readingMode === 'Paginated'" class="setting-block">
          <span class="setting-label">图片适配 · 本次阅读</span>
          <div class="setting-grid" role="group" aria-label="图片适配">
            <button
              v-for="(label, mode) in FIT_MODE_LABELS"
              :key="mode"
              type="button"
              class="setting-chip"
              :class="{ 'is-active': fitMode === mode }"
              :aria-pressed="fitMode === mode"
              @click="selectFitMode(mode)">
              {{ label }}
            </button>
          </div>
        </div>
        <div v-if="store.config" class="setting-switch-row">
          <div class="setting-switch-copy">
            <strong>屏幕常亮</strong>
            <span>所有漫画共用，阅读时保持唤醒</span>
          </div>
          <JmSwitch v-model:value="store.config.keepScreenOn" aria-label="屏幕常亮" />
        </div>
      </aside>
      <main class="reader-body">
        <div v-if="loading" class="reader-loading">
          <JmSpin size="large" />
        </div>

        <div v-else-if="error" class="reader-error">
          <p class="reader-error-text">{{ error }}</p>
          <JmButton size="small" type="primary" @click="retryChapter">重试</JmButton>
        </div>

        <template v-else-if="chapterData">
          <!-- 上下滚动模式：整章纵向排列，一次能看多页 -->
          <div
            v-if="readingMode === 'Scroll'"
            ref="scrollViewer"
            class="scroll-viewer"
            @wheel.passive="cancelScrollSettle"
            @touchstart.passive="onScrollTouchStart"
            @touchend="onScrollTouchEnd"
            @touchcancel="onScrollTouchCancel"
            @click="handleScrollViewerClick">
            <div
              v-for="(path, index) in chapterData.imagePaths"
              :key="path"
              :data-page="index + 1"
              :style="scrollPageStyles[index]"
              :class="{ 'page-sized': scrollPageStyles[index] !== undefined }"
              class="scroll-page">
              <div v-if="imageErrors.has(path)" class="image-skeleton image-error">
                <span>P{{ index + 1 }} 读取失败</span>
                <small>{{ imageErrors.get(path) }}</small>
                <JmButton size="small" @click.stop="retryImage(path)">重试</JmButton>
              </div>
              <img
                v-else-if="isScrollPageMounted(index + 1)"
                :src="imageSrc(path)"
                :alt="`第 ${index + 1} 页`"
                class="reader-img"
                @load="onScrollPageImageLoad(index + 1, $event)"
                @error="onScrollPageImageError(index + 1, path)"
                :draggable="false" />
              <div v-else class="scroll-page-placeholder" aria-hidden="true">
                <span>{{ index + 1 }}</span>
              </div>
            </div>
          </div>

          <!-- 单页翻页模式（滑动 / 点击区域 / 键盘） -->
          <div
            v-else
            class="paginated-viewer"
            ref="viewerBody"
            @touchstart="onTouchStart"
            @touchmove="onTouchMove"
            @touchend="onTouchEnd"
            @touchcancel="onTouchCancel">
            <div
              v-show="zoom.scale <= 1.01"
              class="click-zone click-prev"
              @click="!justSwiped && tapLeft()"
              title="上一页 (← / A)">
              <JmIcon name="chevron-left" :size="38" class="zone-icon" />
            </div>

            <div
              class="paginated-content"
              :class="{ animating: isSwipingAnim }"
              :style="swipeOffsetX ? { transform: `translateX(${swipeOffsetX}px)` } : undefined"
              @click="handleViewerBodyClick">
              <div
                class="page-frame"
                :class="[`fit-${fitMode}`, { 'is-interacting': isInteracting }]"
                :style="
                  zoom.scale !== 1 || zoom.offsetX !== 0 || zoom.offsetY !== 0
                    ? { transform: `translate(${zoom.offsetX}px, ${zoom.offsetY}px) scale(${zoom.scale})` }
                    : undefined
                "
                @dblclick.stop="onViewerDoubleClick">
                <div v-if="currentImagePath && imageErrors.has(currentImagePath)" class="image-skeleton image-error">
                  <span>P{{ currentPage }} 读取失败</span>
                  <small>{{ imageErrors.get(currentImagePath) }}</small>
                  <JmButton size="small" @click.stop="retryImage(currentImagePath)">重试</JmButton>
                </div>
                <img
                  v-else-if="currentImagePath"
                  :key="imageSrc(currentImagePath)"
                  :src="imageSrc(currentImagePath)"
                  :alt="`第 ${currentPage} 页`"
                  class="reader-img"
                  @error="markImageError(currentImagePath)"
                  :draggable="false" />
                <div v-else class="image-skeleton">
                  <span>{{ currentPage }}</span>
                </div>
              </div>
            </div>

            <div
              v-show="zoom.scale <= 1.01"
              class="click-zone click-next"
              @click="!justSwiped && tapRight()"
              title="下一页 (→ / D / 空格)">
              <JmIcon name="chevron-right" :size="38" class="zone-icon" />
            </div>
          </div>
        </template>
      </main>

      <ReaderPageGrid
        v-if="panel === 'pages' && chapterData"
        :key="chapterData.chapterId"
        :paths="chapterData.imagePaths"
        :page="currentPage"
        @close="panel = null"
        @select="selectPreview" />

      <!-- Window Footer (悬浮叠层：平板居中悬浮胶囊，手机底栏单手控制) -->
      <footer class="reader-footer" :class="{ 'is-hidden': !hudVisible }">
        <div class="footer-controls">
          <div class="page-slider-area" v-if="chapterData && chapterData.totalImages > 0">
            <button
              type="button"
              class="pager-step-btn"
              title="上一页"
              aria-label="上一页"
              :disabled="currentPage <= 1 && !chapterData.prevChapter"
              @click="prevPage">
              <JmIcon name="chevron-left" :size="15" />
            </button>
            <JmSlider
              v-model:value="sliderPage"
              :min="1"
              :max="chapterData.totalImages"
              :step="1"
              :tooltip="true"
              :format-tooltip="(val: number) => `${val} / ${chapterData?.totalImages || 0}`"
              class="page-slider"
              @update-value="onSliderUpdate" />
            <button
              type="button"
              class="pager-step-btn"
              title="下一页"
              aria-label="下一页"
              :disabled="currentPage >= chapterData.totalImages && !chapterData.nextChapter"
              @click="nextPage">
              <JmIcon name="chevron-right" :size="15" />
            </button>
            <button
              type="button"
              class="page-indicator"
              title="本章页面"
              aria-label="打开本章页面缩略图"
              :aria-expanded="panel === 'pages'"
              @click="togglePanel('pages')">
              <JmIcon name="layout-grid" :size="13" aria-hidden="true" />
              <strong>{{ currentPage }}</strong>
              / {{ chapterData.totalImages }}
            </button>
          </div>
        </div>
      </footer>
    </div>
  </div>
</template>

<style scoped>
.reader-settings {
  display: grid;
  gap: 14px;
}

.settings-panel-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 8px;
}

.settings-panel-head strong {
  color: var(--jm-reader-text);
  font-size: var(--jm-fs-body);
  font-weight: 700;
}

.setting-switch-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding-top: 10px;
  border-top: 1px solid var(--jm-reader-line);
}

.setting-switch-copy {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.setting-switch-copy strong {
  color: var(--jm-reader-text);
  font-size: var(--jm-fs-sm);
  font-weight: 600;
}

.setting-switch-copy span {
  color: var(--jm-reader-text-2);
  font-size: var(--jm-fs-2xs);
}

.setting-block {
  display: grid;
  gap: 8px;
}

.setting-label {
  color: var(--jm-reader-text-2);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
}

.setting-grid {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 6px;
}

.setting-chip {
  min-height: 36px;
  padding: 4px 10px;
  color: var(--jm-reader-text);
  border: 1px solid var(--jm-reader-line);
  border-radius: var(--jm-r-sm);
  background: var(--jm-reader-elevated);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.setting-chip:hover {
  border-color: var(--jm-reader-line-strong);
}

.setting-chip:active {
  transform: scale(0.96);
}

.setting-chip.is-active {
  color: #fff;
  border-color: var(--jm-brand);
  background: rgba(251, 114, 153, 0.22);
}

.reader-bookmarks {
  position: absolute;
  top: calc(56px + env(safe-area-inset-top, 0px));
  right: 12px;
  width: min(320px, calc(100vw - 24px));
  max-height: 54vh;
  overflow: auto;
  padding: 14px 16px;
  background: var(--jm-reader-surface);
  border: 1px solid var(--jm-reader-line-strong);
  border-radius: var(--jm-r-lg);
  z-index: 24;
  box-shadow: 0 18px 44px rgba(0, 0, 0, 0.55);
  animation: reader-pop-in 180ms var(--jm-ease-out);
}

@keyframes reader-pop-in {
  from {
    opacity: 0;
    transform: translateY(-6px) scale(0.97);
  }
}

.bookmark-heading {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  color: var(--jm-reader-text);
  font-size: var(--jm-fs-body);
  font-weight: 700;
}

.bookmark-heading span,
.reader-bookmarks p {
  color: var(--jm-reader-text-2);
  font-size: var(--jm-fs-xs);
  font-variant-numeric: tabular-nums;
}

.reader-bookmarks p {
  margin: 10px 0 0;
}

.bookmark-row {
  display: flex;
  gap: 6px;
  margin-top: 8px;
}

.bookmark-row button {
  color: var(--jm-reader-text);
  border: 1px solid var(--jm-reader-line);
  background: var(--jm-reader-elevated);
  border-radius: var(--jm-r-sm);
  padding: 9px 11px;
  font-size: var(--jm-fs-sm);
  font-variant-numeric: tabular-nums;
  cursor: pointer;
  transition:
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.bookmark-row button:hover {
  border-color: var(--jm-reader-line-strong);
}

.bookmark-row button:active {
  transform: scale(0.98);
}

.bookmark-row button:first-child {
  flex: 1;
  text-align: left;
}

.reading-notice {
  position: absolute;
  top: calc(52px + env(safe-area-inset-top, 0px));
  right: 12px;
  left: 12px;
  z-index: 19;
  color: var(--jm-brand);
  border: 1px solid var(--jm-brand-border);
  border-radius: var(--jm-r-sm);
  background: rgba(25, 27, 32, 0.94);
  padding: 8px 14px;
  font-size: var(--jm-fs-xs);
}

.reader-backdrop {
  position: fixed;
  top: 0;
  right: 0;
  bottom: 0;
  left: 0;
  z-index: 1900;
  background-color: var(--jm-backdrop);
  animation: reader-fade-in 180ms var(--jm-ease-out);
}

@keyframes reader-fade-in {
  from {
    opacity: 0;
  }
}

.reader-window {
  position: fixed;
  z-index: 1901;
  display: flex;
  flex-direction: column;
  background-color: var(--jm-reader-bg);
  color: var(--jm-reader-text);
  border-radius: var(--jm-r-md);
  box-shadow:
    0 20px 60px rgba(0, 0, 0, 0.7),
    0 0 0 1px var(--jm-reader-line);
  overflow: hidden;
  user-select: none;
  animation: reader-fade-in 180ms var(--jm-ease-out);
}

.reader-window.maximized {
  top: 0 !important;
  left: 0 !important;
  width: 100vw !important;
  height: 100vh !important;
  height: 100dvh !important;
  border-radius: 0;
  box-shadow: none;
}

/* Header：绝对定位悬浮叠层，显隐不触发正文重排 */
.reader-header {
  position: absolute;
  top: 0;
  right: 0;
  left: 0;
  z-index: 16;
  height: calc(48px + env(safe-area-inset-top, 0px));
  padding: env(safe-area-inset-top, 0px) 12px 0;
  background-color: var(--jm-reader-bar);
  backdrop-filter: blur(10px);
  border-bottom: 1px solid var(--jm-reader-line);
  display: flex;
  align-items: center;
  justify-content: space-between;
  transition:
    opacity 180ms var(--jm-ease-out),
    transform 180ms var(--jm-ease-out),
    visibility 0s linear 0s;
}

.reader-header.is-hidden {
  opacity: 0;
  transform: translateY(-100%);
  visibility: hidden;
  pointer-events: none;
  transition:
    opacity 180ms var(--jm-ease-out),
    transform 180ms var(--jm-ease-out),
    visibility 0s linear 180ms;
}

.header-title {
  display: flex;
  align-items: baseline;
  gap: 6px;
  font-size: var(--jm-fs-body);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  max-width: 58%;
  min-width: 0;
}

.comic-name {
  font-weight: 600;
  color: var(--jm-reader-text);
  overflow: hidden;
  text-overflow: ellipsis;
  min-width: 0;
}

.chapter-name {
  color: var(--jm-reader-text-2);
  font-size: var(--jm-fs-sm);
  overflow: hidden;
  text-overflow: ellipsis;
  min-width: 0;
}

.header-actions {
  display: flex;
  align-items: center;
  gap: 4px;
  flex-shrink: 0;
}

.action-btn {
  background: transparent;
  border: none;
  color: var(--jm-reader-text-2);
  width: 36px;
  height: 36px;
  padding: 0;
  border-radius: var(--jm-r-sm);
  cursor: pointer;
  display: flex;
  align-items: center;
  justify-content: center;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

@media (pointer: coarse) {
  .action-btn {
    width: 40px;
    height: 40px;
  }
}

.action-btn:hover {
  color: var(--jm-reader-text);
  background-color: var(--jm-reader-hover);
}

.action-btn:active {
  transform: scale(0.92);
}

.action-btn.active {
  color: var(--jm-brand);
  background-color: rgba(251, 114, 153, 0.14);
}

.action-btn.close-btn:hover {
  color: #fff;
  background-color: var(--jm-danger);
}

/* Body */
.reader-body {
  flex: 1 1 0;
  width: 100%;
  height: 100%;
  min-height: 0;
  position: relative;
  /* 翻页热区只在正文内叠放，不能拦截浮层控件的点击。 */
  z-index: 0;
  overflow: hidden;
  display: flex;
  align-items: center;
  justify-content: center;
  background-color: var(--jm-reader-bg);
}

.reader-loading,
.reader-error {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  height: 100%;
  padding: 24px;
}

.reader-error-text {
  margin-bottom: 12px;
  color: var(--jm-danger);
  font-size: var(--jm-fs-body);
  text-align: center;
}

/* Image states */
.reader-img {
  max-width: 100%;
  height: auto;
  object-fit: contain;
  box-shadow: 0 4px 16px rgba(0, 0, 0, 0.4);
}

.image-skeleton {
  width: 100%;
  max-width: 800px;
  height: 480px;
  background-color: var(--jm-reader-surface);
  border-radius: var(--jm-r-sm);
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--jm-reader-text-3);
  font-size: var(--jm-fs-sm);
  font-variant-numeric: tabular-nums;
}

.image-error {
  flex-direction: column;
  gap: 12px;
  padding: 24px;
  box-sizing: border-box;
  color: var(--jm-reader-text);
  border: 1px solid var(--jm-danger-border);
  text-align: center;
}

.image-error small {
  max-width: 100%;
  color: var(--jm-reader-text-2);
  overflow-wrap: anywhere;
}

/* 上下滚动模式 */
.scroll-viewer {
  width: 100%;
  height: 100%;
  overflow-y: auto;
  overflow-x: hidden;
  background-color: var(--jm-reader-bg);
  overscroll-behavior: contain;
  -webkit-overflow-scrolling: touch;
}

.scroll-page {
  display: flex;
  align-items: center;
  justify-content: center;
  margin: 0;
  padding: 0;
}

.scroll-page .reader-img {
  display: block;
  width: 100%;
  max-width: 100%;
  height: auto;
  object-fit: contain;
  box-shadow: none;
}

.scroll-page .image-skeleton {
  width: 100%;
  max-width: none;
}

.scroll-page.page-sized .reader-img,
.scroll-page.page-sized .image-skeleton,
.scroll-page.page-sized .scroll-page-placeholder {
  height: 100%;
  object-fit: contain;
}

.scroll-page.page-sized .scroll-page-placeholder {
  min-height: 0;
}

.scroll-page-placeholder {
  width: 100%;
  min-height: 75vh;
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--jm-reader-text-3);
  font-size: var(--jm-fs-sm);
  font-variant-numeric: tabular-nums;
}

/* Paginated Viewer */
.paginated-viewer {
  width: 100%;
  height: 100%;
  display: flex;
  position: relative;
  align-items: center;
  justify-content: center;
}

.click-zone {
  position: absolute;
  top: 0;
  bottom: 0;
  width: 20%;
  display: flex;
  align-items: center;
  justify-content: center;
  z-index: 20;
  cursor: pointer;
  opacity: 0;
  transition: opacity var(--jm-dur-fast) var(--jm-ease-out);
}

@media (hover: hover) {
  .click-zone:hover {
    opacity: 1;
  }
}

.click-prev {
  left: 0;
  background: linear-gradient(to right, rgba(0, 0, 0, 0.35), transparent);
}

.click-next {
  right: 0;
  background: linear-gradient(to left, rgba(0, 0, 0, 0.35), transparent);
}

.zone-icon {
  color: rgba(255, 255, 255, 0.85);
  background-color: rgba(0, 0, 0, 0.45);
  border-radius: 50%;
  padding: 6px;
}

.paginated-content {
  width: 100%;
  height: 100%;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 0;
  gap: 8px;
  touch-action: none;
  user-select: none;
}

.paginated-content.animating {
  transition: transform var(--jm-dur-base) var(--jm-ease-out);
}

.page-frame {
  width: 100%;
  height: 100%;
  display: flex;
  align-items: center;
  justify-content: center;
  transition: transform var(--jm-dur-fast) var(--jm-ease-out);
  will-change: transform;
}

.page-frame.is-interacting {
  transition: none;
}

.page-frame .reader-img {
  max-height: 100%;
  max-width: 100%;
  object-fit: contain;
}

/* 四种适配模式：模板里用 `fit-${fitMode}` 绑定 */
.page-frame.fit-width .reader-img {
  width: 100%;
  height: auto;
  max-height: none;
}

.page-frame.fit-height .reader-img {
  height: 100%;
  width: auto;
  max-width: none;
}

.page-frame.fit-screen .reader-img {
  width: auto;
  height: auto;
}

.page-frame.fit-original .reader-img {
  width: auto;
  height: auto;
  max-width: none;
  max-height: none;
}

/* Footer：绝对定位悬浮叠层，显隐不触发正文重排 */
.reader-footer {
  position: absolute;
  right: 0;
  bottom: 0;
  left: 0;
  z-index: 16;
  height: calc(54px + env(safe-area-inset-bottom, 0px));
  padding: 0 14px env(safe-area-inset-bottom, 0px);
  background-color: var(--jm-reader-bar);
  backdrop-filter: blur(10px);
  border-top: 1px solid var(--jm-reader-line);
  display: flex;
  flex-direction: column;
  justify-content: center;
  gap: 2px;
  transition:
    opacity 180ms var(--jm-ease-out),
    transform 180ms var(--jm-ease-out),
    visibility 0s linear 0s;
}

.reader-footer.is-hidden {
  opacity: 0;
  transform: translateY(100%);
  visibility: hidden;
  pointer-events: none;
  transition:
    opacity 180ms var(--jm-ease-out),
    transform 180ms var(--jm-ease-out),
    visibility 0s linear 180ms;
}

.footer-controls {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 12px;
}

.page-slider-area {
  flex: 1 1 0;
  max-width: 520px;
  display: flex;
  align-items: center;
  gap: 12px;
  margin: 0 auto;
}

.page-slider {
  flex: 1 1 0;
  touch-action: none;
}

.setting-switch-row :deep(.jm-ui-switch:not(.is-checked)) {
  background: rgba(255, 255, 255, 0.22);
}

.image-error :deep(.jm-ui-btn--default) {
  color: var(--jm-reader-text);
  border-color: var(--jm-reader-line-strong);
  background: var(--jm-reader-elevated);
}

.image-error :deep(.jm-ui-btn--default:hover:not(:disabled)) {
  border-color: var(--jm-brand-border);
  background: var(--jm-reader-hover);
}

.page-slider :deep(.jm-ui-slider__rail) {
  height: 6px;
  border-radius: 3px;
  background-color: rgba(255, 255, 255, 0.16);
}

.page-slider :deep(.jm-ui-slider__fill) {
  background-color: var(--jm-brand);
}

.page-slider :deep(.jm-ui-slider__thumb) {
  width: 18px;
  height: 18px;
  border: 2px solid #fff;
  background-color: var(--jm-brand);
  box-shadow: 0 0 6px rgba(0, 0, 0, 0.5);
  transition:
    transform var(--jm-dur-fast) var(--jm-ease-out),
    box-shadow var(--jm-dur-fast) var(--jm-ease-out);
}

.page-slider:hover:not(.is-disabled) :deep(.jm-ui-slider__thumb),
.page-slider.is-dragging :deep(.jm-ui-slider__thumb) {
  transform: translate(-50%, -50%) scale(1.2);
  box-shadow:
    0 0 0 6px rgba(251, 114, 153, 0.24),
    0 0 10px rgba(251, 114, 153, 0.75);
}

.page-indicator {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  min-height: 36px;
  padding: 0 10px;
  background: var(--jm-reader-elevated);
  border: 1px solid var(--jm-reader-line);
  border-radius: var(--jm-r-pill);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  color: var(--jm-reader-text-2);
  white-space: nowrap;
  cursor: pointer;
  transition:
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.page-indicator:hover {
  border-color: var(--jm-reader-line-strong);
  color: var(--jm-reader-text);
}

.page-indicator:active {
  transform: scale(0.95);
}

.page-indicator svg {
  color: var(--jm-brand);
}

.page-indicator strong {
  color: #fff;
}

.pager-step-btn {
  display: inline-flex;
  width: 32px;
  height: 32px;
  flex: 0 0 auto;
  align-items: center;
  justify-content: center;
  padding: 0;
  color: var(--jm-reader-text-2);
  border: 1px solid var(--jm-reader-line);
  border-radius: var(--jm-r-pill);
  background: var(--jm-reader-elevated);
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.pager-step-btn:hover:not(:disabled) {
  color: var(--jm-brand);
  border-color: var(--jm-brand-border);
}

.pager-step-btn:active:not(:disabled) {
  transform: scale(0.92);
}

.pager-step-btn:disabled {
  opacity: 0.35;
  cursor: not-allowed;
}

@media (min-width: 640px) and (min-height: 500px) {
  .reader-footer {
    left: 50%;
    right: auto;
    bottom: calc(16px + env(safe-area-inset-bottom, 0px));
    width: min(620px, calc(100vw - 48px));
    height: 54px;
    padding: 0 14px;
    border: 1px solid var(--jm-reader-line-strong);
    border-radius: var(--jm-r-pill);
    transform: translateX(-50%);
    box-shadow: 0 14px 36px rgba(0, 0, 0, 0.5);
  }

  .reader-footer.is-hidden {
    transform: translate(-50%, 140%);
  }

  .page-slider-area {
    max-width: none;
  }
}

/* Mobile Fullscreen & Safe Area Overrides */
@media (max-width: 768px) {
  .reader-window {
    top: 0 !important;
    left: 0 !important;
    width: 100vw !important;
    height: 100vh !important;
    height: 100dvh !important;
    border-radius: 0 !important;
    box-shadow: none !important;
  }

  .comic-name {
    max-width: 140px !important;
    font-size: var(--jm-fs-sm) !important;
  }

  .chapter-name {
    font-size: var(--jm-fs-xs) !important;
    max-width: 96px !important;
  }

  .page-slider-area {
    max-width: 100% !important;
    width: 100%;
    gap: 10px !important;
  }

  .page-slider :deep(.jm-ui-slider__thumb) {
    width: 20px;
    height: 20px;
  }

  .footer-controls {
    gap: 8px;
  }
}
</style>
