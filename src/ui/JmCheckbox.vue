<script setup lang="ts">
import { computed, inject, useSlots } from 'vue'
import { JM_CHECKBOX_GROUP_KEY } from './types.ts'

const props = withDefaults(
  defineProps<{
    checked?: boolean
    value?: string | number
    disabled?: boolean
    size?: 'small' | 'medium' | 'large'
  }>(),
  {
    checked: false,
    value: undefined,
    disabled: false,
    size: 'medium',
  },
)

const emit = defineEmits<{
  'update:checked': [checked: boolean]
}>()

const slots = useSlots()
const group = inject(JM_CHECKBOX_GROUP_KEY, null)

const isChecked = computed(() => {
  if (group && props.value !== undefined) {
    return group.valueSet.value.has(props.value)
  }
  return Boolean(props.checked)
})

const isDisabled = computed(() => Boolean(props.disabled || group?.disabled.value))

function handleChange(event: Event) {
  if (isDisabled.value) return
  const next = (event.target as HTMLInputElement).checked
  if (group && props.value !== undefined) {
    group.toggleValue(props.value, next)
  }
  emit('update:checked', next)
}
</script>

<template>
  <label
    class="jm-ui-checkbox"
    :class="{
      'is-checked': isChecked,
      'is-disabled': isDisabled,
    }">
    <input
      type="checkbox"
      class="jm-ui-checkbox__native"
      :checked="isChecked"
      :disabled="isDisabled"
      @change="handleChange" />
    <span class="jm-ui-checkbox__box" aria-hidden="true">
      <svg
        v-if="isChecked"
        width="12"
        height="12"
        viewBox="0 0 16 16"
        fill="none"
        stroke="currentColor"
        stroke-width="2.35"
        stroke-linecap="round"
        stroke-linejoin="round">
        <path d="M3.25 8.25 6.5 11.5 12.75 4.75" />
      </svg>
    </span>
    <span v-if="slots.default" class="jm-ui-checkbox__label">
      <slot />
    </span>
  </label>
</template>
