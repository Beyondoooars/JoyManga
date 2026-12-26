<script setup lang="ts">
import { computed } from 'vue'
import { ICONS, type IconName, type IconShape } from '../icons/iconData.ts'

const props = withDefaults(
  defineProps<{
    name: IconName
    /** 图标边长（像素） */
    size?: number
    /** outline 描边；duotone 描边下垫一层 22% 同色填充；solid 实心 */
    variant?: 'outline' | 'duotone' | 'solid'
  }>(),
  { size: 20, variant: 'outline' },
)

const def = computed(() => ICONS[props.name])

/**
 * 图标按 16 单位栅格绘制：
 * - <16px 微小尺寸使用 1px 物理线宽，避免笔画粘连；
 * - 16–25px 常规控件保持 1.25px 锐利线条；
 * - >=26px 空状态与引导大图标提升至 1.6px 物理线宽，与粗字重标题视觉平衡。
 */
const strokeWidth = computed(() => {
  const physical = props.size < 16 ? 1 : props.size >= 26 ? 1.6 : 1.25
  return Number(((physical * 16) / props.size).toFixed(3))
})

const useCustomSolid = computed(() => props.variant === 'solid' && Boolean(def.value.solidShapes?.length))

const tint = computed<readonly IconShape[]>(() => {
  if (useCustomSolid.value) return []
  const shapes = def.value.tint
  if (props.variant === 'outline' || !shapes) return []
  if (props.variant === 'solid' && def.value.solid) {
    return shapes.map((shape) => ({ ...shape, attrs: { ...shape.attrs, 'fill-opacity': '1' } }))
  }
  return shapes
})

const foregroundShapes = computed<readonly IconShape[]>(() =>
  useCustomSolid.value ? (def.value.solidShapes ?? []) : def.value.shapes,
)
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
    <component v-for="(shape, index) in foregroundShapes" :is="shape.tag" v-bind="shape.attrs" :key="index" />
  </svg>
</template>
