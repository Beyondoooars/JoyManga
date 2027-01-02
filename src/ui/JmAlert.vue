<script setup lang="ts">
import { computed, useSlots } from 'vue'
import JmIcon from '../components/JmIcon.vue'

const props = withDefaults(
  defineProps<{
    type?: 'default' | 'info' | 'success' | 'warning' | 'error'
    title?: string
    closable?: boolean
    showIcon?: boolean
  }>(),
  {
    type: 'info',
    title: undefined,
    closable: false,
    showIcon: true,
  },
)

const emit = defineEmits<{
  close: []
}>()

const slots = useSlots()
const hasHeader = computed(() => Boolean(props.title || slots.header))
</script>

<template>
  <div class="jm-ui-alert" :class="`jm-ui-alert--${type}`" role="alert">
    <span v-if="showIcon" class="jm-ui-alert__icon" aria-hidden="true">
      <slot name="icon">
        <JmIcon :name="type === 'success' ? 'circle-check' : 'alert-circle'" :size="16" variant="duotone" />
      </slot>
    </span>
    <div class="jm-ui-alert__body">
      <strong v-if="hasHeader" class="jm-ui-alert__title">
        <slot name="header">{{ title }}</slot>
      </strong>
      <div class="jm-ui-alert__content">
        <slot />
      </div>
    </div>
    <button v-if="closable" type="button" class="jm-ui-alert__close" aria-label="关闭提示" @click="emit('close')">
      <JmIcon name="close" :size="14" />
    </button>
  </div>
</template>
