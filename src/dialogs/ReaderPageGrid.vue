<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import JmIcon from '../components/JmIcon.vue'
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
    <header class="explorer-header">
      <div class="explorer-title">
        <JmIcon name="layout-grid" :size="15" variant="duotone" />
        <strong>本章页面</strong>
        <span>共 {{ paths.length }} 页</span>
      </div>
      <button type="button" class="explorer-close" aria-label="关闭页面预览" @click="emit('close')">
        <JmIcon name="close" :size="17" aria-hidden="true" />
      </button>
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
  z-index: 24;
  bottom: calc(64px + env(safe-area-inset-bottom, 0px));
  right: 10px;
  left: 10px;
  max-width: 620px;
  margin: auto;
  padding: 10px;
  background: var(--jm-reader-surface);
  color: var(--jm-reader-text);
  border: 1px solid var(--jm-reader-line-strong);
  border-radius: var(--jm-r-lg);
  box-shadow: 0 20px 48px rgba(0, 0, 0, 0.55);
  animation: explorer-pop-in 180ms var(--jm-ease-out);
}

@keyframes explorer-pop-in {
  from {
    opacity: 0;
    transform: translateY(10px) scale(0.98);
  }
}

.explorer-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 2px 4px 8px;
  border-bottom: 1px solid var(--jm-reader-line);
}

.explorer-title {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: var(--jm-fs-body);
}

.explorer-title svg {
  color: var(--jm-brand);
}

.explorer-title span {
  color: var(--jm-reader-text-2);
  font-size: var(--jm-fs-xs);
  font-variant-numeric: tabular-nums;
}

.explorer-close {
  display: grid;
  width: 32px;
  height: 32px;
  padding: 0;
  place-items: center;
  background: transparent;
  color: var(--jm-reader-text-2);
  border: 0;
  border-radius: var(--jm-r-sm);
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.explorer-close:hover {
  color: #fff;
  background: var(--jm-reader-hover);
}

.explorer-close:active {
  transform: scale(0.92);
}

.page-viewport {
  height: min(48vh, 460px);
  margin-top: 8px;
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
  margin: 4px;
  display: grid;
  grid-template-rows: minmax(0, 1fr) auto;
  justify-items: center;
  gap: 3px;
  border: 1.5px solid var(--jm-reader-line);
  background: var(--jm-reader-bg);
  color: var(--jm-reader-text);
  border-radius: var(--jm-r-sm);
  padding: 5px;
  cursor: pointer;
  transition:
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.page-tile:active {
  transform: scale(0.97);
}

.page-tile[aria-current='page'] {
  border-color: var(--jm-brand);
  box-shadow: 0 0 0 1px var(--jm-brand-ring);
}

.page-tile img {
  width: 100%;
  height: 100%;
  object-fit: contain;
}

.page-number,
.no-preview {
  font-size: var(--jm-fs-xs);
  font-variant-numeric: tabular-nums;
}

.page-tile[aria-current='page'] .page-number {
  color: var(--jm-brand);
  font-weight: 700;
}

.no-preview {
  align-self: center;
  color: var(--jm-reader-text-3);
}
</style>
