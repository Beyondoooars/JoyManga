<script setup lang="ts">
import { computed, useSlots } from 'vue'

const props = withDefaults(
  defineProps<{
    size?: 'small' | 'medium' | 'large' | number
    show?: boolean
    description?: string
  }>(),
  {
    size: 'medium',
    show: true,
    description: undefined,
  },
)

const slots = useSlots()
const hasDefaultSlot = computed(() => Boolean(slots.default))

const pixelSize = computed(() => {
  if (typeof props.size === 'number') return Math.max(12, props.size)
  if (props.size === 'small') return 18
  if (props.size === 'large') return 36
  return 26
})

const strokeWidth = computed(() => (pixelSize.value <= 18 ? 2.2 : pixelSize.value >= 32 ? 2.5 : 2.35))
</script>

<template>
  <div v-if="hasDefaultSlot" class="jm-ui-spin-wrap">
    <div class="jm-ui-spin-wrap__content" :class="{ 'is-spinning': show }">
      <slot />
    </div>
    <div v-if="show" class="jm-ui-spin-wrap__overlay" role="status" aria-live="polite">
      <span class="jm-ui-spin">
        <svg
          class="jm-ui-spin__svg"
          :width="pixelSize"
          :height="pixelSize"
          viewBox="0 0 24 24"
          fill="none"
          aria-hidden="true">
          <circle cx="12" cy="12" r="9.25" stroke="currentColor" stroke-opacity="0.2" :stroke-width="strokeWidth" />
          <path
            d="M12 2.75a9.25 9.25 0 0 1 9.25 9.25"
            stroke="currentColor"
            :stroke-width="strokeWidth"
            stroke-linecap="round" />
        </svg>
        <span v-if="description" class="jm-ui-spin__desc">{{ description }}</span>
      </span>
    </div>
  </div>
  <span v-else-if="show" class="jm-ui-spin" role="status" aria-label="加载中">
    <svg
      class="jm-ui-spin__svg"
      :width="pixelSize"
      :height="pixelSize"
      viewBox="0 0 24 24"
      fill="none"
      aria-hidden="true">
      <circle cx="12" cy="12" r="9.25" stroke="currentColor" stroke-opacity="0.2" :stroke-width="strokeWidth" />
      <path
        d="M12 2.75a9.25 9.25 0 0 1 9.25 9.25"
        stroke="currentColor"
        :stroke-width="strokeWidth"
        stroke-linecap="round" />
    </svg>
    <span v-if="description" class="jm-ui-spin__desc">{{ description }}</span>
  </span>
</template>
