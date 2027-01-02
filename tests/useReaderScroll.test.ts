import test from 'node:test'
import assert from 'node:assert/strict'
import { nextTick, ref } from 'vue'
import {
  collectVisibleScrollPages,
  computeScrollPageStyle,
  isScrollPageVisible,
  useReaderScroll,
} from '../src/composables/useReaderScroll.ts'
import { currentPageFromViewport } from '../src/utils/readerNav.ts'
import { computeScrollWindow } from '../src/utils/readerZoom.ts'

test('isScrollPageVisible accepts long-strip pages 15x taller than viewport once covering >= 10% of viewport', () => {
  const viewport = { top: 0, bottom: 800, height: 800 }
  const longPageHeight = viewport.height * 15 // 12000px

  // Fully filling the viewport: overlap / rect.height = 1/15 (~6.7% < 0.1), but overlap / viewport = 1.0 >= 0.1
  assert.equal(isScrollPageVisible({ top: -2000, bottom: 10000, height: longPageHeight }, viewport), true)

  // Entering bottom edge by 10% of viewport (80px, only 0.67% of page height)
  assert.equal(isScrollPageVisible({ top: 720, bottom: 720 + longPageHeight, height: longPageHeight }, viewport), true)

  // Barely touching bottom edge by 5% of viewport (40px < 10% of viewport and < 10% of page height)
  assert.equal(isScrollPageVisible({ top: 760, bottom: 760 + longPageHeight, height: longPageHeight }, viewport), false)

  // Leaving top edge with 80px remaining (>= 10% of viewport) vs 40px remaining (< 10%)
  assert.equal(isScrollPageVisible({ top: 80 - longPageHeight, bottom: 80, height: longPageHeight }, viewport), true)
  assert.equal(isScrollPageVisible({ top: 40 - longPageHeight, bottom: 40, height: longPageHeight }, viewport), false)

  // Normal short page (200px tall) covering 50% of itself (100px >= 10% of rect, and >= 10% of viewport) or 30px (15% of rect)
  assert.equal(isScrollPageVisible({ top: 770, bottom: 970, height: 200 }, viewport), true)
  assert.equal(isScrollPageVisible({ top: 790, bottom: 990, height: 200 }, viewport), false)

  // Degenerate zero-sized rects or non-overlapping pages
  assert.equal(isScrollPageVisible({ top: 0, bottom: 0, height: 0 }, viewport), false)
  assert.equal(isScrollPageVisible({ top: 900, bottom: 1700, height: 800 }, viewport), false)
})

test('long-strip chapter advances currentPage past page 10 and shifts the mounted virtualization window', () => {
  const viewport = { top: 0, bottom: 800, height: 800 }
  const longPageHeight = viewport.height * 15 // 12000px
  const totalPages = 20

  const layoutAtScroll = (scrollTop) =>
    Array.from({ length: totalPages }, (_, index) => {
      const page = index + 1
      const top = index * longPageHeight - scrollTop
      return {
        page,
        rect: { top, bottom: top + longPageHeight, height: longPageHeight },
      }
    })

  // Scroll into middle of page 10 (index 9): scrollTop = 9 * 12000 + 3000
  const visibleAt10 = collectVisibleScrollPages(layoutAtScroll(9 * longPageHeight + 3000), viewport)
  const pageAt10 = currentPageFromViewport(visibleAt10, false)
  assert.equal(pageAt10, 10)
  assert.deepEqual(computeScrollWindow(pageAt10, totalPages, 8), { start: 2, end: 18 })

  // Transition boundary: page 10 has 40px left at top (< 10% viewport), page 11 covers 760px (>= 10% viewport)
  const visibleAt11 = collectVisibleScrollPages(layoutAtScroll(10 * longPageHeight - 40), viewport)
  const pageAt11 = currentPageFromViewport(visibleAt11, false)
  assert.equal(pageAt11, 11)
  assert.deepEqual(computeScrollWindow(pageAt11, totalPages, 8), { start: 3, end: 19 })

  // Scroll into page 15: window reaches page 20
  const visibleAt15 = collectVisibleScrollPages(layoutAtScroll(14 * longPageHeight + 400), viewport)
  const pageAt15 = currentPageFromViewport(visibleAt15, false)
  assert.equal(pageAt15, 15)
  assert.deepEqual(computeScrollWindow(pageAt15, totalPages, 8), { start: 7, end: 20 })
})

