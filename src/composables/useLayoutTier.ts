import { computed, ref } from 'vue'

export type LayoutTier = 'compact' | 'medium' | 'expanded'
export type LibraryDensity = 'large' | 'standard' | 'compact'

export const LIBRARY_DENSITY_STORAGE_KEY = 'joymanga_library_density'
export const SIDEBAR_COLLAPSED_STORAGE_KEY = 'joymanga_sidebar_collapsed'

const DENSITY_ORDER: readonly LibraryDensity[] = ['large', 'standard', 'compact']

export const LIBRARY_DENSITY_META: Readonly<
  Record<LibraryDensity, { label: string; icon: 'layout-large' | 'layout-grid' | 'layout-compact' }>
> = {
  large: { label: '大图排版', icon: 'layout-large' },
  standard: { label: '标准排版', icon: 'layout-grid' },
  compact: { label: '紧凑排版', icon: 'layout-compact' },
}

const COLUMN_PRESETS: Readonly<Record<LayoutTier, Readonly<Record<LibraryDensity, number>>>> = {
  compact: { large: 2, standard: 3, compact: 4 },
  medium: { large: 3, standard: 4, compact: 5 },
  expanded: { large: 4, standard: 6, compact: 8 },
}

function readViewport() {
  if (typeof window === 'undefined') {
    return { width: 390, height: 884 }
  }
  const width = typeof window.innerWidth === 'number' && window.innerWidth > 0 ? window.innerWidth : 390
  const height = typeof window.innerHeight === 'number' && window.innerHeight > 0 ? window.innerHeight : 884
  return { width, height }
}

function readStoredDensity(): LibraryDensity {
  try {
    const raw = typeof localStorage !== 'undefined' ? localStorage.getItem(LIBRARY_DENSITY_STORAGE_KEY) : null
    if (raw === 'large' || raw === 'standard' || raw === 'compact') return raw
  } catch {
    // 忽略受限环境存储错误
  }
  return 'standard'
}

function readStoredSidebarCollapsed(): boolean {
  try {
    return typeof localStorage !== 'undefined' && localStorage.getItem(SIDEBAR_COLLAPSED_STORAGE_KEY) === '1'
  } catch {
    return false
  }
}

export function resolveLayoutTier(width: number, height: number): LayoutTier {
  if (width < 640 || height < 500) return 'compact'
  if (width < 1024) return 'medium'
  return 'expanded'
}

export function columnsForLibraryDensity(tier: LayoutTier, density: LibraryDensity): number {
  return COLUMN_PRESETS[tier][density]
}

export function nextLibraryDensity(current: LibraryDensity): LibraryDensity {
  const index = DENSITY_ORDER.indexOf(current)
  return DENSITY_ORDER[(index + 1) % DENSITY_ORDER.length]
}

const initialViewport = readViewport()
const viewportWidth = ref(initialViewport.width)
const viewportHeight = ref(initialViewport.height)
const libraryDensity = ref<LibraryDensity>(readStoredDensity())
const sidebarCollapsed = ref<boolean>(readStoredSidebarCollapsed())

let listening = false

function updateViewport() {
  const next = readViewport()
  viewportWidth.value = next.width
  viewportHeight.value = next.height
}

function ensureViewportListener() {
  if (listening || typeof window === 'undefined' || typeof window.addEventListener !== 'function') return
  listening = true
  window.addEventListener('resize', updateViewport, { passive: true })
  window.addEventListener('orientationchange', updateViewport, { passive: true })
}

export function useLayoutTier() {
  ensureViewportListener()

  const tier = computed<LayoutTier>(() => resolveLayoutTier(viewportWidth.value, viewportHeight.value))
  const isPhone = computed(() => tier.value === 'compact')
  const isTablet = computed(() => tier.value !== 'compact')
  const isTabletPortrait = computed(() => tier.value === 'medium')
  const isTabletLandscape = computed(() => tier.value === 'expanded')
  const libraryColumns = computed(() => columnsForLibraryDensity(tier.value, libraryDensity.value))
  const libraryDensityMeta = computed(() => LIBRARY_DENSITY_META[libraryDensity.value])

  function setLibraryDensity(next: LibraryDensity) {
    libraryDensity.value = next
    try {
      if (typeof localStorage !== 'undefined') {
        localStorage.setItem(LIBRARY_DENSITY_STORAGE_KEY, next)
      }
    } catch (error) {
      console.error('保存书库排版偏好失败', error)
    }
  }

  function cycleLibraryDensity(): LibraryDensity {
    const next = nextLibraryDensity(libraryDensity.value)
    setLibraryDensity(next)
    return next
  }

  function toggleSidebarCollapsed() {
    sidebarCollapsed.value = !sidebarCollapsed.value
    try {
      if (typeof localStorage !== 'undefined') {
        localStorage.setItem(SIDEBAR_COLLAPSED_STORAGE_KEY, sidebarCollapsed.value ? '1' : '0')
      }
    } catch (error) {
      console.error('保存侧边栏状态失败', error)
    }
  }

  return {
    viewportWidth,
    viewportHeight,
    tier,
    isPhone,
    isTablet,
    isTabletPortrait,
    isTabletLandscape,
    libraryDensity,
    libraryDensityMeta,
    libraryColumns,
    setLibraryDensity,
    cycleLibraryDensity,
    sidebarCollapsed,
    toggleSidebarCollapsed,
  }
}
