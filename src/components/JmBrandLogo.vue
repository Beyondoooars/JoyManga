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
    <rect width="48" height="48" rx="12" fill="#241C2B" />
    <g
      transform="translate(24 24.4) scale(0.74) translate(-24 -24.5)"
      stroke="#FFFFFF"
      stroke-width="3.2"
      stroke-linejoin="round">
      <path d="M5 7H16C20.4183 7 24 10.5817 24 15V42C24 38.6863 21.3137 36 18 36H5V7Z" fill="#FB7299" />
      <path d="M43 7H32C27.5817 7 24 10.5817 24 15V42C24 38.6863 26.6863 36 30 36H43V7Z" fill="#00AEEC" />
    </g>
  </svg>
</template>

<style scoped>
.jm-brand-logo {
  display: block;
  flex: 0 0 auto;
}
</style>
