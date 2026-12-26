<script setup lang="ts">
import { computed } from 'vue'
import { ICONS, type IconName, type IconShape } from '../icons/iconData.ts'

const props = withDefaults(
  defineProps<{
    name: IconName
    /** 图标边长（像素） */
    size?: number
    /** outline 描边；duotone 描边下垫一层 22% 同色填充；solid 实心（只有部分图标支持） */
    variant?: 'outline' | 'duotone' | 'solid'
  }>(),
  { size: 20, variant: 'outline' },
)

const def = computed(() => ICONS[props.name])

/** 图标按 16 单位栅格绘制：16px 起描边保持 1.25px，更小的尺寸减到 1px 防止糊成一团 */
const strokeWidth = computed(() => Number((((props.size >= 16 ? 1.25 : 1) * 16) / props.size).toFixed(3)))

const tint = computed<readonly IconShape[]>(() => {
  const shapes = def.value.tint
  if (props.variant === 'outline' || !shapes) return []
  if (props.variant === 'solid' && def.value.solid) {
    return shapes.map((shape) => ({ ...shape, attrs: { ...shape.attrs, 'fill-opacity': '1' } }))
  }
  return shapes
})
</script>

<template>
  <svg
    xmlns="http://www.w3.org/2000/svg"
    :width="size"
    :height="size"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    :stroke-width="strokeWidth"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true">
    <component v-for="(shape, index) in tint" :is="shape.tag" v-bind="shape.attrs" :key="`tint-${index}`" />
    <component v-for="(shape, index) in def.shapes" :is="shape.tag" v-bind="shape.attrs" :key="index" />
  </svg>
</template>
