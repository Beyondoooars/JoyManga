import { computed, ref } from 'vue'

const DISMISS_DISTANCE_PX = 76
const DISMISS_VELOCITY_PX_PER_MS = 0.48

/**
 * 手机端底部抽屉（Bottom Sheet）下滑手势收起状态机。
 * 仅在手柄/标题区，或滚动列表已处于顶部（scrollTop <= 0）且向下拖拽时接管位移，无任何震动调用。
 */
export function useSheetSwipe(onDismiss: () => void) {
  const dragging = ref(false)
  const offsetY = ref(0)

  let active = false
  let startX = 0
  let startY = 0
  let lastY = 0
  let lastTime = 0
  let velocityY = 0
  let directionLocked: 'vertical' | 'horizontal' | null = null
  let fromScrollBody = false

  function reset() {
    active = false
    dragging.value = false
    offsetY.value = 0
    velocityY = 0
    directionLocked = null
    fromScrollBody = false
  }

  function onTouchStart(event: TouchEvent, options?: { scrollEl?: HTMLElement | null; fromBody?: boolean }) {
    if (event.touches.length !== 1) return
    if (options?.fromBody && options.scrollEl && options.scrollEl.scrollTop > 1) {
      reset()
      return
    }
    const touch = event.touches[0]
    active = true
    fromScrollBody = Boolean(options?.fromBody)
    startX = touch.clientX
    startY = touch.clientY
    lastY = touch.clientY
    lastTime = performance.now()
    velocityY = 0
    directionLocked = null
  }

  function onTouchMove(event: TouchEvent, scrollEl?: HTMLElement | null) {
    if (!active || event.touches.length !== 1) return
    const touch = event.touches[0]
    const dx = touch.clientX - startX
    const dy = touch.clientY - startY

    if (directionLocked === null) {
      if (Math.abs(dx) < 6 && Math.abs(dy) < 6) return
      if (Math.abs(dx) > Math.abs(dy)) {
        directionLocked = 'horizontal'
        reset()
        return
      }
      if (fromScrollBody && (dy <= 0 || (scrollEl && scrollEl.scrollTop > 1))) {
        reset()
        return
      }
      directionLocked = 'vertical'
    }

    if (dy <= 0) {
      offsetY.value = 0
      if (fromScrollBody) {
        reset()
      }
      return
    }

    if (event.cancelable) event.preventDefault()
    const now = performance.now()
    const dt = now - lastTime
    if (dt > 0) {
      velocityY = (touch.clientY - lastY) / dt
      lastY = touch.clientY
      lastTime = now
    }
    dragging.value = true
    offsetY.value = dy
  }

  function onTouchEnd() {
    if (!active) return
    const shouldDismiss =
      dragging.value && (offsetY.value >= DISMISS_DISTANCE_PX || velocityY >= DISMISS_VELOCITY_PX_PER_MS)
    reset()
    if (shouldDismiss) {
      onDismiss()
    }
  }

  const sheetStyle = computed(() =>
    offsetY.value > 0
      ? {
          transform: `translate3d(0, ${Math.round(offsetY.value)}px, 0)`,
          transition: dragging.value ? 'none' : undefined,
        }
      : undefined,
  )

  return {
    dragging,
    offsetY,
    sheetStyle,
    reset,
    onTouchStart,
    onTouchMove,
    onTouchEnd,
  }
}
