import { computed, getCurrentInstance, nextTick, onUnmounted, ref, type Ref } from 'vue'
import type { ChapterReaderData } from '../bindings.ts'
import { currentPageFromViewport, isTapGesture } from '../utils/readerNav.ts'
import { computeScrollWindow } from '../utils/readerZoom.ts'

export interface UseReaderScrollOptions {
  scrollViewer?: Readonly<Ref<HTMLElement | null>>
  chapterData: Ref<ChapterReaderData | null>
  currentPage: Ref<number>
  onPageChange: () => void
  onToggleHud: () => void
  onMarkImageError: (filePath: string) => void
  onBoundaryChapter?: (direction: 1 | -1) => boolean
}

const SCROLL_SETTLE_TIMEOUT_MS = 10_000

export interface ScrollPageRect {
  top: number
  bottom: number
  height: number
}

/**
 * 判定滚动模式下单页是否可见：
 * 既兼容常规页（占自身高度 >= 10%），也兼容超长条漫（占视口高度 >= 10%）。
 */
export function isScrollPageVisible(rect: ScrollPageRect, containerRect: ScrollPageRect): boolean {
  if (rect.height <= 0 || containerRect.height <= 0) return false
  const overlap = Math.min(rect.bottom, containerRect.bottom) - Math.max(rect.top, containerRect.top)
  if (overlap <= 0) return false
  return overlap / rect.height >= 0.1 || overlap / containerRect.height >= 0.1
}

/** 从页矩形集合中筛选出当前可见的页码与相对容器顶部偏移。 */
export function collectVisibleScrollPages(
  pages: Iterable<{ page: number; rect: ScrollPageRect }>,
  containerRect: ScrollPageRect,
): Array<{ page: number; top: number }> {
  const visible: Array<{ page: number; top: number }> = []
  for (const item of pages) {
    if (!Number.isFinite(item.page) || !isScrollPageVisible(item.rect, containerRect)) continue
    visible.push({ page: item.page, top: item.rect.top - containerRect.top })
  }
  return visible
}

/**
 * 计算滚动模式下单页容器的内联尺寸样式。
 * 支持 `aspect-ratio` 时优先用比例声明；旧版 Chromium (<88) 回退为基于容器宽度的显式像素高度。
 */
export function computeScrollPageStyle(
  size: { width: number; height: number } | null | undefined,
  aspectRatioSupported: boolean,
  containerWidth: number,
): Record<string, string> | undefined {
  if (!size || size.width <= 0 || size.height <= 0) return undefined
  if (aspectRatioSupported) {
    return { aspectRatio: `${size.width} / ${size.height}` }
  }
  if (!Number.isFinite(containerWidth) || containerWidth <= 0) return undefined
  return { height: `${Math.max(1, Math.round((containerWidth * size.height) / size.width))}px` }
}

const supportsCssAspectRatio =
  typeof CSS === 'undefined' || typeof CSS.supports !== 'function' || CSS.supports('aspect-ratio', '1 / 1')

/**
 * 封装滚动阅读模式的窗口虚拟化、可见页追踪、定位沉降纠偏与轻点手势。
 */
