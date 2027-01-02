<script setup lang="ts" generic="V extends string | number = string | number">
import { computed, ref } from 'vue'
import type { SegmentedOption } from './types.ts'

const props = withDefaults(
  defineProps<{
    value: V
    options: ReadonlyArray<SegmentedOption<V>>
    size?: 'small' | 'medium'
    block?: boolean
    disabled?: boolean
    ariaLabel?: string
  }>(),
  {
    size: 'medium',
    block: false,
    disabled: false,
    ariaLabel: undefined,
  },
)

const emit = defineEmits<{
  'update:value': [value: V]
}>()

const itemRefs = ref<Array<HTMLButtonElement | null>>([])

const activeIndex = computed(() =>
  Math.max(
    0,
    props.options.findIndex((item) => item.value === props.value),
  ),
)

const gridStyle = computed(() => ({
  gridTemplateColumns: `repeat(${Math.max(1, props.options.length)}, minmax(0, 1fr))`,
}))

const thumbStyle = computed(() => {
  const count = Math.max(1, props.options.length)
  const pad = props.size === 'small' ? 4 : 6
  return {
    width: `calc((100% - ${pad}px) / ${count})`,
    transform: `translate3d(${activeIndex.value * 100}%, 0, 0)`,
  }
})

function selectOption(option: SegmentedOption<V>) {
  if (props.disabled || option.disabled) return
  if (option.value !== props.value) {
    emit('update:value', option.value)
  }
}

function handleKeydown(event: KeyboardEvent, currentIndex: number) {
  if (props.disabled || props.options.length === 0) return
  let dir = 0
  if (event.key === 'ArrowRight' || event.key === 'ArrowDown') dir = 1
  else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') dir = -1
  if (dir === 0) return
  event.preventDefault()

  const len = props.options.length
  for (let step = 1; step <= len; step++) {
    const nextIdx = (currentIndex + dir * step + len) % len
    const candidate = props.options[nextIdx]
    if (!candidate.disabled) {
      selectOption(candidate)
      itemRefs.value[nextIdx]?.focus()
      return
    }
  }
}
</script>

<template>
  <div
    class="jm-ui-segmented"
    :class="[
      `jm-ui-segmented--${size}`,
      {
        'jm-ui-segmented--block': block,
        'is-disabled': disabled,
      },
    ]"
    :style="gridStyle"
    role="radiogroup"
    :aria-label="ariaLabel">
    <span v-if="options.length > 0" class="jm-ui-segmented__thumb" :style="thumbStyle" aria-hidden="true"></span>
    <button
      v-for="(option, index) in options"
      :key="String(option.value)"
      :ref="
        (el) => {
          itemRefs[index] = el as HTMLButtonElement | null
        }
      "
      type="button"
      role="radio"
      class="jm-ui-segmented__item"
      :class="{ 'is-active': option.value === value }"
      :aria-checked="option.value === value"
      :tabindex="option.value === value ? 0 : -1"
      :disabled="disabled || Boolean(option.disabled)"
      @click="selectOption(option)"
      @keydown="handleKeydown($event, index)">
      <span class="jm-truncate">{{ option.label }}</span>
    </button>
  </div>
</template>
