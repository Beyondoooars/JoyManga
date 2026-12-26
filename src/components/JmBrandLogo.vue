<script setup lang="ts">
withDefaults(
  defineProps<{
    /** 图标像素边长 */
    size?: number
  }>(),
  { size: 30 },
)
</script>

<template>
  <svg
    class="jm-brand-logo"
    :width="size"
    :height="size"
    viewBox="0 0 48 48"
    xmlns="http://www.w3.org/2000/svg"
    aria-hidden="true"
    focusable="false">
    <defs>
      <linearGradient id="jm-logo-bg" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#FFFFFF" />
        <stop offset="100%" stop-color="#FFEBF2" />
      </linearGradient>
      <linearGradient id="jm-logo-cyan" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#35C9FF" />
        <stop offset="100%" stop-color="#009CD6" />
      </linearGradient>
      <linearGradient id="jm-logo-pink" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#FF89AB" />
        <stop offset="100%" stop-color="#F25D87" />
      </linearGradient>
    </defs>
    <rect x="0.5" y="0.5" width="47" height="47" rx="11.5" fill="url(#jm-logo-bg)" stroke="#F2D7E1" />
    <rect x="16" y="11" width="19.5" height="26" rx="4" transform="rotate(8 25.8 24)" fill="url(#jm-logo-cyan)" />
    <rect x="12" y="11" width="20" height="26" rx="4" fill="url(#jm-logo-pink)" />
    <rect x="14.6" y="12.4" width="0.8" height="23.2" rx="0.4" fill="#FFFFFF" fill-opacity="0.3" />
    <path d="M24.4 11H28.4V20.3L26.4 18.6L24.4 20.3V11Z" fill="#FFFFFF" />
  </svg>
</template>

<style scoped>
.jm-brand-logo {
  display: block;
  flex: 0 0 auto;
}
</style>