export function useReaderScroll(options: UseReaderScrollOptions) {
  const { chapterData, currentPage, onPageChange, onToggleHud, onMarkImageError, onBoundaryChapter } = options

  const scrollViewer = options.scrollViewer ?? ref<HTMLElement | null>(null)
  let scrollObserver: IntersectionObserver | undefined
  let resizeObserver: ResizeObserver | undefined
  let observedScrollContainer: HTMLElement | undefined
  let scrollEndListener: (() => void) | undefined
  let scrollSyncRaf: number | undefined
  const intersectingPages = new Set<number>()
  const observedPageEls = new Map<number, HTMLElement>()
  const measuredPageSizes = ref<Map<number, { width: number; height: number }>>(new Map())
  const containerWidth = ref(0)

  /** 纠偏中的目标页；非 null 时观察器静音、图片加载会重新贴顶 */
  let settleTarget: number | null = null
  let settleDeadline = 0
  let settleTimer: ReturnType<typeof setTimeout> | undefined
  let scrollTouchStart: { x: number; y: number; time: number } | null = null
  let lastScrollTouchTime = 0

  const scrollWindow = computed(() =>
    computeScrollWindow(currentPage.value, chapterData.value?.imagePaths.length ?? 0, 8),
  )

  function isScrollPageMounted(page: number): boolean {
    return page >= scrollWindow.value.start && page <= scrollWindow.value.end
  }

  function disconnectScrollObserver() {
    scrollObserver?.disconnect()
    scrollObserver = undefined
    resizeObserver?.disconnect()
    resizeObserver = undefined
    if (observedScrollContainer && scrollEndListener) {
      observedScrollContainer.removeEventListener('scroll', scrollEndListener)
    }
    if (scrollSyncRaf !== undefined) {
      cancelAnimationFrame(scrollSyncRaf)
      scrollSyncRaf = undefined
    }
    observedScrollContainer = undefined
    scrollEndListener = undefined
    intersectingPages.clear()
    observedPageEls.clear()
  }

  function enterScrollMode() {
    void nextTick(() => {
      observeScrollPages()
      scrollToPage(currentPage.value)
    })
  }

  function leaveScrollMode() {
    stopScrollSettle(false)
    disconnectScrollObserver()
    const container = scrollViewer.value
    if (container) syncCurrentPageFromLayout(container)
  }

  function scrollToPage(page: number) {
    const container = scrollViewer.value
    if (!container) return
    if (!supportsCssAspectRatio && containerWidth.value <= 0 && container.clientWidth > 0) {
      containerWidth.value = container.clientWidth
    }
    const target = container.querySelector<HTMLElement>(`[data-page="${page}"]`)
    if (!target) return
    stopScrollSettle(false)
    const top = target.getBoundingClientRect().top - container.getBoundingClientRect().top + container.scrollTop
    container.scrollTo({ top, behavior: 'auto' })
    if (!pagesAboveHaveHeight(container, page)) beginScrollSettle(page)
  }

  function beginScrollSettle(page: number) {
    settleTarget = page
    settleDeadline = Date.now() + SCROLL_SETTLE_TIMEOUT_MS
    if (settleTimer !== undefined) clearTimeout(settleTimer)
    settleTimer = setTimeout(() => stopScrollSettle(true), SCROLL_SETTLE_TIMEOUT_MS)
    if (!supportsCssAspectRatio) {
      void nextTick(pinScrollTarget)
    }
    requestAnimationFrame(pinScrollTarget)
  }

  function stopScrollSettle(resync: boolean) {
    if (settleTarget === null) return
    settleTarget = null
    if (settleTimer !== undefined) {
      clearTimeout(settleTimer)
      settleTimer = undefined
    }
    if (!resync) return
    const container = scrollViewer.value
    if (container) syncCurrentPageFromLayout(container)
  }

  /** 目标页之上是否每页都有确定高度：只有未预留高度且已挂载图片的页才需要等图片解码；旧版无 aspect-ratio 时还须确认尺寸样式已刷入 DOM */
  function pagesAboveHaveHeight(container: HTMLElement, page: number): boolean {
    const styles = !supportsCssAspectRatio ? scrollPageStyles.value : null
    for (const el of container.querySelectorAll<HTMLElement>('[data-page]:not(.page-sized)')) {
      const elPage = Number(el.dataset.page)
      if (elPage >= page) continue
      if (styles && styles[elPage - 1] !== undefined) return false
      if (el.querySelector('.image-error')) continue
      const img = el.querySelector('img')
      if (!img) continue
      if (!img.complete || img.naturalHeight === 0) return false
    }
    return true
  }

  function pinScrollTarget() {
    const container = scrollViewer.value
    const page = settleTarget
    if (!container || page === null) return
    const target = container.querySelector<HTMLElement>(`[data-page="${page}"]`)
    if (!target) {
      stopScrollSettle(false)
      return
    }
    const top = target.getBoundingClientRect().top - container.getBoundingClientRect().top + container.scrollTop
    const maxTop = Math.max(0, container.scrollHeight - container.clientHeight)
    const desired = Math.min(Math.max(top, 0), maxTop)
    if (Math.abs(container.scrollTop - desired) > 1) container.scrollTo({ top: desired, behavior: 'auto' })
    if (pagesAboveHaveHeight(container, page) || Date.now() >= settleDeadline) stopScrollSettle(true)
  }

  function onScrollPageImageLoad(page: number, event: Event) {
    const known = chapterData.value?.pageSizes[page - 1]
    if (!known || known.width <= 0 || known.height <= 0) {
      const target = event.target
      if (target instanceof HTMLImageElement && target.naturalWidth > 0 && target.naturalHeight > 0) {
        const existing = measuredPageSizes.value.get(page)
        if (!existing || existing.width !== target.naturalWidth || existing.height !== target.naturalHeight) {
          const next = new Map(measuredPageSizes.value)
          next.set(page, { width: target.naturalWidth, height: target.naturalHeight })
          measuredPageSizes.value = next
        }
      }
    }
    if (settleTarget === null || page >= settleTarget) return
    pinScrollTarget()
  }

  function onScrollPageImageError(page: number, filePath: string) {
    onMarkImageError(filePath)
    void nextTick(() => {
      if (settleTarget !== null && page < settleTarget) {
        pinScrollTarget()
      }
    })
  }

  function cancelScrollSettle() {
    stopScrollSettle(false)
  }

  const scrollPageStyles = computed<Array<Record<string, string> | undefined>>(() => {
    const paths = chapterData.value?.imagePaths ?? []
    const sizes = chapterData.value?.pageSizes ?? []
    const measured = measuredPageSizes.value
    const width = containerWidth.value
    return paths.map((_, index) => {
      const size = sizes[index]
      const resolved = size && size.width > 0 && size.height > 0 ? size : measured.get(index + 1)
      return computeScrollPageStyle(resolved, supportsCssAspectRatio, width)
    })
  })

  function scrollContainerAtEnd(container: HTMLElement): boolean {
    return (
      container.scrollHeight > container.clientHeight &&
      container.scrollTop >= container.scrollHeight - container.clientHeight - 2
    )
  }

  function applyScrollCurrentPage(container: HTMLElement, visible: Array<{ page: number; top: number }>) {
    const page = currentPageFromViewport(visible, scrollContainerAtEnd(container))
    if (page !== null && page !== currentPage.value) {
      currentPage.value = page
      onPageChange()
    }
  }

  function syncCurrentPageFromLayout(container: HTMLElement, preferObservedIntersection = false) {
    const containerRect = container.getBoundingClientRect()
    if (preferObservedIntersection && intersectingPages.size > 0) {
      const visiblePages: Array<{ page: number; rect: ScrollPageRect }> = []
      for (const page of intersectingPages) {
        const el = observedPageEls.get(page)
        if (!el || !el.isConnected) continue
        visiblePages.push({ page, rect: el.getBoundingClientRect() })
      }
      if (visiblePages.length > 0) {
        applyScrollCurrentPage(container, collectVisibleScrollPages(visiblePages, containerRect))
        return
      }
    }
    const pages = Array.from(container.querySelectorAll<HTMLElement>('[data-page]'), (el) => ({
      page: Number(el.dataset.page),
      rect: el.getBoundingClientRect(),
    }))
    applyScrollCurrentPage(container, collectVisibleScrollPages(pages, containerRect))
  }

  function observeScrollPages() {
    disconnectScrollObserver()
    const container = scrollViewer.value
    if (!container) return
    if (!supportsCssAspectRatio) {
      containerWidth.value = container.clientWidth || 0
      if (typeof ResizeObserver !== 'undefined') {
        resizeObserver = new ResizeObserver(() => {
          if (scrollViewer.value === container) {
            containerWidth.value = container.clientWidth || 0
          }
        })
        resizeObserver.observe(container)
      }
    }
    const pages = container.querySelectorAll<HTMLElement>('[data-page]')
    for (const pageEl of pages) {
      const page = Number(pageEl.dataset.page)
      if (Number.isFinite(page)) observedPageEls.set(page, pageEl)
    }
    scrollObserver = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          const page = Number((entry.target as HTMLElement).dataset.page)
          if (!Number.isFinite(page)) continue
          if (entry.isIntersecting) intersectingPages.add(page)
          else intersectingPages.delete(page)
        }
        // 沉降期间布局还在变化，先把 intersectingPages 更新完再拦截可见页计算，避免恢复时丢状态。
        if (settleTarget !== null) return
        const containerRect = container.getBoundingClientRect()
        const visiblePages: Array<{ page: number; rect: ScrollPageRect }> = []
        for (const page of intersectingPages) {
          const el = observedPageEls.get(page)
          if (!el) continue
          visiblePages.push({ page, rect: el.getBoundingClientRect() })
        }
        applyScrollCurrentPage(container, collectVisibleScrollPages(visiblePages, containerRect))
      },
      { root: container, threshold: [0, 0.1, 0.5] },
    )
    pages.forEach((page) => scrollObserver?.observe(page))
    const onContainerScroll = () => {
      if (settleTarget !== null) return
      const totalPages = chapterData.value?.imagePaths.length ?? 0
      if (totalPages <= 0) return
      if (scrollSyncRaf !== undefined) return
      scrollSyncRaf = requestAnimationFrame(() => {
        scrollSyncRaf = undefined
        if (settleTarget !== null || observedScrollContainer !== container) return
        syncCurrentPageFromLayout(container, true)
      })
    }
    container.addEventListener('scroll', onContainerScroll, { passive: true })
    observedScrollContainer = container
    scrollEndListener = onContainerScroll
  }

  function onScrollTouchStart(e: TouchEvent) {
    cancelScrollSettle()
    lastScrollTouchTime = Date.now()
    if (
      e.touches.length !== 1 ||
      (e.target instanceof Element && e.target.closest('button, a, input, select, textarea, [role="button"]'))
    ) {
      scrollTouchStart = null
      return
    }
    const touch = e.touches[0]
    scrollTouchStart = { x: touch.clientX, y: touch.clientY, time: Date.now() }
  }

  function onScrollTouchEnd(e: TouchEvent) {
    lastScrollTouchTime = Date.now()
    const start = scrollTouchStart
    scrollTouchStart = null
    const touch = e.changedTouches[0]
    if (!start || !touch) return
    if (isTapGesture(start, { x: touch.clientX, y: touch.clientY, time: Date.now() })) onToggleHud()
  }

  function onScrollTouchCancel() {
    lastScrollTouchTime = Date.now()
    scrollTouchStart = null
  }

  function handleScrollViewerClick() {
    if (Date.now() - lastScrollTouchTime < 700) return
    onToggleHud()
  }

  function scrollByViewport(direction: 1 | -1) {
    const container = scrollViewer.value
    if (!container) return
    cancelScrollSettle()
    const atTop = container.scrollTop <= 0
    const atBottom = container.scrollTop + container.clientHeight >= container.scrollHeight - 2
    if (direction === 1 && atBottom && onBoundaryChapter?.(1)) return
    if (direction === -1 && atTop && onBoundaryChapter?.(-1)) return
    const reducedMotion =
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches
    container.scrollBy({ top: direction * container.clientHeight * 0.85, behavior: reducedMotion ? 'auto' : 'smooth' })
  }

  function resetScrollState(clearMeasuredSizes = false) {
    stopScrollSettle(false)
    disconnectScrollObserver()
    scrollTouchStart = null
    if (clearMeasuredSizes) measuredPageSizes.value = new Map()
  }

  if (getCurrentInstance()) {
    onUnmounted(() => {
      resetScrollState(true)
    })
  }

  return {
    scrollViewer,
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
  }
}
