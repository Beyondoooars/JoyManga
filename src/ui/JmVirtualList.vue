<script setup lang="ts" generic="T = unknown">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import type { JmVirtualListInst, JmVirtualListScrollOptions } from './types.ts'

const props = withDefaults(
  defineProps<{
    items?: ReadonlyArray<T>
    itemSize?: number
    itemResizable?: boolean
    keyField?: string
    overscan?: number
  }>(),
  {
    items: () => [],
    itemSize: 50,
    itemResizable: false,
    keyField: 'key',
    overscan: 6,
  },
)

defineSlots<{
  default(props: { item: T; index: number }): unknown
}>()

const containerRef = ref<HTMLElement | null>(null)
const scrollTop = ref(0)
const viewportHeight = ref(640)
let resizeObserver: ResizeObserver | null = null

const safeItemSize = computed(() => (props.itemSize > 0 ? props.itemSize : 50))
const totalHeight = computed(() => props.items.length * safeItemSize.value)

const startIndex = computed(() => {
  if (props.items.length === 0) return 0
  const raw = Math.floor(scrollTop.value / safeItemSize.value) - props.overscan
  return Math.max(0, Math.min(props.items.length - 1, raw))
})

const endIndex = computed(() => {
  if (props.items.length === 0) return 0
  const visibleCount = Math.ceil(viewportHeight.value / safeItemSize.value) + props.overscan * 2
  return Math.min(props.items.length, startIndex.value + Math.max(1, visibleCount))
})

const visibleEntries = computed(() => {
  const list: Array<{ item: T; index: number; key: string | number }> = []
  for (let i = startIndex.value; i < endIndex.value; i++) {
    const item = props.items[i]
    const record = item as Record<string, unknown> | null | undefined
    const rawKey = record && typeof record === 'object' ? record[props.keyField] : undefined
    const key = typeof rawKey === 'string' || typeof rawKey === 'number' ? rawKey : i
    list.push({ item, index: i, key })
  }
  return list
})

const offsetY = computed(() => startIndex.value * safeItemSize.value)

function measureHeight() {
  const el = containerRef.value
  if (!el) return
  if (el.clientHeight > 0) {
    viewportHeight.value = el.clientHeight
  }
}

function handleScroll(event: Event) {
  scrollTop.value = (event.target as HTMLElement).scrollTop
}

function scrollTo(options: JmVirtualListScrollOptions | number) {
  const el = containerRef.value
  if (!el) return
  const targetTop =
    typeof options === 'number'
      ? options
      : options.index !== undefined
        ? options.index * safeItemSize.value
        : (options.top ?? 0)
  const behavior = typeof options === 'object' ? options.behavior : undefined
  if (typeof el.scrollTo === 'function') {
    el.scrollTo({ top: targetTop, behavior })
  } else {
    el.scrollTop = targetTop
  }
  scrollTop.value = targetTop
}

onMounted(() => {
  measureHeight()
  const el = containerRef.value
  if (typeof ResizeObserver !== 'undefined' && el) {
    resizeObserver = new ResizeObserver(() => {
      measureHeight()
    })
    resizeObserver.observe(el)
  } else if (typeof window !== 'undefined') {
    window.addEventListener('resize', measureHeight, { passive: true })
  }
})

onBeforeUnmount(() => {
  resizeObserver?.disconnect()
  resizeObserver = null
  if (typeof window !== 'undefined') {
    window.removeEventListener('resize', measureHeight)
  }
})

defineExpose<JmVirtualListInst>({
  scrollTo,
})
</script>

<template>
  <div ref="containerRef" class="jm-ui-virtual-list" @scroll.passive="handleScroll">
    <div class="jm-ui-virtual-list__phantom" :style="{ height: `${totalHeight}px` }">
      <div class="jm-ui-virtual-list__slice" :style="{ transform: `translate3d(0, ${offsetY}px, 0)` }">
        <div
          v-for="entry in visibleEntries"
          :key="entry.key"
          class="jm-ui-virtual-list__item"
          :style="itemResizable ? { minHeight: `${safeItemSize}px` } : { height: `${safeItemSize}px` }">
          <slot :item="entry.item" :index="entry.index" />
        </div>
      </div>
    </div>
  </div>
</template>