test('onScrollPageImageError waits for nextTick so .image-error height settles before pinScrollTarget runs', async (t) => {
  const originalRaf = globalThis.requestAnimationFrame
  const originalCaf = globalThis.cancelAnimationFrame
  let rafId = 1
  const pendingRafs = new Map()
  globalThis.requestAnimationFrame = (cb) => {
    const id = rafId++
    pendingRafs.set(id, cb)
    return id
  }
  globalThis.cancelAnimationFrame = (id) => {
    pendingRafs.delete(id)
  }
  t.after(() => {
    globalThis.requestAnimationFrame = originalRaf
    globalThis.cancelAnimationFrame = originalCaf
  })

  let page1ErrorRendered = false
  const page1Top = 0
  let page1Height = 100
  const scrollCalls = []
  const page1El = {
    dataset: { page: '1' },
    querySelector(selector) {
      if (selector === '.image-error') return page1ErrorRendered ? {} : null
      if (selector === 'img') return { complete: false, naturalHeight: 0 }
      return null
    },
    getBoundingClientRect() {
      return {
        top: page1Top - container.scrollTop,
        bottom: page1Top + page1Height - container.scrollTop,
        height: page1Height,
      }
    },
  }
  const page2El = {
    dataset: { page: '2' },
    querySelector() {
      return null
    },
    getBoundingClientRect() {
      const top = page1Height - container.scrollTop
      return { top, bottom: top + 800, height: 800 }
    },
  }
  const container = {
    scrollTop: 0,
    scrollHeight: 2000,
    clientHeight: 800,
    getBoundingClientRect() {
      return { top: 0, bottom: 800, height: 800 }
    },
    querySelector(selector) {
      if (selector === '[data-page="2"]') return page2El
      if (selector === '[data-page="1"]') return page1El
      return null
    },
    querySelectorAll(selector) {
      if (selector === '[data-page]:not(.page-sized)') return [page1El]
      if (selector === '[data-page]') return [page1El, page2El]
      return []
    },
    scrollTo({ top }) {
      scrollCalls.push(top)
      container.scrollTop = top
    },
  }

  const scrollViewer = ref(container)
  const chapterData = ref({ imagePaths: ['p1', 'p2'], pageSizes: [] })
  const currentPage = ref(2)
  const markedErrors = []
  const { scrollToPage, onScrollPageImageError, resetScrollState } = useReaderScroll({
    scrollViewer,
    chapterData,
    currentPage,
    onPageChange() {},
    onToggleHud() {},
    onMarkImageError(filePath) {
      markedErrors.push(filePath)
    },
  })

  scrollToPage(2)
  assert.deepEqual(scrollCalls, [100])

  // Simulate Vue updating DOM asynchronously after markImageError:
  // onScrollPageImageError must NOT call pinScrollTarget synchronously before .image-error mounts.
  onScrollPageImageError(1, 'p1')
  assert.deepEqual(markedErrors, ['p1'])
  assert.deepEqual(scrollCalls, [100])

  // Error card renders with real height 240px before nextTick flushes
  page1ErrorRendered = true
  page1Height = 240
  await nextTick()
  assert.deepEqual(scrollCalls, [100, 240])
  assert.equal(container.scrollTop, 240)
  resetScrollState(true)
})

test('computeScrollPageStyle falls back to explicit pixel height when CSS aspect-ratio is unsupported', () => {
  assert.deepEqual(computeScrollPageStyle({ width: 1000, height: 1500 }, true, 0), {
    aspectRatio: '1000 / 1500',
  })
  // Chromium 87 without container measurement yet leaves page unsized so 75vh placeholder & image settle remain active
  assert.equal(computeScrollPageStyle({ width: 1000, height: 1500 }, false, 0), undefined)
  // Once container width is known, explicit pixel height preserves exact aspect ratio
  assert.deepEqual(computeScrollPageStyle({ width: 1000, height: 1500 }, false, 390), {
    height: '585px',
  })
  assert.equal(computeScrollPageStyle(null, false, 390), undefined)
})
