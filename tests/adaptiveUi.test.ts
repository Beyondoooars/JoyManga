import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'

const storage = new Map()
const attrs = new Map()
const metaAttrs = new Map()
const systemBarCalls = []

Object.defineProperties(globalThis, {
  localStorage: {
    value: {
      getItem: (key) => (storage.has(key) ? storage.get(key) : null),
      setItem: (key, val) => storage.set(key, String(val)),
      removeItem: (key) => storage.delete(key),
    },
    configurable: true,
  },
  navigator: {
    value: { userAgent: 'Mozilla/5.0 (Linux; Android 14)' },
    configurable: true,
  },
  window: {
    value: Object.assign(new EventTarget(), {
      innerWidth: 1280,
      innerHeight: 884,
      JmAndroid: {
        setSystemBarTheme: (dark) => systemBarCalls.push(dark),
      },
    }),
    configurable: true,
  },
  document: {
    value: {
      createElement: () => ({}),
      documentElement: {
        style: {},
        setAttribute: (k, v) => attrs.set(k, v),
      },
      querySelector: () => ({
        setAttribute: (k, v) => metaAttrs.set(k, v),
      }),
    },
    configurable: true,
  },
})

const { resolveLayoutTier, columnsForLibraryDensity, nextLibraryDensity, useLayoutTier, LIBRARY_DENSITY_STORAGE_KEY } =
  await import('../src/composables/useLayoutTier.ts')
const { useTheme, THEME_STORAGE_KEY } = await import('../src/composables/useTheme.ts')
const { LIBRARY_TAG_COLORS, getLibraryTagColor } = await import('../src/utils/libraryTags.ts')

test('layout tier cleanly separates phone, tablet portrait, tablet landscape, and short landscape viewports', () => {
  assert.equal(resolveLayoutTier(390, 884), 'compact')
  assert.equal(resolveLayoutTier(639, 900), 'compact')
  assert.equal(resolveLayoutTier(844, 390), 'compact')
  assert.equal(resolveLayoutTier(640, 500), 'medium')
  assert.equal(resolveLayoutTier(768, 1024), 'medium')
  assert.equal(resolveLayoutTier(1023, 800), 'medium')
  assert.equal(resolveLayoutTier(1024, 600), 'expanded')
  assert.equal(resolveLayoutTier(1280, 884), 'expanded')
})

test('cyclic library density maps presets to expected column counts and persists in localStorage', () => {
  assert.equal(nextLibraryDensity('large'), 'standard')
  assert.equal(nextLibraryDensity('standard'), 'compact')
  assert.equal(nextLibraryDensity('compact'), 'large')

  assert.equal(columnsForLibraryDensity('compact', 'large'), 2)
  assert.equal(columnsForLibraryDensity('compact', 'standard'), 3)
  assert.equal(columnsForLibraryDensity('compact', 'compact'), 4)
  assert.equal(columnsForLibraryDensity('medium', 'large'), 3)
  assert.equal(columnsForLibraryDensity('medium', 'standard'), 4)
  assert.equal(columnsForLibraryDensity('medium', 'compact'), 5)
  assert.equal(columnsForLibraryDensity('expanded', 'large'), 4)
  assert.equal(columnsForLibraryDensity('expanded', 'standard'), 6)
  assert.equal(columnsForLibraryDensity('expanded', 'compact'), 8)

  const layout = useLayoutTier()
  layout.setLibraryDensity('standard')
  assert.equal(layout.libraryColumns.value, 6)
  assert.equal(layout.cycleLibraryDensity(), 'compact')
  assert.equal(storage.get(LIBRARY_DENSITY_STORAGE_KEY), 'compact')
  assert.equal(layout.libraryColumns.value, 8)
  assert.equal(layout.cycleLibraryDensity(), 'large')
  assert.equal(layout.libraryColumns.value, 4)
})

