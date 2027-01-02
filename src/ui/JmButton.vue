<script setup lang="ts">
import { computed, useSlots } from 'vue'
import type { ButtonSize, ButtonType } from './types.ts'

const props = withDefaults(
  defineProps<{
    type?: ButtonType
    size?: ButtonSize
    secondary?: boolean
    tertiary?: boolean
    quaternary?: boolean
    ghost?: boolean
    block?: boolean
    round?: boolean
    circle?: boolean
    loading?: boolean
    disabled?: boolean
    attrType?: 'button' | 'submit' | 'reset'
  }>(),
  {
    type: 'default',
    size: 'medium',
    secondary: false,
    tertiary: false,
    quaternary: false,
    ghost: false,
    block: false,
    round: false,
    circle: false,
    loading: false,
    disabled: false,
    attrType: 'button',
  },
)

const emit = defineEmits<{
  click: [event: MouseEvent]
}>()

const slots = useSlots()
const isDisabled = computed(() => props.disabled || props.loading)
const spinnerSize = computed(() =>
  props.size === 'tiny' ? 12 : props.size === 'small' ? 14 : props.size === 'large' ? 18 : 16,
)

function handleClick(event: MouseEvent) {
  if (isDisabled.value) {
    event.preventDefault()
    return
  }
  emit('click', event)
}
</script>

<template>
  <button
    :type="attrType"
    class="jm-ui-btn"
    :class="[
      `jm-ui-btn--${type}`,
      `jm-ui-btn--${size}`,
      {
        'jm-ui-btn--secondary': secondary || ghost,
        'jm-ui-btn--tertiary': tertiary,
        'jm-ui-btn--quaternary': quaternary,
        'jm-ui-btn--block': block,
        'jm-ui-btn--round': round,
        'jm-ui-btn--circle': circle,
        'jm-ui-btn--loading': loading,
        'jm-ui-btn--disabled': isDisabled,
      },
    ]"
    :disabled="isDisabled"
    :aria-busy="loading || undefined"
    @click="handleClick">
    <span v-if="loading" class="jm-ui-btn__icon" aria-hidden="true">
      <svg class="jm-ui-spin__svg" :width="spinnerSize" :height="spinnerSize" viewBox="0 0 24 24" fill="none">
        <circle cx="12" cy="12" r="9" stroke="currentColor" stroke-opacity="0.25" stroke-width="2.4" />
        <path d="M12 3a9 9 0 0 1 9 9" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" />
      </svg>
    </span>
    <span v-else-if="slots.icon" class="jm-ui-btn__icon">
      <slot name="icon" />
    </span>
    <span v-if="slots.default" class="jm-ui-btn__label">
      <slot />
    </span>
  </button>
</template>
