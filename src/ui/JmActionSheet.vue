<script setup lang="ts">
import { onBeforeUnmount, ref, toRef, watch } from 'vue'
import JmIcon from '../components/JmIcon.vue'
import { registerBackHandler } from '../composables/useAndroidBack.ts'
import { useLayoutTier } from '../composables/useLayoutTier.ts'
import { RenderVNode } from './RenderVNode.ts'
import type { ActionSheetOption } from './types.ts'
import { useFloatingPosition } from './useFloatingPosition.ts'
import { useSheetSwipe } from './useSheetSwipe.ts'

const props = withDefaults(
  defineProps<{
    show: boolean
    title?: string
    subtitle?: string
    options: ReadonlyArray<ActionSheetOption>
    x?: number
    y?: number
    placement?: 'bottom-end' | 'bottom-start'
  }>(),
  {
    title: undefined,
    subtitle: undefined,
    x: undefined,
    y: undefined,
    placement: 'bottom-end',
  },
)

const emit = defineEmits<{
  'update:show': [show: boolean]
  select: [key: string]
  clickoutside: []
}>()

const { isTablet } = useLayoutTier()
const openRef = toRef(props, 'show')
const panelRef = ref<HTMLElement | null>(null)
const listRef = ref<HTMLElement | null>(null)
let unregisterBack: (() => void) | undefined

function requestClose(fromOutside = false) {
  if (!props.show) return
  if (fromOutside) emit('clickoutside')
  emit('update:show', false)
}

const {
  sheetStyle,
  reset: resetSwipe,
  onTouchStart,
  onTouchMove,
  onTouchEnd,
} = useSheetSwipe(() => requestClose(false))

const { floatingStyle } = useFloatingPosition({
  open: openRef,
  point: () => (props.x !== undefined && props.y !== undefined ? { x: props.x, y: props.y } : undefined),
  placement: () => props.placement,
  panelEl: panelRef,
  onRequestClose: () => requestClose(true),
})

function handleSelect(option: ActionSheetOption) {
  if (option.disabled) return
  emit('select', option.key)
  emit('update:show', false)
}

function handleBackdropClick(event: MouseEvent) {
  if (event.target === event.currentTarget) {
    requestClose(true)
  }
}

function detachBack() {
  unregisterBack?.()
  unregisterBack = undefined
}

watch(
  () => props.show,
  (isOpen) => {
    detachBack()
    resetSwipe()
    if (isOpen) {
      unregisterBack = registerBackHandler(() => {
        if (!props.show) return false
        requestClose(false)
        return true
      }, 120)
    }
  },
  { immediate: true },
)

onBeforeUnmount(detachBack)
</script>

<template>
  <Teleport to="body">
    <Transition v-if="!isTablet" name="jm-sheet">
      <div v-if="show" class="jm-ui-sheet-backdrop" @click="handleBackdropClick">
        <div
          ref="panelRef"
          class="jm-ui-sheet"
          :style="sheetStyle"
          role="dialog"
          aria-modal="true"
          :aria-label="title ?? '操作菜单'">
          <div
            class="jm-ui-sheet__grabber-area"
            @touchstart="onTouchStart($event)"
            @touchmove="onTouchMove($event)"
            @touchend="onTouchEnd"
            @touchcancel="onTouchEnd">
            <span class="jm-ui-sheet__handle" aria-hidden="true"></span>
            <div v-if="title || subtitle" class="jm-ui-sheet__header">
              <strong v-if="title" class="jm-ui-sheet__title">{{ title }}</strong>
              <span v-if="subtitle" class="jm-ui-sheet__subtitle">{{ subtitle }}</span>
            </div>
          </div>

          <div
            ref="listRef"
            class="jm-ui-action-list"
            role="menu"
            @touchstart="onTouchStart($event, { scrollEl: listRef, fromBody: true })"
            @touchmove="onTouchMove($event, listRef)"
            @touchend="onTouchEnd"
            @touchcancel="onTouchEnd">
            <button
              v-for="option in options"
              :key="option.key"
              type="button"
              role="menuitem"
              class="jm-ui-action-item"
              :class="{ 'is-danger': Boolean(option.danger) }"
              :disabled="Boolean(option.disabled)"
              @click="handleSelect(option)">
              <span v-if="option.icon" class="jm-ui-action-item__icon" aria-hidden="true">
                <JmIcon v-if="typeof option.icon === 'string'" :name="option.icon" :size="18" />
                <RenderVNode v-else :content="option.icon" />
              </span>
              <span class="jm-truncate">{{ option.label }}</span>
            </button>
          </div>

          <div class="jm-ui-action-cancel-wrap">
            <button type="button" class="jm-ui-action-cancel" @click="requestClose(false)">取消</button>
          </div>
        </div>
      </div>
    </Transition>

    <Transition v-else name="jm-popover">
      <div v-if="show" ref="panelRef" class="jm-ui-popover" :style="floatingStyle" role="menu">
        <div class="jm-ui-action-list">
          <button
            v-for="option in options"
            :key="option.key"
            type="button"
            role="menuitem"
            class="jm-ui-action-item"
            :class="{ 'is-danger': Boolean(option.danger) }"
            :disabled="Boolean(option.disabled)"
            @click="handleSelect(option)">
            <span v-if="option.icon" class="jm-ui-action-item__icon" aria-hidden="true">
              <JmIcon v-if="typeof option.icon === 'string'" :name="option.icon" :size="16" />
              <RenderVNode v-else :content="option.icon" />
            </span>
            <span class="jm-truncate">{{ option.label }}</span>
          </button>
        </div>
      </div>
    </Transition>
  </Teleport>
</template>
