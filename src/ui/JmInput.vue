<script setup lang="ts">
import { computed, nextTick, ref, useSlots, watch, type InputHTMLAttributes, type TextareaHTMLAttributes } from 'vue'
import JmIcon from '../components/JmIcon.vue'
import type { ControlSize, JmInputInst } from './types.ts'

const props = withDefaults(
  defineProps<{
    value?: string | null
    type?: 'text' | 'password' | 'textarea'
    placeholder?: string
    disabled?: boolean
    readonly?: boolean
    clearable?: boolean
    showPasswordOn?: 'click' | 'mousedown'
    maxlength?: number
    rows?: number
    autosize?: boolean | { minRows?: number; maxRows?: number }
    size?: ControlSize
    ariaLabel?: string
    inputProps?: InputHTMLAttributes & TextareaHTMLAttributes
  }>(),
  {
    value: '',
    type: 'text',
    placeholder: '',
    disabled: false,
    readonly: false,
    clearable: false,
    showPasswordOn: undefined,
    maxlength: undefined,
    rows: 3,
    autosize: false,
    size: 'medium',
    ariaLabel: undefined,
    inputProps: undefined,
  },
)

const emit = defineEmits<{
  'update:value': [value: string]
  input: [value: string]
  change: [value: string]
  focus: [event: FocusEvent]
  blur: [event: FocusEvent]
  keydown: [event: KeyboardEvent]
  keyup: [event: KeyboardEvent]
  clear: []
}>()

const slots = useSlots()
const inputElRef = ref<HTMLInputElement | HTMLTextAreaElement | null>(null)
const focused = ref(false)
const passwordVisible = ref(false)

const normalizedValue = computed(() => props.value ?? '')
const effectiveType = computed(() => {
  if (props.type === 'password') {
    return passwordVisible.value ? 'text' : 'password'
  }
  return 'text'
})
const showClear = computed(
  () => props.clearable && !props.disabled && !props.readonly && normalizedValue.value.length > 0,
)
const showPasswordToggle = computed(() => props.type === 'password' && Boolean(props.showPasswordOn) && !props.disabled)

function adjustTextareaHeight() {
  if (props.type !== 'textarea' || !props.autosize) return
  const el = inputElRef.value
  if (!(el instanceof HTMLTextAreaElement)) return
  el.style.height = 'auto'
  const lineHeight = 21
  const minRows = typeof props.autosize === 'object' ? (props.autosize.minRows ?? 2) : 2
  const maxRows = typeof props.autosize === 'object' ? props.autosize.maxRows : undefined
  let target = Math.max(el.scrollHeight, minRows * lineHeight)
  if (maxRows !== undefined) {
    target = Math.min(target, maxRows * lineHeight + 16)
  }
  el.style.height = `${target}px`
}

watch(
  () => props.value,
  () => {
    if (props.type === 'textarea' && props.autosize) {
      void nextTick(adjustTextareaHeight)
    }
  },
)

function handleInput(event: Event) {
  const next = (event.target as HTMLInputElement | HTMLTextAreaElement).value
  emit('update:value', next)
  emit('input', next)
  if (props.type === 'textarea' && props.autosize) {
    adjustTextareaHeight()
  }
}

function handleChange(event: Event) {
  emit('change', (event.target as HTMLInputElement | HTMLTextAreaElement).value)
}

function handleFocus(event: FocusEvent) {
  focused.value = true
  emit('focus', event)
}

function handleBlur(event: FocusEvent) {
  focused.value = false
  if (props.showPasswordOn === 'mousedown') {
    passwordVisible.value = false
  }
  emit('blur', event)
}

function handleClear(event: MouseEvent) {
  event.preventDefault()
  emit('update:value', '')
  emit('input', '')
  emit('change', '')
  emit('clear')
  inputElRef.value?.focus()
}

function onPasswordToggleClick(event: MouseEvent) {
  event.preventDefault()
  if (props.showPasswordOn === 'click') {
    passwordVisible.value = !passwordVisible.value
    inputElRef.value?.focus()
  }
}

