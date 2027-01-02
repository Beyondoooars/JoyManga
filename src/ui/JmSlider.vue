<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from 'vue'

const props = withDefaults(
  defineProps<{
    value?: number
    min?: number
    max?: number
    step?: number
    disabled?: boolean
    reverse?: boolean
    tooltip?: boolean
    showTooltip?: boolean
    formatTooltip?: (value: number) => string
    ariaLabel?: string
  }>(),
  {
    value: 0,
    min: 0,
    max: 100,
    step: 1,
    disabled: false,
    reverse: false,
    tooltip: true,
    showTooltip: undefined,
    formatTooltip: undefined,
    ariaLabel: undefined,
  },
)

const emit = defineEmits<{
  'update:value': [value: number]
  updateValue: [value: number]
  dragstart: []
  dragend: []
}>()

const rootRef = ref<HTMLElement | null>(null)
const thumbRef = ref<HTMLElement | null>(null)
const dragging = ref(false)
const focused = ref(false)
let activePointerId: number | null = null

const safeMin = computed(() => props.min)
const safeMax = computed(() => Math.max(props.min, props.max))
const clampedValue = computed(() => Math.min(safeMax.value, Math.max(safeMin.value, props.value)))

const ratio = computed(() => {
  const span = safeMax.value - safeMin.value
  if (span <= 0) return 0
  return (clampedValue.value - safeMin.value) / span
})

const visualLeftPercent = computed(() => {
  const pct = ratio.value * 100
  return props.reverse ? 100 - pct : pct
})

const fillStyle = computed(() => {
  const pct = `${(ratio.value * 100).toFixed(4)}%`
  return props.reverse ? { right: '0', width: pct } : { left: '0', width: pct }
})

const tooltipEnabled = computed(() => (props.showTooltip ?? props.tooltip) !== false)
const tooltipVisible = computed(() => tooltipEnabled.value && (dragging.value || focused.value))
const tooltipText = computed(() =>
  props.formatTooltip ? props.formatTooltip(clampedValue.value) : String(clampedValue.value),
)

function snapToStep(raw: number): number {
  const step = props.step > 0 ? props.step : 1
  const stepped = safeMin.value + Math.round((raw - safeMin.value) / step) * step
  const precisionMatch = String(step).split('.')[1]
  const decimals = precisionMatch ? precisionMatch.length : 0
  const rounded = decimals > 0 ? Number(stepped.toFixed(decimals)) : Math.round(stepped)
  return Math.min(safeMax.value, Math.max(safeMin.value, rounded))
}

function emitNext(next: number) {
  if (next === props.value) return
  emit('update:value', next)
  emit('updateValue', next)
}

function updateFromClientX(clientX: number) {
  const el = rootRef.value
  if (!el) return
  const rect = el.getBoundingClientRect()
  if (rect.width <= 0) return
  let frac = (clientX - rect.left) / rect.width
  frac = Math.min(1, Math.max(0, frac))
  if (props.reverse) frac = 1 - frac
  const raw = safeMin.value + frac * (safeMax.value - safeMin.value)
  emitNext(snapToStep(raw))
}

function onPointerDown(event: PointerEvent) {
  if (props.disabled) return
  if (event.pointerType === 'mouse' && event.button !== 0) return
  activePointerId = event.pointerId
  dragging.value = true
  emit('dragstart')
  try {
    rootRef.value?.setPointerCapture?.(event.pointerId)
  } catch {
    // ignore unsupported pointer capture in synthetic events
  }
  updateFromClientX(event.clientX)
  thumbRef.value?.focus({ preventScroll: true })
}

function onPointerMove(event: PointerEvent) {
  if (!dragging.value || activePointerId !== event.pointerId) return
  updateFromClientX(event.clientX)
}

function endDrag(event: PointerEvent) {
  if (!dragging.value || (activePointerId !== null && activePointerId !== event.pointerId)) return
  try {
    rootRef.value?.releasePointerCapture?.(event.pointerId)
  } catch {
    // ignore
  }
  activePointerId = null
  dragging.value = false
  emit('dragend')
}

function onKeydown(event: KeyboardEvent) {
  if (props.disabled) return
  const step = props.step > 0 ? props.step : 1
  const dir = props.reverse ? -1 : 1
  if (event.key === 'ArrowRight' || event.key === 'ArrowUp') {
    event.preventDefault()
    const delta = event.key === 'ArrowRight' ? step * dir : step
    emitNext(snapToStep(clampedValue.value + delta))
  } else if (event.key === 'ArrowLeft' || event.key === 'ArrowDown') {
    event.preventDefault()
    const delta = event.key === 'ArrowLeft' ? -step * dir : -step
    emitNext(snapToStep(clampedValue.value + delta))
  } else if (event.key === 'Home') {
    event.preventDefault()
    emitNext(safeMin.value)
  } else if (event.key === 'End') {
    event.preventDefault()
    emitNext(safeMax.value)
  }
}

onBeforeUnmount(() => {
  activePointerId = null
  dragging.value = false
})
</script>

<template>
  <div
    ref="rootRef"
    class="jm-ui-slider"
    :class="{
      'is-dragging': dragging,
      'is-disabled': disabled,
    }"
    @pointerdown="onPointerDown"
    @pointermove="onPointerMove"
    @pointerup="endDrag"
    @pointercancel="endDrag">
    <div class="jm-ui-slider__rail">
      <div class="jm-ui-slider__fill" :style="fillStyle"></div>
    </div>
    <div class="jm-ui-slider__thumb-wrap" :style="{ left: `${visualLeftPercent.toFixed(4)}%` }">
      <Transition name="jm-popover">
        <div v-if="tooltipVisible" class="jm-ui-slider__tooltip" aria-hidden="true">
          {{ tooltipText }}
        </div>
      </Transition>
      <div
        ref="thumbRef"
        class="jm-ui-slider__thumb"
        role="slider"
        :tabindex="disabled ? -1 : 0"
        :aria-label="ariaLabel"
        :aria-valuemin="safeMin"
        :aria-valuemax="safeMax"
        :aria-valuenow="clampedValue"
        :aria-disabled="disabled || undefined"
        @focus="focused = true"
        @blur="focused = false"
        @keydown="onKeydown"></div>
    </div>
  </div>
</template>
