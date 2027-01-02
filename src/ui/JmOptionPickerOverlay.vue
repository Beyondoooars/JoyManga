<script setup lang="ts" generic="V extends string | number = string | number">
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import JmIcon from '../components/JmIcon.vue'
import { registerBackHandler } from '../composables/useAndroidBack.ts'
import { useLayoutTier } from '../composables/useLayoutTier.ts'
import type { SelectOption } from './types.ts'
import { useFloatingPosition } from './useFloatingPosition.ts'
import { useSheetSwipe } from './useSheetSwipe.ts'

const props = withDefaults(
  defineProps<{
    open: boolean
    value?: V
    options: ReadonlyArray<SelectOption<V>>
    title?: string
    anchorEl?: HTMLElement | null
    matchTriggerWidth?: boolean
    placement?: 'bottom-start' | 'bottom-end'
  }>(),
  {
    value: undefined,
    title: undefined,
    anchorEl: null,
    matchTriggerWidth: false,
    placement: 'bottom-start',
  },
)

const emit = defineEmits<{
  'update:open': [open: boolean]
  select: [value: V]
}>()

const { isTablet } = useLayoutTier()
const openRef = computed(() => props.open)
const anchorRef = computed(() => props.anchorEl ?? null)
const panelRef = ref<HTMLElement | null>(null)
const listRef = ref<HTMLElement | null>(null)
let unregisterBack: (() => void) | undefined

function requestClose() {
  if (props.open) {
    emit('update:open', false)
  }
}

const { sheetStyle, reset: resetSwipe, onTouchStart, onTouchMove, onTouchEnd } = useSheetSwipe(requestClose)

const { floatingStyle } = useFloatingPosition({
  open: openRef,
  anchorEl: anchorRef,
  placement: () => props.placement,
  matchTriggerWidth: props.matchTriggerWidth,
  panelEl: panelRef,
  onRequestClose: requestClose,
})

function chooseOption(option: SelectOption<V>) {
  if (option.disabled) return
  emit('select', option.value)
  requestClose()
}

function handleSheetBackdropClick(event: MouseEvent) {
  if (event.target === event.currentTarget) {
    requestClose()
  }
}

function detachBack() {
  unregisterBack?.()
  unregisterBack = undefined
}

watch(
  () => props.open,
  async (isOpen) => {
    detachBack()
    resetSwipe()
    if (isOpen) {
      unregisterBack = registerBackHandler(() => {
        if (!props.open) return false
        requestClose()
        return true
      }, 120)
      await nextTick()
      const selectedEl = listRef.value?.querySelector<HTMLElement>('.jm-ui-option.is-selected')
      selectedEl?.scrollIntoView?.({ block: 'nearest' })
    }
  },
  { immediate: true },
)

onBeforeUnmount(detachBack)
</script>

<template>
  <Teleport to="body">
    <Transition v-if="!isTablet" name="jm-sheet">
      <div v-if="open" class="jm-ui-sheet-backdrop" @click="handleSheetBackdropClick">
        <div ref="panelRef" class="jm-ui-sheet" :style="sheetStyle" role="dialog" aria-modal="true" :aria-label="title">
          <div
            class="jm-ui-sheet__grabber-area"
            @touchstart="onTouchStart($event)"
            @touchmove="onTouchMove($event)"
            @touchend="onTouchEnd"
            @touchcancel="onTouchEnd">
            <span class="jm-ui-sheet__handle" aria-hidden="true"></span>
            <div v-if="title" class="jm-ui-sheet__header">
              <strong class="jm-ui-sheet__title">{{ title }}</strong>
            </div>
          </div>

          <div
            ref="listRef"
            class="jm-ui-option-list"
            role="listbox"
            @touchstart="onTouchStart($event, { scrollEl: listRef, fromBody: true })"
            @touchmove="onTouchMove($event, listRef)"
            @touchend="onTouchEnd"
            @touchcancel="onTouchEnd">
            <button
              v-for="option in options"
              :key="String(option.value)"
              type="button"
              role="option"
              class="jm-ui-option"
              :class="{ 'is-selected': option.value === value }"
              :aria-selected="option.value === value"
              :disabled="Boolean(option.disabled)"
              @click="chooseOption(option)">
              <span class="jm-ui-option__label">{{ option.label }}</span>
              <span v-if="option.value === value" class="jm-ui-option__check" aria-hidden="true">
                <JmIcon name="check" :size="17" />
              </span>
            </button>
          </div>
        </div>
      </div>
    </Transition>

    <Transition v-else name="jm-popover">
      <div v-if="open" ref="panelRef" class="jm-ui-popover" :style="floatingStyle">
        <div ref="listRef" class="jm-ui-option-list" role="listbox">
          <button
            v-for="option in options"
            :key="String(option.value)"
            type="button"
            role="option"
            class="jm-ui-option"
            :class="{ 'is-selected': option.value === value }"
            :aria-selected="option.value === value"
            :disabled="Boolean(option.disabled)"
            @click="chooseOption(option)">
            <span class="jm-ui-option__label">{{ option.label }}</span>
            <span v-if="option.value === value" class="jm-ui-option__check" aria-hidden="true">
              <JmIcon name="check" :size="16" />
            </span>
          </button>
        </div>
      </div>
    </Transition>
  </Teleport>
</template>