test('theme toggle persists preference, updates document attributes, and syncs Android system bars', () => {
  systemBarCalls.length = 0
  const { theme, isDark, setTheme, toggleTheme } = useTheme()
  setTheme('light')
  assert.equal(theme.value, 'light')
  assert.equal(isDark.value, false)
  assert.equal(attrs.get('data-theme'), 'light')
  assert.equal(metaAttrs.get('content'), '#ffffff')
  assert.equal(systemBarCalls.at(-1), false)

  toggleTheme()
  assert.equal(theme.value, 'dark')
  assert.equal(isDark.value, true)
  assert.equal(storage.get(THEME_STORAGE_KEY), 'dark')
  assert.equal(attrs.get('data-theme'), 'dark')
  assert.equal(metaAttrs.get('content'), '#121316')
  assert.equal(systemBarCalls.at(-1), true)
})

test('library custom tags are consolidated to strict pink, blue, and slate tokens', () => {
  assert.deepEqual(
    LIBRARY_TAG_COLORS.map((item) => item.id),
    ['pink', 'blue', 'slate'],
  )
  assert.equal(getLibraryTagColor('blue').dot, 'var(--jm-accent)')
  assert.equal(getLibraryTagColor('teal').id, 'blue')
  assert.equal(getLibraryTagColor('purple').id, 'slate')
  assert.equal(getLibraryTagColor('amber').id, 'pink')
  assert.equal(getLibraryTagColor('unknown').id, 'pink')
})

test('focus-trapped dialogs provide a div root and reader preferences show their real scope', async () => {
  for (const dialog of ['StorageLocation', 'StorageOnboarding', 'ThirdPartyNotices', 'Update']) {
    const component = await readFile(new URL('../src/dialogs/' + dialog + 'Dialog.vue', import.meta.url), 'utf8')
    assert.match(component, /<(?:JmModal|jm-modal)\b[^>]*>\s*<div [^>]*role="dialog"/)
  }
  const reader = await readFile(new URL('../src/dialogs/ReaderDialog.vue', import.meta.url), 'utf8')
  assert.match(reader, /阅读方式 · 仅本书/)
  assert.match(reader, /图片适配 · 本次阅读/)
  assert.match(reader, /所有漫画共用/)
})

test('design system styles stay Chromium 87 safe and avoid version numbers or stray chrome rules', async () => {
  const styles = await readFile(new URL('../src/styles.css', import.meta.url), 'utf8')
  const uiStyles = await readFile(new URL('../src/ui/ui.css', import.meta.url), 'utf8')
  assert.doesNotMatch(styles, /color-mix\(|:has\(|@container|@layer/)
  assert.doesNotMatch(uiStyles, /color-mix\(|:has\(|@container|@layer/)
  assert.doesNotMatch(styles, /:root\[data-theme=['"]light['"]\]\s*\{[^}]*--jm-grid-cols/)
  assert.doesNotMatch(styles, /设计系统\s*v\d+/i)

  const favoriteButton = await readFile(
    new URL('../src/components/DownloadAllFavoriteButton.vue', import.meta.url),
    'utf8',
  )
  assert.match(favoriteButton, /下载全部/)
  assert.doesNotMatch(favoriteButton, /下载本夹|全部下载/)

  const favoritePane = await readFile(new URL('../src/panes/FavoritePane.vue', import.meta.url), 'utf8')
  assert.doesNotMatch(favoritePane, /<FavoriteUpdates/)

  const downloadedPane = await readFile(
    new URL('../src/panes/DownloadedPane/DownloadedPane.vue', import.meta.url),
    'utf8',
  )
  assert.doesNotMatch(downloadedPane, /aria-label="导入漫画"|aria-label="导入文件夹"/)
  assert.match(downloadedPane, /handleCycleDensity/)

  const settingsPane = await readFile(new URL('../src/panes/SettingsPane.vue', import.meta.url), 'utf8')
  assert.match(settingsPane, /aria-label="导入漫画"/)
  assert.match(settingsPane, /aria-label="导入文件夹"/)
})
