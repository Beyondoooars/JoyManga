<script setup lang="ts">
import JmIcon from './JmIcon.vue'
import { useTheme } from '../composables/useTheme.ts'

withDefaults(
  defineProps<{
    size?: number
  }>(),
  { size: 17 },
)

const { isDark, toggleTheme } = useTheme()
</script>

<template>
  <button
    type="button"
    class="jm-theme-btn"
    :aria-label="isDark ? '切换到浅色模式' : '切换到深色模式'"
    :title="isDark ? '切换到浅色模式' : '切换到深色模式'"
    @click="toggleTheme">
    <JmIcon :name="isDark ? 'sun' : 'moon'" :size="size" :variant="isDark ? 'duotone' : 'solid'" />
  </button>
</template>
