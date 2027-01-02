<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { ControlSize } from './types.ts'

const props = withDefaults(
  defineProps<{
    value?: number | null
    min?: number
    max?: number
    step?: number
    precision?: number
    disabled?: boolean
    placeholder?: string
    showButton?: boolean
    size?: ControlSize
    ariaLabel?: string
  }>(),
  {
    value: null,
    min: undefined,
    max: undefined,
    step: 1,
    precision: undefined,
    disabled: false,
    placeholder: '',
    showButton: true,
    size: 'medium',
    ariaLabel: undefined,
  },
)

const emit = defineEmits<{
  'update:value': [value: number | null]
  focus: [event: FocusEvent]
  blur: [event: FocusEvent]
}>()

const focused = ref(false)
const draft = ref(props.value != null && Number.isFinite(props.value) ? String(props.value) : '')

function normalizeNumber(num: number): number {
  let next = num
  if (props.precision !== undefined && props.precision >= 0) {
    const factor = 10 ** props.precision
    next = Math.round(next * factor) / factor
  }
  if (props.min !== undefined && next < props.min) next = props.min
  if (props.max !== undefined && next > props.max) next = props.max
  return next
}

watch(
  () => props.value,
  (val) => {
    if (!focused.value) {
      draft.value = val != null && Number.isFinite(val) ? String(val) : ''
    }
  },
)

const canStepDown = computed(
  () => !props.disabled && (props.min === undefined || (props.value ?? props.min) > props.min),
)
const canStepUp = computed(() => !props.disabled && (props.max === undefined || (props.value ?? props.max) < props.max))

function handleInput(event: Event) {
  const raw = (event.target as HTMLInputElement).value
  draft.value = raw
  const trimmed = raw.trim()
  if (trimmed === '') {
    emit('update:value', null)
    return
  }
  if (trimmed === '-' || trimmed === '.') return
  const parsed = Number(trimmed)
  if (Number.isFinite(parsed)) {
    const rounded =
      props.precision !== undefined && props.precision >= 0
        ? Math.round(parsed * 10 ** props.precision) / 10 ** props.precision
        : parsed
    emit('update:value', rounded)
  }
}

function commitDraft() {
  const trimmed = draft.value.trim()
  if (trimmed === '') {
    draft.value = ''
    emit('update:value', null)
    return
  }
  const parsed = Number(trimmed)
  if (!Number.isFinite(parsed)) {
    draft.value = props.value != null && Number.isFinite(props.value) ? String(props.value) : ''
    return
  }
  const normalized = normalizeNumber(parsed)
  draft.value = String(normalized)
  if (normalized !== props.value) {
    emit('update:value', normalized)
  }
}

function handleFocus(event: FocusEvent) {
  focused.value = true
  emit('focus', event)
}

function handleBlur(event: FocusEvent) {
  focused.value = false
  commitDraft()
  emit('blur', event)
}

function stepBy(delta: number) {
  if (props.disabled) return
  const base = props.value != null && Number.isFinite(props.value) ? props.value : (props.min ?? 0)
  const next = normalizeNumber(base + delta * props.step)
  draft.value = String(next)
  emit('update:value', next)
}
</script>

<template>
  <div
    class="jm-ui-input"
    :class="[
      `jm-ui-input--${size}`,
      {
        'is-focused': focused,
        'is-disabled': disabled,
      },
    ]">
    <div class="jm-ui-input__wrapper">
      <input
        class="jm-ui-input__el jm-tabular"
        type="text"
        :inputmode="precision === 0 ? 'numeric' : 'decimal'"
        role="spinbutton"
        :aria-valuemin="min"
        :aria-valuemax="max"
        :aria-valuenow="value ?? undefined"
        :aria-label="ariaLabel"
        :value="draft"
        :placeholder="placeholder"
        :disabled="disabled"
        @input="handleInput"
        @focus="handleFocus"
        @blur="handleBlur"
        @keydown.up.prevent="stepBy(1)"
        @keydown.down.prevent="stepBy(-1)"
        @keydown.enter="commitDraft" />
    </div>
    <span v-if="showButton" class="jm-ui-input-number__steppers">
      <button
        type="button"
        class="jm-ui-input-number__step"
        :disabled="!canStepDown"
        aria-label="减少"
        tabindex="-1"
        @mousedown.prevent
        @click="stepBy(-1)">
        −
      </button>
      <button
        type="button"
        class="jm-ui-input-number__step"
        :disabled="!canStepUp"
        aria-label="增加"
        tabindex="-1"
        @mousedown.prevent
        @click="stepBy(1)">
        +
      </button>
    </span>
  </div>
</template>
