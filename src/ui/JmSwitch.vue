<script setup lang="ts">
const props = withDefaults(
  defineProps<{
    value?: boolean
    disabled?: boolean
    size?: 'small' | 'medium' | 'large'
    ariaLabel?: string
  }>(),
  {
    value: false,
    disabled: false,
    size: 'medium',
    ariaLabel: undefined,
  },
)

const emit = defineEmits<{
  'update:value': [value: boolean]
}>()

function toggle() {
  if (props.disabled) return
  emit('update:value', !props.value)
}
</script>

<template>
  <button
    type="button"
    role="switch"
    class="jm-ui-switch"
    :class="[
      `jm-ui-switch--${size}`,
      {
        'is-checked': Boolean(value),
      },
    ]"
    :aria-checked="Boolean(value)"
    :aria-label="ariaLabel"
    :disabled="disabled"
    @click="toggle">
    <span class="jm-ui-switch__thumb" aria-hidden="true"></span>
  </button>
</template>
