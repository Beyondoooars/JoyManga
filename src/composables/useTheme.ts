import { computed, ref } from 'vue'
import { setAndroidSystemBarTheme } from '../utils/androidStorage.ts'

export type AppTheme = 'light' | 'dark'

export const THEME_STORAGE_KEY = 'joymanga_theme'

const LIGHT_THEME_COLOR = '#ffffff'
const DARK_THEME_COLOR = '#121316'

function readStoredTheme(): AppTheme {
  try {
    const raw = typeof localStorage !== 'undefined' ? localStorage.getItem(THEME_STORAGE_KEY) : null
    return raw === 'dark' ? 'dark' : 'light'
  } catch {
    return 'light'
  }
}

function applyThemeToDom(next: AppTheme) {
  if (typeof document !== 'undefined') {
    const root = document.documentElement
    if (root && typeof root.setAttribute === 'function') {
      root.setAttribute('data-theme', next)
    }
    if (root?.style) {
      root.style.colorScheme = next
      root.style.backgroundColor = next === 'dark' ? DARK_THEME_COLOR : '#f4f5f7'
    }
    if (typeof document.querySelector === 'function') {
      const meta = document.querySelector('meta[name="theme-color"]')
      meta?.setAttribute('content', next === 'dark' ? DARK_THEME_COLOR : LIGHT_THEME_COLOR)
    }
  }
  setAndroidSystemBarTheme(next === 'dark')
}

const theme = ref<AppTheme>(readStoredTheme())
let initialized = false

function ensureInitialized() {
  if (initialized) return
  initialized = true
  applyThemeToDom(theme.value)
}

export function useTheme() {
  ensureInitialized()

  const isDark = computed(() => theme.value === 'dark')

  function setTheme(next: AppTheme) {
    if (theme.value === next) {
      applyThemeToDom(next)
      return
    }
    theme.value = next
    try {
      if (typeof localStorage !== 'undefined') {
        localStorage.setItem(THEME_STORAGE_KEY, next)
      }
    } catch (error) {
      console.error('保存主题偏好失败', error)
    }
    applyThemeToDom(next)
  }

  function toggleTheme() {
    setTheme(theme.value === 'dark' ? 'light' : 'dark')
  }

  function syncSystemTheme() {
    applyThemeToDom(theme.value)
  }

  return {
    theme,
    isDark,
    setTheme,
    toggleTheme,
    syncSystemTheme,
  }
}
