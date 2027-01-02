<script setup lang="ts">
import { nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { registerBackHandler } from '../composables/useAndroidBack.ts'

const props = withDefaults(
  defineProps<{
    show?: boolean
    maskClosable?: boolean
    closeOnEsc?: boolean
    autoFocus?: boolean
    trapFocus?: boolean
    zIndex?: number
  }>(),
  {
    show: false,
    maskClosable: true,
    closeOnEsc: true,
    autoFocus: true,
    trapFocus: true,
    zIndex: undefined,
  },
)

const emit = defineEmits<{
  'update:show': [value: boolean]
  'after-leave': []
  'mask-click': [event: MouseEvent]
  esc: []
}>()

const panelRef = ref<HTMLElement | null>(null)
let previousActiveEl: HTMLElement | null = null
let unregisterBack: (() => void) | undefined

const FOCUSABLE_SELECTOR =
  'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])'

function getFocusableElements(): HTMLElement[] {
  const root = panelRef.value
  if (!root) return []
  return Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
    (el) => el.offsetParent !== null || el === document.activeElement,
  )
}

function handleBackdropClick(event: MouseEvent) {
  if (event.target !== event.currentTarget) return
  emit('mask-click', event)
  if (props.maskClosable) {
    emit('update:show', false)
  }
}

function handleKeydown(event: KeyboardEvent) {
  if (!props.trapFocus || event.key !== 'Tab') return
  const focusables = getFocusableElements()
  if (focusables.length === 0) {
    event.preventDefault()
    panelRef.value?.focus({ preventScroll: true })
    return
  }
  const first = focusables[0]
  const last = focusables[focusables.length - 1]
  const active = document.activeElement as HTMLElement | null
  if (event.shiftKey) {
    if (!active || active === first || !panelRef.value?.contains(active)) {
      event.preventDefault()
      last.focus({ preventScroll: true })
    }
  } else if (!active || active === last || !panelRef.value?.contains(active)) {
    event.preventDefault()
    first.focus({ preventScroll: true })
  }
}

function detachBack() {
  unregisterBack?.()
  unregisterBack = undefined
}

watch(
  () => props.show,
  async (open) => {
    detachBack()
    if (open) {
      if (typeof document !== 'undefined' && document.activeElement instanceof HTMLElement) {
        previousActiveEl = document.activeElement
      }
      if (props.closeOnEsc) {
        // 优先级 55：低于已有业务弹窗自身的 useBackHandler (60/110)，不会发生双次弹栈；独立使用时自动支持返回键与 Esc。
        unregisterBack = registerBackHandler(() => {
          if (!props.show) return false
          emit('esc')
          emit('update:show', false)
          return true
        }, 55)
      }
      if (props.autoFocus) {
        await nextTick()
        const focusables = getFocusableElements()
        const target = focusables[0] ?? panelRef.value
        target?.focus({ preventScroll: true })
      }
    } else if (previousActiveEl && typeof previousActiveEl.focus === 'function') {
      const toRestore = previousActiveEl
      previousActiveEl = null
      await nextTick()
      if (typeof document !== 'undefined' && document.contains(toRestore)) {
        toRestore.focus({ preventScroll: true })
      }
    }
  },
  { immediate: true },
)

onBeforeUnmount(() => {
  detachBack()
  previousActiveEl = null
})
</script>

<template>
  <Teleport to="body">
    <Transition name="jm-modal" @after-leave="emit('after-leave')">
      <div
        v-if="show"
        class="jm-ui-modal-root"
        :style="zIndex !== undefined ? { zIndex: String(zIndex) } : undefined"
        @click="handleBackdropClick"
        @keydown="handleKeydown">
        <div ref="panelRef" class="jm-ui-modal-panel" tabindex="-1">
          <slot />
        </div>
      </div>
    </Transition>
  </Teleport>
</template>
