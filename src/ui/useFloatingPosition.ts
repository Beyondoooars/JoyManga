import { nextTick, onBeforeUnmount, ref, watch, type Ref } from 'vue'

export interface FloatingAnchorPoint {
  x: number
  y: number
}

const VIEWPORT_MARGIN = 10
const ANCHOR_GAP = 6

/**
 * 平板与桌面端锚定浮层定位：自动在视口边界内夹紧并在底部空间不足时向上翻转，
 * 外部滚动或窗口缩放时自动关闭，面板内部选项列表滚动则保持打开。
 */
export function useFloatingPosition(options: {
  open: Ref<boolean>
  anchorEl?: Ref<HTMLElement | null>
  point?: () => FloatingAnchorPoint | undefined
  placement?: () => 'bottom-start' | 'bottom-end'
  matchTriggerWidth?: boolean
  panelEl: Ref<HTMLElement | null>
  onRequestClose: () => void
}) {
  const floatingStyle = ref<Record<string, string>>({
    top: '0px',
    left: '0px',
    visibility: 'hidden',
  })

  let attached = false

  function updatePosition() {
    if (typeof window === 'undefined' || !options.open.value) return
    const panel = options.panelEl.value
    const vw = window.innerWidth || 390
    const vh = window.innerHeight || 884
    const placement = options.placement?.() ?? 'bottom-start'

    let anchorTop: number
    let anchorBottom: number
    let anchorLeft: number
    let anchorRight: number
    let triggerWidth = 0

    const pt = options.point?.()
    const trigger = options.anchorEl?.value
    if (pt) {
      anchorTop = pt.y
      anchorBottom = pt.y
      anchorLeft = pt.x
      anchorRight = pt.x
    } else if (trigger) {
      const rect = trigger.getBoundingClientRect()
      anchorTop = rect.top
      anchorBottom = rect.bottom + ANCHOR_GAP
      anchorLeft = rect.left
      anchorRight = rect.right
      triggerWidth = rect.width
    } else {
      return
    }

    const panelRect = panel?.getBoundingClientRect()
    const rawWidth = Math.max(panelRect?.width ?? 180, options.matchTriggerWidth ? triggerWidth : 0)
    const width = Math.min(rawWidth, vw - VIEWPORT_MARGIN * 2)
    const rawHeight = panelRect?.height ?? 220

    const spaceBelow = vh - anchorBottom - VIEWPORT_MARGIN
    const spaceAbove = (pt ? pt.y : anchorTop - ANCHOR_GAP) - VIEWPORT_MARGIN
    const placeAbove = spaceBelow < Math.min(rawHeight, 200) && spaceAbove > spaceBelow

    const maxHeight = Math.max(140, Math.min(360, placeAbove ? spaceAbove : spaceBelow))
    const actualHeight = Math.min(rawHeight, maxHeight)

    let top = placeAbove ? (pt ? pt.y : anchorTop - ANCHOR_GAP) - actualHeight : anchorBottom
    top = Math.max(VIEWPORT_MARGIN, Math.min(top, vh - VIEWPORT_MARGIN - actualHeight))

    let left = placement === 'bottom-end' ? anchorRight - width : anchorLeft
    left = Math.max(VIEWPORT_MARGIN, Math.min(left, vw - VIEWPORT_MARGIN - width))

    const style: Record<string, string> = {
      top: `${Math.round(top)}px`,
      left: `${Math.round(left)}px`,
      maxHeight: `${Math.round(maxHeight)}px`,
      transformOrigin: `${placement === 'bottom-end' ? 'right' : 'left'} ${placeAbove ? 'bottom' : 'top'}`,
      visibility: 'visible',
    }
    if (options.matchTriggerWidth && triggerWidth > 0) {
      style.minWidth = `${Math.round(Math.min(triggerWidth, vw - VIEWPORT_MARGIN * 2))}px`
    }
    floatingStyle.value = style
  }

  function onExternalScroll(event: Event) {
    const panel = options.panelEl.value
    if (panel && event.target instanceof Node && panel.contains(event.target)) {
      return
    }
    options.onRequestClose()
  }

  function onResize() {
    options.onRequestClose()
  }

  function onPointerDownOutside(event: Event) {
    const target = event.target as Node | null
    if (!target) return
    if (options.panelEl.value?.contains(target)) return
    if (options.anchorEl?.value?.contains(target)) return
    options.onRequestClose()
  }

  function attachListeners() {
    if (attached || typeof window === 'undefined') return
    attached = true
    window.addEventListener('scroll', onExternalScroll, { capture: true, passive: true })
    window.addEventListener('resize', onResize, { passive: true })
    document.addEventListener('pointerdown', onPointerDownOutside, true)
  }

  function detachListeners() {
    if (!attached || typeof window === 'undefined') return
    attached = false
    window.removeEventListener('scroll', onExternalScroll, true)
    window.removeEventListener('resize', onResize)
    document.removeEventListener('pointerdown', onPointerDownOutside, true)
  }

  watch(
    options.open,
    async (isOpen) => {
      if (isOpen) {
        floatingStyle.value = { top: '0px', left: '0px', visibility: 'hidden' }
        await nextTick()
        updatePosition()
        attachListeners()
      } else {
        detachListeners()
      }
    },
    { immediate: true },
  )

  onBeforeUnmount(detachListeners)

  return {
    floatingStyle,
    updatePosition,
  }
}
