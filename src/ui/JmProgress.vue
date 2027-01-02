<script setup lang="ts">
import { computed } from 'vue'

const props = withDefaults(
  defineProps<{
    percentage?: number
    status?: 'default' | 'info' | 'success' | 'warning' | 'error'
    processing?: boolean
    showIndicator?: boolean
    height?: number
  }>(),
  {
    percentage: 0,
    status: 'info',
    processing: false,
    showIndicator: true,
    height: 8,
  },
)

const clampedPercentage = computed(() => {
  if (!Number.isFinite(props.percentage)) return 0
  return Math.min(100, Math.max(0, props.percentage))
})
</script>

<template>
  <div
    class="jm-ui-progress"
    :class="[
      `jm-ui-progress--${status}`,
      {
        'jm-ui-progress--processing': processing,
      },
    ]"
    role="progressbar"
    :aria-valuemin="0"
    :aria-valuemax="100"
    :aria-valuenow="Math.round(clampedPercentage)">
    <div class="jm-ui-progress__rail" :style="{ height: `${height}px` }">
      <div class="jm-ui-progress__fill" :style="{ width: `${clampedPercentage.toFixed(2)}%` }"></div>
    </div>
    <span v-if="showIndicator" class="jm-ui-progress__text">{{ Math.round(clampedPercentage) }}%</span>
  </div>
</template>
