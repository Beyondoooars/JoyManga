import { getCurrentInstance, isRef, onUnmounted, ref, unref, watch, type Ref } from 'vue'
import type { ReadingDirection } from '../bindings.ts'
import { pageActionForHorizontalGesture, type PageAction } from '../utils/readerNav.ts'
import {
  IDENTITY_TRANSFORM,
  canPanAtRest,
  panBounds,
  panTransform,
  pinchTransform,
  resetForPageChange,
  toggleZoom,
  type FitMode,
  type Size,
  type Transform,
} from '../utils/readerZoom.ts'

export interface UseReaderTransformOptions {
  viewerBody?: Readonly<Ref<HTMLElement | null>>
  currentPage: Ref<number>
  readingDirection: Ref<ReadingDirection>
  initialFitMode?: FitMode | Readonly<Ref<FitMode>>
  onPageAction: (action: PageAction) => void
  onToggleHud: () => void
}

/**
 * 封装单页阅读模式的适配方式、双指缩放、平移拖动与左右滑动翻页手势。
 */
export function useReaderTransform(options: UseReaderTransformOptions) {
  const { currentPage, readingDirection, onPageAction, onToggleHud } = options

  const fitMode = ref<FitMode>(unref(options.initialFitMode) ?? 'width')
  if (isRef(options.initialFitMode)) {
    watch(options.initialFitMode, (next) => {
      fitMode.value = next
    })
  }
  const zoom = ref<Transform>({ ...IDENTITY_TRANSFORM })
  const viewerBody = options.viewerBody ?? ref<HTMLElement | null>(null)
  const isInteracting = ref(false)
  const swipeOffsetX = ref(0)
  const isSwipingAnim = ref(false)
  const justSwiped = ref(false)

  const SINGLE_TAP_HUD_DELAY_MS = 200
  const DOUBLE_TAP_WINDOW_MS = 280
  const DOUBLE_TAP_DISTANCE_PX = 28
  const TAP_MAX_DURATION_MS = 260
  const TAP_SLOP_PX = 12

  let touchStartX = 0
  let touchStartY = 0
  let touchStartTime = 0
  let isTouching = false
  let isHorizontalSwiping = false
  let isPanning = false
  let panStartZoom: Transform = { ...IDENTITY_TRANSFORM }
  let hasPanned = false
  let pinchStartDistance = 0
  let pinchGestureActive = false
  let pinchStartZoom: Transform = { ...IDENTITY_TRANSFORM }
  let pinchAnchor = { x: 0, y: 0 }
  let centerTapCandidate = false
  let lastCenterTap: { x: number; y: number; time: number } | null = null
  let lastTouchDoubleTapAt = 0
  let suppressTapHudUntil = 0
  let hudToggleTimer: ReturnType<typeof setTimeout> | undefined
  let justSwipedResetTimer: ReturnType<typeof setTimeout> | undefined
  let swipeResetTimer: ReturnType<typeof setTimeout> | undefined

  function clearHudToggleTimer() {
    if (hudToggleTimer !== undefined) {
      clearTimeout(hudToggleTimer)
      hudToggleTimer = undefined
    }
  }

  function resetZoom() {
    clearHudToggleTimer()
    lastCenterTap = null
    zoom.value = resetForPageChange()
  }

  function containerSize(): Size {
    const element = viewerBody.value
    return { width: element?.clientWidth ?? window.innerWidth, height: element?.clientHeight ?? window.innerHeight }
  }

  function contentSize(): Size | undefined {
    const img = viewerBody.value?.querySelector<HTMLImageElement>('.reader-img')
    if (!img || img.offsetWidth <= 0 || img.offsetHeight <= 0) return undefined
    return { width: img.offsetWidth, height: img.offsetHeight }
  }

  function applyDoubleTapZoom(clientX: number, clientY: number, fallbackTarget?: EventTarget | null) {
    const el = viewerBody.value ?? (fallbackTarget instanceof HTMLElement ? fallbackTarget : null)
    const rect = el?.getBoundingClientRect() ?? {
      left: 0,
      top: 0,
      width: window.innerWidth,
      height: window.innerHeight,
    }
    zoom.value = toggleZoom(
      zoom.value,
      { x: clientX - rect.left, y: clientY - rect.top },
      { width: rect.width, height: rect.height },
      contentSize(),
    )
  }

  function onViewerDoubleClick(event: MouseEvent) {
    clearHudToggleTimer()
    lastCenterTap = null
    suppressTapHudUntil = Date.now() + 400
    if (Date.now() - lastTouchDoubleTapAt < 400) return
    applyDoubleTapZoom(event.clientX, event.clientY, event.currentTarget)
  }

  watch(currentPage, resetZoom)

  function touchDistance(touches: TouchList): number {
    const [a, b] = [touches[0], touches[1]]
    return Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY)
  }

  function markJustSwiped() {
    justSwiped.value = true
    if (justSwipedResetTimer !== undefined) clearTimeout(justSwipedResetTimer)
    justSwipedResetTimer = setTimeout(() => {
      justSwiped.value = false
      justSwipedResetTimer = undefined
    }, 250)
  }

  function resetSwipeState() {
    isTouching = false
    isHorizontalSwiping = false
    isSwipingAnim.value = true
    swipeOffsetX.value = 0
    if (swipeResetTimer !== undefined) clearTimeout(swipeResetTimer)
    swipeResetTimer = setTimeout(() => {
      isSwipingAnim.value = false
      swipeResetTimer = undefined
    }, 220)
  }

  function resetGestureState() {
    clearHudToggleTimer()
    lastCenterTap = null
    centerTapCandidate = false
    pinchStartDistance = 0
    pinchGestureActive = false
    isPanning = false
    hasPanned = false
    isInteracting.value = false
    justSwiped.value = false
    if (justSwipedResetTimer !== undefined) {
      clearTimeout(justSwipedResetTimer)
      justSwipedResetTimer = undefined
    }
    isTouching = false
    isHorizontalSwiping = false
    isSwipingAnim.value = false
    swipeOffsetX.value = 0
    if (swipeResetTimer !== undefined) {
      clearTimeout(swipeResetTimer)
      swipeResetTimer = undefined
    }
  }

  function onTouchStart(e: TouchEvent) {
    if (e.touches.length === 2) {
      clearHudToggleTimer()
      lastCenterTap = null
      centerTapCandidate = false
      isTouching = false
      isHorizontalSwiping = false
      isPanning = false
      hasPanned = false
      isInteracting.value = true
      pinchGestureActive = true
      pinchStartDistance = touchDistance(e.touches)
      pinchStartZoom = { ...zoom.value }
      const rect = (viewerBody.value ?? (e.currentTarget as HTMLElement)).getBoundingClientRect()
      pinchAnchor = {
        x: (e.touches[0].clientX + e.touches[1].clientX) / 2 - rect.left,
        y: (e.touches[0].clientY + e.touches[1].clientY) / 2 - rect.top,
      }
      return
    }
    if (e.touches.length !== 1) {
      clearHudToggleTimer()
      lastCenterTap = null
      centerTapCandidate = false
      isTouching = false
      isHorizontalSwiping = false
      isPanning = false
      hasPanned = false
      isInteracting.value = false
      swipeOffsetX.value = 0
      return
    }
    const t = e.touches[0]
    const inClickZone = e.target instanceof Element && e.target.closest('.click-zone') !== null
    centerTapCandidate = !inClickZone && !pinchGestureActive
    if (centerTapCandidate) {
      clearHudToggleTimer()
      const now = Date.now()
      if (
        lastCenterTap !== null &&
        now - lastCenterTap.time <= DOUBLE_TAP_WINDOW_MS &&
        Math.hypot(t.clientX - lastCenterTap.x, t.clientY - lastCenterTap.y) <= DOUBLE_TAP_DISTANCE_PX
      ) {
        suppressTapHudUntil = now + 400
      }
    }
    touchStartX = t.clientX
    touchStartY = t.clientY
    touchStartTime = Date.now()
    isTouching = true
    isHorizontalSwiping = false
    isPanning = zoom.value.scale > 1.01
    panStartZoom = { ...zoom.value }
    hasPanned = false
    isInteracting.value = isPanning
    isSwipingAnim.value = false
    swipeOffsetX.value = 0
  }

  function onTouchMove(e: TouchEvent) {
    if (e.touches.length === 2 && pinchStartDistance > 0) {
      e.preventDefault()
      const ratio = touchDistance(e.touches) / pinchStartDistance
      zoom.value = pinchTransform(pinchStartZoom, pinchAnchor, ratio, containerSize(), contentSize())
      return
    }
    if (!isTouching || e.touches.length !== 1) return
    const t = e.touches[0]
    const dx = t.clientX - touchStartX
    const dy = t.clientY - touchStartY
    const container = containerSize()
    const content = contentSize()
    if (!isPanning && !isHorizontalSwiping && canPanAtRest(container, content)) {
      const absDx = Math.abs(dx)
      const absDy = Math.abs(dy)
      if (absDx > 10 || absDy > 10) {
        const { maxX, maxY } = panBounds(1, container, content)
        const canPanHoriz =
          maxX > 0 && ((dx > 0 && panStartZoom.offsetX < maxX - 1) || (dx < 0 && panStartZoom.offsetX > -maxX + 1))
        if ((absDy >= absDx && maxY > 0) || (absDx > absDy * 1.2 && canPanHoriz)) {
          isPanning = true
          isInteracting.value = true
        }
      }
    }
    if (isPanning) {
      e.preventDefault()
      if (Math.abs(dx) > 4 || Math.abs(dy) > 4) {
        hasPanned = true
        centerTapCandidate = false
        lastCenterTap = null
        clearHudToggleTimer()
      }
      zoom.value = panTransform(panStartZoom, dx, dy, container, content)
      return
    }
    const absDx = Math.abs(dx)
    const absDy = Math.abs(dy)

    if (!isHorizontalSwiping) {
      if (absDx > 10 && absDx > absDy * 1.2) {
        isHorizontalSwiping = true
        centerTapCandidate = false
        lastCenterTap = null
        clearHudToggleTimer()
      } else if (absDy > 10) {
        centerTapCandidate = false
        lastCenterTap = null
        clearHudToggleTimer()
        isTouching = false
        return
      }
    }

    if (isHorizontalSwiping) {
      swipeOffsetX.value = dx * 0.45
    }
  }

  function tryHandleCenterTouchTap(touch: Touch | undefined, dt: number, dx: number, dy: number): boolean {
    if (!centerTapCandidate || !touch || dt > TAP_MAX_DURATION_MS || Math.hypot(dx, dy) > TAP_SLOP_PX) {
      return false
    }
    const now = Date.now()
    if (
      lastCenterTap !== null &&
      now - lastCenterTap.time <= DOUBLE_TAP_WINDOW_MS &&
      Math.hypot(touch.clientX - lastCenterTap.x, touch.clientY - lastCenterTap.y) <= DOUBLE_TAP_DISTANCE_PX
    ) {
      lastCenterTap = null
      clearHudToggleTimer()
      lastTouchDoubleTapAt = now
      suppressTapHudUntil = now + 400
      applyDoubleTapZoom(touch.clientX, touch.clientY)
      return true
    }
    lastCenterTap = { x: touch.clientX, y: touch.clientY, time: now }
    return false
  }

  function onTouchEnd(e: TouchEvent) {
    if (pinchGestureActive) {
      pinchStartDistance = 0
      clearHudToggleTimer()
      lastCenterTap = null
      centerTapCandidate = false
      if (e.touches.length === 1) {
        const remaining = e.touches[0]
        const canContinuePan = zoom.value.scale > 1.01 || canPanAtRest(containerSize(), contentSize())
        if (canContinuePan) {
          touchStartX = remaining.clientX
          touchStartY = remaining.clientY
          touchStartTime = Date.now()
          isTouching = true
          isHorizontalSwiping = false
          isPanning = true
          panStartZoom = { ...zoom.value }
          hasPanned = true
          isInteracting.value = true
        } else {
          isTouching = false
          isPanning = false
          hasPanned = false
          isInteracting.value = false
        }
        suppressTapHudUntil = Date.now() + 400
        markJustSwiped()
        return
      }
      if (e.touches.length === 0) {
        pinchGestureActive = false
        isPanning = false
        hasPanned = false
        isInteracting.value = false
        suppressTapHudUntil = Date.now() + 400
        markJustSwiped()
        resetSwipeState()
        return
      }
      return
    }
    if (!isTouching) {
      centerTapCandidate = false
      isInteracting.value = false
      resetSwipeState()
      return
    }
    const now = Date.now()
    const dt = Math.max(1, now - touchStartTime)
    const touch = e.changedTouches[0]
    const dx = touch ? touch.clientX - touchStartX : 0
    const dy = touch ? touch.clientY - touchStartY : 0

    if (isPanning) {
      const panned = hasPanned
      isPanning = false
      hasPanned = false
      isInteracting.value = false
      if (panned) {
        lastCenterTap = null
        clearHudToggleTimer()
        markJustSwiped()
      } else {
        tryHandleCenterTouchTap(touch, dt, dx, dy)
      }
      centerTapCandidate = false
      resetSwipeState()
      return
    }

    const absDx = Math.abs(dx)
    const absDy = Math.abs(dy)
    const velocity = dx / dt

    pinchStartDistance = 0
    isInteracting.value = false
    if (zoom.value.scale > 1.01) {
      centerTapCandidate = false
      resetSwipeState()
      return
    }
    if (isHorizontalSwiping || (absDx > 40 && absDx > absDy * 1.2 && dt < 600)) {
      centerTapCandidate = false
      lastCenterTap = null
      clearHudToggleTimer()
      markJustSwiped()

      if (dx < -40 || velocity < -0.3) {
        onPageAction(pageActionForHorizontalGesture(readingDirection.value, 'left'))
      } else if (dx > 40 || velocity > 0.3) {
        onPageAction(pageActionForHorizontalGesture(readingDirection.value, 'right'))
      }
    } else {
      tryHandleCenterTouchTap(touch, dt, dx, dy)
    }

    centerTapCandidate = false
    resetSwipeState()
  }

  function onTouchCancel() {
    clearHudToggleTimer()
    lastCenterTap = null
    centerTapCandidate = false
    pinchStartDistance = 0
    pinchGestureActive = false
    isPanning = false
    hasPanned = false
    isInteracting.value = false
    resetSwipeState()
  }

  function handleViewerBodyClick(event?: MouseEvent) {
    if (justSwiped.value || Date.now() < suppressTapHudUntil) return
    if (event && event.detail > 1) {
      clearHudToggleTimer()
      return
    }
    clearHudToggleTimer()
    hudToggleTimer = setTimeout(() => {
      hudToggleTimer = undefined
      if (!justSwiped.value && Date.now() >= suppressTapHudUntil) {
        onToggleHud()
      }
    }, SINGLE_TAP_HUD_DELAY_MS)
  }

  if (getCurrentInstance()) {
    onUnmounted(() => {
      resetGestureState()
    })
  }

  return {
    fitMode,
    zoom,
    viewerBody,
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
  }
}
