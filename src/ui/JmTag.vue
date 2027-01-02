<script setup lang="ts">
import { useSlots } from 'vue'
import type { ButtonSize, ButtonType } from './types.ts'

withDefaults(
  defineProps<{
    type?: ButtonType
    size?: ButtonSize
    round?: boolean
    bordered?: boolean
  }>(),
  {
    type: 'default',
    size: 'medium',
    round: false,
    bordered: true,
  },
)

const slots = useSlots()
</script>

<template>
  <span
    class="jm-ui-tag"
    :class="[
      `jm-ui-tag--${type}`,
      `jm-ui-tag--${size}`,
      {
        'jm-ui-tag--round': round,
        'jm-ui-tag--unbordered': !bordered,
      },
    ]">
    <span v-if="slots.icon" class="jm-ui-btn__icon">
      <slot name="icon" />
    </span>
    <slot />
  </span>
</template>
