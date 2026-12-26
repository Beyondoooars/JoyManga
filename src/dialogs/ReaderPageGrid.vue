<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { thumbnailUrlFor } from '../utils/imageCache.ts'

const props = defineProps<{ paths: string[]; page: number }>()
const emit = defineEmits<{ select: [page: number]; close: [] }>()
const viewport = ref<HTMLElement | null>(null)
const rowHeight = ref(128)
const scrollTop = ref(0)
const height = ref(0)
const rows = computed(() => Math.ceil(props.paths.length / 3))
const firstRow = computed(() => Math.max(0, Math.floor(scrollTop.value / rowHeight.value) - 1))
const visiblePages = computed(() => {
  if (!height.value) return []
  const start = firstRow.value * 3
  const end = Math.min(props.paths.length, (Math.ceil((scrollTop.value + height.value) / rowHeight.value) + 1) * 3)
  return props.paths.slice(start, end).map((path, index) => ({ path, number: start + index + 1 }))
})
const failed = ref(new Set<number>())
const scrollingFast = ref(false)
let observer: ResizeObserver | undefined
let scrollIdleTimer: ReturnType<typeof setTimeout> | undefined
let lastScrollTop = 0

async function measure(initial = false) {
  const el = viewport.value
  if (!el) return
  const row = initial ? Math.floor((props.page - 1) / 3) : Math.floor(el.scrollTop / rowHeight.value)
  const value = Math.min(170, Math.max(90, Math.floor(el.clientWidth / 3) + 22))
  if (!initial && value === rowHeight.value && height.value === el.clientHeight) return
  rowHeight.value = value
  scrollTop.value = Math.max(0, Math.min(rows.value * value - el.clientHeight, row * value - (initial ? value : 0)))
  height.value = el.clientHeight
  await nextTick()
  if (el !== viewport.value) return
  el.scrollTop = scrollTop.value
  scrollTop.value = el.scrollTop
}

function onScroll(event: Event) {
  const nextTop = (event.currentTarget as HTMLElement).scrollTop
  const delta = Math.abs(nextTop - lastScrollTop)
  lastScrollTop = nextTop
  scrollTop.value = nextTop
  if (delta > rowHeight.value * 1.5) {
    scrollingFast.value = true
    if (scrollIdleTimer !== undefined) clearTimeout(scrollIdleTimer)
    scrollIdleTimer = setTimeout(() => {
      scrollIdleTimer = undefined
      scrollingFast.value = false
    }, 80)
  }
}

onMounted(() => {
  void measure(true)
  if (typeof ResizeObserver !== 'undefined' && viewport.value) {
    observer = new ResizeObserver(() => {
      void measure()
    })
    observer.observe(viewport.value)
  }
})
onBeforeUnmount(() => {
  observer?.disconnect()
  if (scrollIdleTimer !== undefined) {
    clearTimeout(scrollIdleTimer)
    scrollIdleTimer = undefined
  }
})
</script>

<template>
  <aside class="page-explorer" aria-label="本章页面">
    <header>
      <strong>本章页面</strong>
      <button type="button" @click="emit('close')">关闭</button>
    </header>
    <div ref="viewport" class="page-viewport" @scroll.passive="onScroll">
      <div class="page-spacer" :style="{ height: rows * rowHeight + 'px' }">
        <div class="page-grid" :style="{ top: firstRow * rowHeight + 'px', gridAutoRows: rowHeight + 'px' }">
          <button
            v-for="item in visiblePages"
            :key="item.path"
            class="page-tile"
            type="button"
            :aria-current="item.number === page ? 'page' : undefined"
            :aria-label="`跳到第 ${item.number} 页`"
            @click="emit('select', item.number)">
            <span v-if="scrollingFast" class="no-preview">…</span>
            <img
              v-else-if="!failed.has(item.number)"
              :src="thumbnailUrlFor(item.path)"
              alt=""
              decoding="async"
              @error="failed.add(item.number)" />
            <span v-else class="no-preview">无预览</span>
            <span class="page-number">{{ item.number }}</span>
          </button>
        </div>
      </div>
    </div>
  </aside>
</template>

<style scoped>
.page-explorer {
  position: absolute;
  z-index: 22;
  bottom: calc(52px + env(safe-area-inset-bottom, 0px));
  right: 8px;
  left: 8px;
  max-width: 620px;
  margin: auto;
  padding: 8px;
  background: #252934;
  color: #fff;
  border: 1px solid #444957;
  border-radius: 12px;
}
.page-explorer header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 0 4px;
  font-size: 14px;
}
.page-explorer header button {
  padding: 8px;
  background: none;
  color: #fff;
  border: 0;
  font: inherit;
}
.page-viewport {
  height: min(48vh, 460px);
  overflow-y: auto;
  overscroll-behavior: contain;
}
.page-spacer {
  position: relative;
}
.page-grid {
  position: absolute;
  left: 0;
  right: 0;
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
}
.page-tile {
  min-height: 0;
  min-width: 0;
  margin: 3px;
  display: grid;
  grid-template-rows: minmax(0, 1fr) auto;
  justify-items: center;
  gap: 2px;
  border: 2px solid transparent;
  background: #181b21;
  color: #fff;
  border-radius: 6px;
  padding: 4px;
  cursor: pointer;
}
.page-tile[aria-current='page'] {
  border-color: var(--jm-brand);
}
.page-tile img {
  width: 100%;
  height: 100%;
  object-fit: contain;
}
.page-number,
.no-preview {
  font-size: 12px;
}
.no-preview {
  align-self: center;
  color: #c1c6ce;
}
</style>
