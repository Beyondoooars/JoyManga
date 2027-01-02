<script setup lang="ts">
import { computed, provide } from 'vue'
import { JM_CHECKBOX_GROUP_KEY } from './types.ts'

const props = withDefaults(
  defineProps<{
    value?: Array<string | number>
    disabled?: boolean
  }>(),
  {
    value: () => [],
    disabled: false,
  },
)

const emit = defineEmits<{
  'update:value': [value: Array<string | number>]
}>()

const valueSet = computed(() => new Set<string | number>(props.value))
const isDisabled = computed(() => Boolean(props.disabled))

function toggleValue(itemValue: string | number, nextChecked: boolean) {
  if (props.disabled) return
  const exists = valueSet.value.has(itemValue)
  if (nextChecked && !exists) {
    emit('update:value', [...props.value, itemValue])
  } else if (!nextChecked && exists) {
    emit(
      'update:value',
      props.value.filter((v) => v !== itemValue),
    )
  }
}

provide(JM_CHECKBOX_GROUP_KEY, {
  valueSet,
  disabled: isDisabled,
  toggleValue,
})
</script>

<template>
  <div class="jm-ui-checkbox-group" role="group">
    <slot />
  </div>
</template>
