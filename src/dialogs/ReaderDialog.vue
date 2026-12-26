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
import { useBackHandler } from '../composables/useAndroidBack.ts'
import { isAndroid } from '../composables/useIsMobile.ts'
import { onVolumeKeyPage, setImmersiveMode, setKeepScreenOn, setVolumeKeyPaging } from '../utils/androidStorage.ts'
import { pageActionForTapZone, pageActionForKey, type PageAction } from '../utils/readerNav.ts'
import { FIT_MODE_LABELS } from '../utils/readerZoom.ts'
import { useReaderScroll } from '../composables/useReaderScroll.ts'
import { useReaderTransform } from '../composables/useReaderTransform.ts'

const store = useStore()

const hudVisible = ref(true)

// 全屏：进入阅读器默认沉浸式（隐藏状态栏/导航栏），头部按钮可切回
const fullscreen = ref(true)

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
  panel.value = panel.value === next ? null : next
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
      'input, textarea, select, .n-slider, [role="slider"], [role="textbox"], [role="combobox"], [role="spinbutton"]',
    )
  )
}

function focusReader(entering = false) {
  const reader = readerWindow.value
  if (!reader || !store.activeReaderTarget || document.visibilityState !== 'visible') return
  // 元素焦点和 Android 的 WebView 焦点分别补齐，原生端会保留已有焦点。
  try {
    window.JmAndroid?.requestReaderFocus?.()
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
  (target) => {
    if (target) {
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
  // 阅读器一打开就进入沉浸式；退出时必须恢复系统栏，否则状态栏会一直消失
  applyFullscreen()
  focusReader(true)
  unsubscribeVolumeKeys = onVolumeKeyPage((action) => runPageAction(action))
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
})
</script>

<template>
  <div class="reader-backdrop" @click="store.closeReader">
    <div ref="readerWindow" class="reader-window maximized" tabindex="-1" @click.stop>
      <!-- Window Header -->
      <header v-show="hudVisible" class="reader-header">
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
            <JmIcon name="maximize" :size="18" />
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
          本书书签
          <span>{{ comicBookmarks.length }} 个</span>
        </div>
        <p v-if="!comicBookmarks.length">点击顶部书签按钮保存当前页。</p>
        <div v-for="bookmark in comicBookmarks" :key="bookmark.id" class="bookmark-row">
          <button type="button" @click="jumpToBookmark(bookmark)">
            {{ bookmark.chapterTitle }} · 第 {{ bookmark.page }} 页
          </button>
          <button type="button" title="删除书签" @click="store.removeReadingBookmark(bookmark.id)">
            <JmIcon name="close" :size="14" />
          </button>
        </div>
      </aside>
      <aside v-if="panel === 'settings'" class="reader-bookmarks reader-settings" aria-label="阅读设置">
        <label>
          本书阅读方式
          <select v-model="bookViewer">
            <option value="default">跟随全局设置</option>
            <option value="RightToLeft">单页 · 从右往左</option>
            <option value="LeftToRight">单页 · 从左往右</option>
            <option value="Scroll">上下滚动</option>
          </select>
        </label>
        <label v-if="readingMode === 'Paginated'">
          图片适配
          <select v-model="fitMode" @change="resetZoom">
            <option v-for="(label, mode) in FIT_MODE_LABELS" :key="mode" :value="mode">{{ label }}</option>
          </select>
        </label>
      </aside>
      <main class="reader-body">
        <div v-if="loading" class="reader-loading">
          <n-spin size="large" />
          <span class="reader-loading-text">正在载入章节内容...</span>
        </div>

        <div v-else-if="error" class="reader-error">
          <p class="reader-error-text">{{ error }}</p>
          <n-button size="small" type="primary" @click="retryChapter">重试</n-button>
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
                <span>第 {{ index + 1 }} 页读取失败</span>
                <small>{{ imageErrors.get(path) }}</small>
                <n-button size="small" @click.stop="retryImage(path)">重新读取</n-button>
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
                <span>第 {{ index + 1 }} 页</span>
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
                  <span>第 {{ currentPage }} 页读取失败</span>
                  <small>{{ imageErrors.get(currentImagePath) }}</small>
                  <n-button size="small" @click.stop="retryImage(currentImagePath)">重新读取</n-button>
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
                  <span>第 {{ currentPage }} 页 正在加载...</span>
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

      <!-- Window Footer -->
      <footer v-show="hudVisible" class="reader-footer">
        <div class="footer-controls">
          <div class="page-slider-area" v-if="chapterData && chapterData.totalImages > 0">
            <n-slider
              v-model:value="sliderPage"
              :min="1"
              :max="chapterData.totalImages"
              :step="1"
              :tooltip="true"
              :format-tooltip="(val: number) => `第 ${val} / ${chapterData?.totalImages || 0} 页`"
              class="page-slider"
              @update-value="onSliderUpdate" />
            <button
              type="button"
              class="page-indicator"
              title="本章页面"
              aria-label="打开本章页面缩略图"
              :aria-expanded="panel === 'pages'"
              @click="togglePanel('pages')">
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
.page-indicator {
  background: transparent;
  border: 0;
  min-height: 40px;
  padding: 0 6px;
  cursor: pointer;
}
.reader-settings {
  display: grid;
  gap: 14px;
}
.reader-settings label {
  display: grid;
  gap: 6px;
  color: #e4e6ed;
  font-size: 13px;
}
.reader-settings select {
  background: #303645;
  color: #fff;
  border: 1px solid #586073;
  border-radius: 6px;
  min-height: 40px;
  font: inherit;
  padding: 4px 8px;
}
.reader-bookmarks {
  position: absolute;
  top: calc(56px + env(safe-area-inset-top, 0px));
  right: 18px;
  width: min(320px, 85vw);
  max-height: 50vh;
  overflow: auto;
  padding: 18px;
  background: #252934;
  border: 1px solid #3c4250;
  border-radius: 14px;
  z-index: 20;
  box-shadow: 0 16px 40px #0006;
}
.bookmark-heading {
  display: flex;
  justify-content: space-between;
  font-weight: 700;
}
.bookmark-heading span,
.reader-bookmarks p {
  color: #a9afbf;
  font-size: 12px;
}
.bookmark-row {
  display: flex;
  gap: 8px;
  margin-top: 12px;
}
.bookmark-row button {
  color: #e4e6ed;
  border: 0;
  background: #303645;
  border-radius: 8px;
  padding: 10px;
  cursor: pointer;
}
.bookmark-row button:first-child {
  flex: 1;
  text-align: left;
}
.reading-notice {
  color: #f4c391;
  background: #493921;
  padding: 8px 20px;
  font-size: 12px;
}
.reader-backdrop {
  position: fixed;
  top: 0;
  right: 0;
  bottom: 0;
  left: 0;
  z-index: 1900;
  background-color: rgba(0, 0, 0, 0.55);
  backdrop-filter: blur(2px);
}

.reader-window {
  position: fixed;
  z-index: 1901;
  display: flex;
  flex-direction: column;
  background-color: #18191c;
  color: #ebebeb;
  border-radius: 12px;
  box-shadow:
    0 20px 60px rgba(0, 0, 0, 0.7),
    0 0 0 1px rgba(255, 255, 255, 0.12);
  overflow: hidden;
  user-select: none;
}

.reader-window.maximized {
  top: 0 !important;
  left: 0 !important;
  width: 100vw !important;
  height: 100vh !important;
  border-radius: 0;
  box-shadow: none;
}

/* Header */
.reader-header {
  height: 48px;
  flex: 0 0 48px;
  background-color: #18191c;
  border-bottom: 1px solid rgba(255, 255, 255, 0.08);
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 0 14px;
}

.header-title {
  display: flex;
  align-items: baseline;
  gap: 6px;
  font-size: 14px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  max-width: 60%;
  min-width: 0;
}

.comic-name {
  font-weight: 600;
  color: #fff;
  overflow: hidden;
  text-overflow: ellipsis;
  min-width: 0;
}

.chapter-name {
  color: #9499a0;
  font-size: 13px;
  overflow: hidden;
  text-overflow: ellipsis;
  min-width: 0;
}

.header-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-shrink: 0;
}

.action-btn {
  background: transparent;
  border: none;
  color: #9499a0;
  padding: 6px;
  border-radius: 6px;
  cursor: pointer;
  display: flex;
  align-items: center;
  justify-content: center;
  transition: all 120ms ease;
}

@media (pointer: coarse) {
  .action-btn {
    min-width: 36px;
    min-height: 36px;
  }
}

.action-btn:hover {
  color: #fff;
  background-color: rgba(255, 255, 255, 0.1);
}

.action-btn.active {
  color: #fb7299;
}

.action-btn.close-btn:hover {
  color: #fff;
  background-color: #e53935;
}

/* Body */
.reader-body {
  flex: 1 1 0;
  min-height: 0;
  position: relative;
  /* 翻页热区只在正文内叠放，不能拦截浮层控件的点击。 */
  z-index: 0;
  overflow: hidden;
  display: flex;
  align-items: center;
  justify-content: center;
  background-color: #18191c;
}

.reader-loading,
.reader-error {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  height: 100%;
}

.reader-loading-text {
  margin-top: 0.75rem;
  color: #9ca3af;
}

.reader-error-text {
  margin-bottom: 0.75rem;
  color: #f87171;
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
  background-color: #222427;
  border-radius: 6px;
  display: flex;
  align-items: center;
  justify-content: center;
  color: #61666d;
  font-size: 13px;
}

.image-error {
  flex-direction: column;
  gap: 12px;
  padding: 24px;
  box-sizing: border-box;
  color: #f0b5bb;
  text-align: center;
}

.image-error small {
  max-width: 100%;
  overflow-wrap: anywhere;
}

/* 上下滚动模式 */
.scroll-viewer {
  width: 100%;
  height: 100%;
  overflow-y: auto;
  overflow-x: hidden;
  background-color: #18191c;
  /* 惯性滚动与滚动链交给浏览器，避免整页跟着弹动 */
  overscroll-behavior: contain;
  -webkit-overflow-scrolling: touch;
}

.scroll-page {
  display: flex;
  align-items: center;
  justify-content: center;
  /* 页与页之间不留缝：日漫跨页图需要连续排列 */
  margin: 0;
  padding: 0;
}

/*
 * 滚动模式的图片宽度：始终铺满容器宽度，高度按原始比例。
 * 漫画页通常窄于屏幕（尤其是条漫），若按 contain 处理会左右留黑边、
 * 字变小；按宽度铺满才是滚动阅读的正确排版。
 */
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

/*
 * 预留了高度的页（`pageSizes` 有该页尺寸）：盒子高度已由 aspect-ratio 定死，
 * 图片和骨架都按盒子尺寸收进来。正常情况下图片比例与盒子一致、看不出差别；
 * 尺寸表与文件不符时（归档被外部替换）退化为等比缩放，不会撑破盒子把
 * 后续页面顶偏——布局稳定才是这套机制的意义。
 */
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
  color: #61666d;
  font-size: 13px;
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
  transition: opacity 150ms ease;
}

