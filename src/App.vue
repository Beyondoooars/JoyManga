<script setup lang="ts">
import AppContent from './AppContent.vue'
import { JmDialogProvider, JmMessageProvider } from './ui/index.ts'
import { useTheme } from './composables/useTheme.ts'
import { useLayoutTier } from './composables/useLayoutTier.ts'

useTheme()
useLayoutTier()
</script>

<template>
  <JmDialogProvider>
    <JmMessageProvider>
      <AppContent />
    </JmMessageProvider>
  </JmDialogProvider>
</template>
