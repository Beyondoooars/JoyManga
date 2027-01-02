<script setup lang="ts">
import { computed, ref } from 'vue'
import { JmInput, type InputInst, type InputProps } from '../ui/index.ts'

withDefaults(
  defineProps<{
    label: string
    size?: InputProps['size']
    type?: InputProps['type']
    clearable?: InputProps['clearable']
  }>(),
  {
    size: 'medium',
    type: 'text',
    clearable: false,
  },
)

const value = defineModel<InputProps['value']>('value', { required: true })

const focused = ref(false)
const NInputRef = ref<InputInst>()

const floating = computed(() => (value.value != null && value.value !== '') || focused.value)

const emit = defineEmits<{
  focus: [e: FocusEvent]
  blur: [e: FocusEvent]
}>()

function onFocus(e: FocusEvent) {
  focused.value = true
  emit('focus', e)
}

function onBlur(e: FocusEvent) {
  focused.value = false
  emit('blur', e)
}

defineExpose({ NInputRef })
</script>

<template>
  <JmInput
    ref="NInputRef"
    class="float-input-host"
    :class="[size ? `is-${size}` : 'is-medium', { 'has-float': floating }]"
    :size="size"
    :type="type"
    :clearable="clearable"
    :show-password-on="type === 'password' ? 'click' : undefined"
    :aria-label="label"
    placeholder=""
    v-model:value="value"
    @focus="onFocus"
    @blur="onBlur">
    <template #prefix>
      <span :class="['float-label', size ? `size-${size}` : '', { 'is-floating': floating }]">
        {{ label }}
      </span>
    </template>
  </JmInput>
</template>

<style scoped>
.float-input-host.jm-ui-input {
  min-height: 48px;
}

.float-input-host.is-small.jm-ui-input {
  min-height: 42px;
}

.float-input-host.is-large.jm-ui-input {
  min-height: 52px;
}

.float-label {
  padding: 0 2px;
  background: transparent;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-body);
  line-height: 1;
  transform-origin: left center;
  pointer-events: none;
  transition:
    transform var(--jm-dur-fast) var(--jm-ease-out),
    font-size var(--jm-dur-fast) var(--jm-ease-out),
    color var(--jm-dur-fast) var(--jm-ease-out);
}

.float-label.is-floating {
  font-size: var(--jm-fs-2xs);
  font-weight: 600;
}

.float-label.is-floating.size-tiny {
  transform: translateY(-85%);
}

.float-label.is-floating.size-small {
  transform: translateY(-98%);
}

.float-label.is-floating.size-medium {
  transform: translateY(-110%);
}

.float-label.is-floating.size-large {
  transform: translateY(-122%);
}

@media (prefers-reduced-motion: reduce) {
  .float-label {
    transition: none !important;
  }
}

:deep(.jm-ui-input__wrapper) {
  position: relative;
  display: flex;
  min-height: 36px;
  align-items: center;
  overflow: visible;
}

:deep(.jm-ui-input__prefix) {
  position: absolute;
  top: 50%;
  left: 0;
  z-index: 2;
  margin-right: 0;
  line-height: 1;
  transform: translateY(-50%);
  pointer-events: none;
}

:deep(.jm-ui-input__el) {
  position: relative;
  z-index: 3;
  padding-top: 13px;
  padding-bottom: 1px;
}

.float-input-host.is-focused .float-label,
.float-input-host:hover:not(.is-disabled) .float-label {
  color: var(--jm-brand);
}
</style>