function onPasswordToggleMousedown(event: MouseEvent) {
  event.preventDefault()
  if (props.showPasswordOn === 'mousedown') {
    passwordVisible.value = true
  }
}

function onPasswordToggleMouseup() {
  if (props.showPasswordOn === 'mousedown') {
    passwordVisible.value = false
  }
}

function focus() {
  inputElRef.value?.focus()
}

function blur() {
  inputElRef.value?.blur()
}

function select() {
  inputElRef.value?.select()
}

defineExpose<JmInputInst>({
  focus,
  blur,
  select,
  get inputElRef() {
    return inputElRef.value
  },
})
</script>

<template>
  <div
    class="jm-ui-input"
    :class="[
      `jm-ui-input--${size}`,
      {
        'jm-ui-input--textarea': type === 'textarea',
        'is-focused': focused,
        'is-disabled': disabled,
      },
    ]"
    @click="inputElRef?.focus()">
    <div class="jm-ui-input__wrapper">
      <span v-if="slots.prefix" class="jm-ui-input__prefix">
        <slot name="prefix" />
      </span>

      <textarea
        v-if="type === 'textarea'"
        ref="inputElRef"
        v-bind="inputProps"
        class="jm-ui-input__el"
        :value="normalizedValue"
        :placeholder="placeholder"
        :disabled="disabled"
        :readonly="readonly"
        :maxlength="maxlength"
        :rows="rows"
        :aria-label="ariaLabel"
        @input="handleInput"
        @change="handleChange"
        @focus="handleFocus"
        @blur="handleBlur"
        @keydown="emit('keydown', $event)"
        @keyup="emit('keyup', $event)" />
      <input
        v-else
        ref="inputElRef"
        v-bind="inputProps"
        class="jm-ui-input__el"
        :type="effectiveType"
        :value="normalizedValue"
        :placeholder="placeholder"
        :disabled="disabled"
        :readonly="readonly"
        :maxlength="maxlength"
        :aria-label="ariaLabel"
        @input="handleInput"
        @change="handleChange"
        @focus="handleFocus"
        @blur="handleBlur"
        @keydown="emit('keydown', $event)"
        @keyup="emit('keyup', $event)" />
    </div>

    <span v-if="showClear || showPasswordToggle || slots.suffix" class="jm-ui-input__suffix">
      <button
        v-if="showClear"
        type="button"
        class="jm-ui-input__action"
        tabindex="-1"
        aria-label="清空输入"
        @mousedown.prevent
        @click.stop="handleClear">
        <JmIcon name="close" :size="13" />
      </button>
      <button
        v-if="showPasswordToggle"
        type="button"
        class="jm-ui-input__action"
        tabindex="-1"
        :aria-label="passwordVisible ? '隐藏密码' : '显示密码'"
        @mousedown="onPasswordToggleMousedown"
        @mouseup="onPasswordToggleMouseup"
        @mouseleave="onPasswordToggleMouseup"
        @click.stop="onPasswordToggleClick">
        <svg
          v-if="passwordVisible"
          width="15"
          height="15"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.35"
          stroke-linecap="round"
          stroke-linejoin="round"
          aria-hidden="true">
          <path d="M1.5 8s2.4-4.25 6.5-4.25S14.5 8 14.5 8s-2.4 4.25-6.5 4.25S1.5 8 1.5 8Z" />
          <circle cx="8" cy="8" r="2" />
        </svg>
        <svg
          v-else
          width="15"
          height="15"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.35"
          stroke-linecap="round"
          stroke-linejoin="round"
          aria-hidden="true">
          <path d="M2.25 2.25 13.75 13.75" />
          <path d="M6.6 6.6a2 2 0 0 0 2.8 2.8" />
          <path d="M4.1 4.25C2.55 5.3 1.5 8 1.5 8s2.4 4.25 6.5 4.25c1.45 0 2.7-.48 3.72-1.15" />
          <path d="M6.5 3.92A6.9 6.9 0 0 1 8 3.75c4.1 0 6.5 4.25 6.5 4.25a11.3 11.3 0 0 1-1.65 2.35" />
        </svg>
      </button>
      <slot name="suffix" />
    </span>
  </div>
</template>
