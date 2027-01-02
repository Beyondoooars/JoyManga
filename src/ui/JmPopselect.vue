<script setup lang="ts" generic="V extends string | number = string | number">
import { ref } from 'vue'
import JmOptionPickerOverlay from './JmOptionPickerOverlay.vue'
import type { SelectOption } from './types.ts'

const props = withDefaults(
  defineProps<{
    value?: V
    options?: ReadonlyArray<SelectOption<V>>
    trigger?: 'click' | 'hover'
    size?: 'small' | 'medium' | 'large'
    scrollable?: boolean
    disabled?: boolean
    title?: string
    placement?: 'bottom-start' | 'bottom-end'
  }>(),
  {
    value: undefined,
    options: () => [],
    trigger: 'click',
    size: 'medium',
    scrollable: true,
    disabled: false,
    title: undefined,
    placement: 'bottom-start',
  },
)

const emit = defineEmits<{
  'update:value': [value: V]
}>()

const open = ref(false)
const triggerWrapRef = ref<HTMLElement | null>(null)

function handleTriggerClick() {
  if (props.disabled) return
  open.value = !open.value
}

function handleMouseEnter() {
  if (props.disabled || props.trigger !== 'hover') return
  open.value = true
}

function handleSelect(nextValue: V) {
  emit('update:value', nextValue)
}
</script>

<template>
  <span ref="triggerWrapRef" class="jm-ui-popselect-trigger" @click="handleTriggerClick" @mouseenter="handleMouseEnter">
    <slot />
  </span>

  <JmOptionPickerOverlay
    v-model:open="open"
    :value="value"
    :options="options"
    :title="title"
    :anchor-el="triggerWrapRef"
    :placement="placement"
    @select="handleSelect" />
</template>
