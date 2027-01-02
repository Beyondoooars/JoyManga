<script setup lang="ts" generic="V extends string | number = string | number">
import { computed, ref } from 'vue'
import JmIcon from '../components/JmIcon.vue'
import JmOptionPickerOverlay from './JmOptionPickerOverlay.vue'
import type { SelectOption } from './types.ts'

const props = withDefaults(
  defineProps<{
    value?: V
    options?: ReadonlyArray<SelectOption<V>>
    disabled?: boolean
    placeholder?: string
    size?: 'small' | 'medium' | 'large'
    title?: string
    ariaLabel?: string
  }>(),
  {
    value: undefined,
    options: () => [],
    disabled: false,
    placeholder: '请选择',
    size: 'medium',
    title: undefined,
    ariaLabel: undefined,
  },
)

const emit = defineEmits<{
  'update:value': [value: V]
}>()

const open = ref(false)
const triggerRef = ref<HTMLButtonElement | null>(null)

const selectedOption = computed(() => props.options.find((item) => item.value === props.value))

function toggleOpen() {
  if (props.disabled) return
  open.value = !open.value
}

function handleSelect(nextValue: V) {
  emit('update:value', nextValue)
}
</script>

<template>
  <button
    ref="triggerRef"
    type="button"
    role="combobox"
    class="jm-ui-select"
    :class="[
      `jm-ui-select--${size}`,
      {
        'is-open': open,
      },
    ]"
    :aria-expanded="open"
    :aria-haspopup="'listbox'"
    :aria-label="ariaLabel ?? title"
    :disabled="disabled"
    @click="toggleOpen"
    @keydown.down.prevent="!disabled && (open = true)"
    @keydown.up.prevent="!disabled && (open = true)">
    <span class="jm-ui-select__label" :class="{ 'is-placeholder': !selectedOption }">
      {{ selectedOption ? selectedOption.label : placeholder }}
    </span>
    <span class="jm-ui-select__arrow" aria-hidden="true">
      <JmIcon name="chevron-down" :size="15" />
    </span>
  </button>

  <JmOptionPickerOverlay
    v-model:open="open"
    :value="value"
    :options="options"
    :title="title"
    :anchor-el="triggerRef"
    :match-trigger-width="true"
    @select="handleSelect" />
</template>