.click-zone:hover {
  opacity: 1;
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
  padding: 10px;
  gap: 8px;
  touch-action: none;
  user-select: none;
}

.paginated-content.animating {
  transition: transform 220ms cubic-bezier(0.2, 0.8, 0.2, 1);
}

.page-frame {
  width: 100%;
  height: 100%;
  display: flex;
  align-items: center;
  justify-content: center;
}

.page-frame {
  transition: transform 140ms ease-out;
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

/* Footer */
.reader-footer {
  flex: 0 0 54px;
  background-color: #18191c;
  border-top: 1px solid rgba(255, 255, 255, 0.08);
  display: flex;
  flex-direction: column;
  justify-content: center;
  padding: 0 16px;
  gap: 2px;
}

.footer-controls {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 12px;
}

.page-slider-area {
  flex: 1 1 0;
  max-width: 480px;
  display: flex;
  align-items: center;
  gap: 12px;
  margin: 0 auto;
}

.page-slider {
  flex: 1 1 0;
  touch-action: none;
}

.page-slider :deep(.n-slider-rail) {
  height: 6px;
  border-radius: 3px;
  background-color: rgba(255, 255, 255, 0.16);
}

.page-slider :deep(.n-slider-rail__fill) {
  background-color: #fb7299;
}

.page-slider :deep(.n-slider-handle) {
  width: 18px;
  height: 18px;
  border: 2px solid #fff;
  background-color: #fb7299;
  box-shadow: 0 0 6px rgba(0, 0, 0, 0.5);
  transition:
    transform 120ms ease,
    box-shadow 120ms ease;
}

.page-slider :deep(.n-slider-handle:hover),
.page-slider :deep(.n-slider-handle:active) {
  transform: scale(1.2);
  box-shadow: 0 0 10px rgba(251, 114, 153, 0.8);
}

.page-indicator {
  font-size: 13px;
  color: #9499a0;
  white-space: nowrap;
  font-family: monospace;
}

.page-indicator strong {
  color: #fff;
}

/* Mobile Fullscreen & Safe Area Overrides */
@media (max-width: 768px) {
  .reader-window {
    top: 0 !important;
    left: 0 !important;
    width: 100vw !important;
    height: 100vh !important;
    border-radius: 0 !important;
    box-shadow: none !important;
  }

  .reader-header {
    height: calc(48px + env(safe-area-inset-top, 0px)) !important;
    padding-top: max(env(safe-area-inset-top, 0px), 8px) !important;
    padding-left: 12px !important;
    padding-right: 12px !important;
  }

  .reader-footer {
    height: calc(56px + env(safe-area-inset-bottom, 0px)) !important;
    padding-bottom: max(env(safe-area-inset-bottom, 0px), 8px) !important;
    padding-left: 12px !important;
    padding-right: 12px !important;
  }

  .comic-name {
    max-width: 150px !important;
    font-size: 13px !important;
  }

  .chapter-name {
    font-size: 12px !important;
    max-width: 100px !important;
  }

  .page-slider-area {
    max-width: 100% !important;
    width: 100%;
    gap: 12px !important;
  }

  .page-slider :deep(.n-slider-handle) {
    width: 22px;
    height: 22px;
  }

  .footer-controls {
    gap: 8px;
  }
}
</style>
