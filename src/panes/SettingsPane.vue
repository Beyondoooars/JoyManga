<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import JmIcon from '../components/JmIcon.vue'
import PageHeader from '../components/PageHeader.vue'
import { getVersion } from '@tauri-apps/api/app'
import { JmButton, JmSegmented, JmSelect, JmSlider, JmSwitch, useDialog, useMessage } from '../ui/index.ts'
import { commands, type ReaderFitMode, type ReadingDirection, type ReadingMode, type SearchSort } from '../bindings.ts'
import { useStore } from '../store.ts'
import { useBackHandler } from '../composables/useAndroidBack.ts'
import { useDialogBack } from '../composables/useDialogBack.ts'
import { isAndroid } from '../composables/useIsMobile.ts'
import { useTheme } from '../composables/useTheme.ts'
import { useLayoutTier } from '../composables/useLayoutTier.ts'
import { withAndroidSelection } from '../utils/androidStorage.ts'
import { libraryApi } from '../libraryApi.ts'
import { getErrorMessage } from '../utils/errors.ts'
import { formatNetworkSummary } from '../utils/networkDraft.ts'
import { FIT_MODE_LABELS } from '../utils/readerZoom.ts'
import PathField from '../components/PathField.vue'
import StorageLocationDialog from '../dialogs/StorageLocationDialog.vue'
import ThirdPartyNoticesDialog from '../dialogs/ThirdPartyNoticesDialog.vue'
import SettingsNetworkPanel from './settings/SettingsNetworkPanel.vue'
import SettingsDataPanel from './settings/SettingsDataPanel.vue'

const store = useStore()
const message = useMessage()
const dialog = useDialog()
const { openDialogWithBack } = useDialogBack()
const { isDark, setTheme } = useTheme()
const { isTablet } = useLayoutTier()
const emit = defineEmits<{ (e: 'back'): void }>()

const showStoragePicker = ref(false)
const showThirdPartyNotices = ref(false)
const importing = ref(false)
type SettingsPanelId = 'network' | 'reading' | 'storage' | 'general' | 'data'
// 扁平化五大分类：网络与线路 / 阅读与操控 / 下载与存储 / 浏览与通用 / 数据与关于
const openPanel = ref<SettingsPanelId | null>(isTablet.value ? 'network' : null)
const networkPanelRef = ref<InstanceType<typeof SettingsNetworkPanel> | null>(null)
let disposed = false

watch(
  isTablet,
  (tablet) => {
    if (tablet && openPanel.value === null) {
      openPanel.value = 'network'
    }
  },
  { immediate: true },
)

const activePanel = computed<SettingsPanelId | null>(() =>
  isTablet.value ? (openPanel.value ?? 'network') : openPanel.value,
)

function selectPanel(next: SettingsPanelId) {
  if (openPanel.value === 'network' && next !== 'network') {
    networkPanelRef.value?.flushCleanDraftsOnLeave()
  }
  openPanel.value = next
}

async function importLocalComics(directory = false) {
  if (importing.value) return
  const expectedRoot = store.authoritativeConfig?.downloadDir ?? store.config?.downloadDir
  if (!expectedRoot) {
    message.error('书库目录尚未就绪')
    return
  }
  importing.value = true
  try {
    await withAndroidSelection(directory ? 'directory' : 'cbz', (paths) => executeImport(paths, expectedRoot))
  } catch (error) {
    message.error(`选择文件失败：${getErrorMessage(error)}`)
  } finally {
    importing.value = false
  }
}

async function executeImport(paths: string[], expectedRoot: string) {
  if (!paths || paths.length === 0) return
  importing.value = true
  try {
    const report = await libraryApi.importComics(paths, expectedRoot)
    if (report.imported > 0) message.success(`导入 ${report.imported} 本，跳过 ${report.skipped} 项`)
    else if (report.errors.length === 0) message.info(report.skipped > 0 ? '所选漫画已在书库中' : '没有可导入的漫画')
    if (report.errors.length) {
      await openDialogWithBack(dialog, {
        title: report.imported > 0 ? '部分文件未能导入' : '文件未能导入',
        content: report.errors.join('\n'),
        positiveText: '知道了',
      })
    }
  } catch (error) {
    message.error(`导入失败：${getErrorMessage(error)}`)
  } finally {
    importing.value = false
  }
}

const appVersion = ref('')

function leaveSubPanel() {
  if (openPanel.value === 'network') {
    networkPanelRef.value?.flushCleanDraftsOnLeave()
  }
  openPanel.value = null
}

// 返回键：先退弹窗，再退二级面板，最后退出设置页
useBackHandler(() => {
  if (showThirdPartyNotices.value) {
    showThirdPartyNotices.value = false
    return true
  }
  if (showStoragePicker.value) {
    showStoragePicker.value = false
    return true
  }
  if (!isTablet.value && openPanel.value !== null) {
    leaveSubPanel()
    return true
  }
  if (store.closeSettings()) return true
  return false
}, 50)

onBeforeUnmount(() => {
  disposed = true
})

onMounted(() => {
  void getVersion()
    .then((value) => {
      if (!disposed) appVersion.value = value
    })
    .catch((error) => {
      console.error('读取应用版本失败', error)
    })
})

const readingModeOptions: Array<{ label: string; value: ReadingMode }> = [
  { label: '单页翻页', value: 'Paginated' },
  { label: '上下滚动', value: 'Scroll' },
]
const readingMode = computed({
  get: () => store.config?.readingMode ?? 'Paginated',
  set: (value: ReadingMode) => {
    if (store.config) store.config.readingMode = value
  },
})

const readingDirectionOptions: Array<{ label: string; value: ReadingDirection }> = [
  { label: '从右往左', value: 'RightToLeft' },
  { label: '从左往右', value: 'LeftToRight' },
]
const readingDirection = computed({
  get: () => store.config?.readingDirection ?? 'RightToLeft',
  set: (value: ReadingDirection) => {
    if (store.config) store.config.readingDirection = value
  },
})

const fitModeOptions: Array<{ label: string; value: ReaderFitMode }> = [
  { label: '适合宽度', value: 'width' },
  { label: '适合高度', value: 'height' },
  { label: '适合屏幕', value: 'screen' },
  { label: '原始尺寸', value: 'original' },
]
const defaultFitMode = computed<ReaderFitMode>({
  get: () => store.config?.defaultFitMode ?? 'width',
  set: (value) => {
    if (store.config) store.config.defaultFitMode = value
  },
})

const readerFullscreen = computed({
  get: () => store.config?.readerFullscreen ?? true,
  set: (value: boolean) => {
    if (store.config) store.config.readerFullscreen = value
  },
})
const keepScreenOn = computed({
  get: () => store.config?.keepScreenOn ?? true,
  set: (value: boolean) => {
    if (store.config) store.config.keepScreenOn = value
  },
})
const volumeKeyPaging = computed({
  get: () => store.config?.volumeKeyPaging ?? false,
  set: (value: boolean) => {
    if (store.config) store.config.volumeKeyPaging = value
  },
})
const invertVolumePaging = computed({
  get: () => store.config?.invertVolumePaging ?? false,
  set: (value: boolean) => {
    if (store.config) store.config.invertVolumePaging = value
  },
})

const downloadOnlyWifi = computed({
  get: () => store.config?.downloadOnlyWifi ?? false,
  set: (value: boolean) => {
    if (store.config) store.config.downloadOnlyWifi = value
  },
})
const chapterConcurrency = computed({
  get: () => store.config?.chapterConcurrency ?? 2,
  set: (value: number | null) => {
    if (!store.config) return
    const next = value === null || !Number.isFinite(value) ? 2 : Math.round(value)
    store.config.chapterConcurrency = Math.min(10, Math.max(1, next))
  },
})
const imgConcurrency = computed({
  get: () => store.config?.imgConcurrency ?? 8,
  set: (value: number | null) => {
    if (!store.config) return
    const next = value === null || !Number.isFinite(value) ? 8 : Math.round(value)
    store.config.imgConcurrency = Math.min(50, Math.max(1, next))
  },
})

const searchSortOptions: Array<{ label: string; value: SearchSort }> = [
  { label: '最新', value: 'Latest' },
  { label: '点击', value: 'View' },
  { label: '页数', value: 'Picture' },
  { label: '喜欢', value: 'Like' },
]
const defaultSearchSort = computed<SearchSort>({
  get: () => store.config?.defaultSearchSort ?? 'Latest',
  set: (value) => {
    if (store.config) store.config.defaultSearchSort = value
  },
})

const searchLanguageOptions = [
  { label: '全部语言', value: 'all' },
  { label: '中文', value: 'zh' },
  { label: '日文', value: 'ja' },
  { label: '英文', value: 'en' },
  { label: '韩文', value: 'ko' },
]
const defaultSearchLanguage = computed({
  get: () => store.config?.defaultSearchLanguage ?? 'all',
  set: (value: string) => {
    if (store.config) store.config.defaultSearchLanguage = value
  },
})

const autoCheckUpdate = computed({
  get: () => store.config?.autoCheckUpdate ?? true,
  set: (value: boolean) => {
    if (store.config) store.config.autoCheckUpdate = value
  },
})

function chooseDownloadDir(path: string) {
  const expectedRoot = store.authoritativeConfig?.downloadDir
  if (!expectedRoot) return
  openDialogWithBack(dialog, {
    tone: 'info',
    title: '更改漫画书库位置',
    content: `新下载将写入 ${path}；已下载内容保留在原处，不会被移动。`,
    positiveText: '确认更改',
    negativeText: '取消',
    onPositiveClick: async () => {
      const config = store.config
      if (!config) return
      try {
        if (isAndroid) {
          await store.runConfigMaintenance(async () => {
            const result = await commands.initializeAndroidStorage(path, expectedRoot)
            if (result.status === 'error') throw result.error
            store.applyConfig(result.data)
          })
        } else {
          config.downloadDir = path
          await store.saveConfigNow()
        }
        message.success('书库位置已更新')
      } catch (error) {
        if (!isAndroid && config.downloadDir === path) config.downloadDir = expectedRoot
        message.error(`书库位置未能保存：${getErrorMessage(error)}`)
      }
    },
  })
}

const panelTitle = computed(() => {
  switch (activePanel.value) {
    case 'network':
      return '网络与线路'
    case 'reading':
      return '阅读与操控'
    case 'storage':
      return '下载与存储'
    case 'general':
      return '浏览与通用'
    case 'data':
      return '数据与关于'
    default:
      return '设置'
  }
})

function goBack() {
  if (openPanel.value !== null) leaveSubPanel()
  else emit('back')
}

const networkSummary = computed(() => formatNetworkSummary(store.config, store.vpnActive, store.apiDomainPresets))

const readingSummary = computed(() => {
  if (readingMode.value === 'Scroll') return '上下滚动'
  const dir = readingDirection.value === 'RightToLeft' ? '从右往左' : '从左往右'
  const fit = FIT_MODE_LABELS[defaultFitMode.value] ?? '适合宽度'
  return `单页 · ${dir} · ${fit}`
})

const generalSummary = computed(() => {
  const sortLabel = searchSortOptions.find((item) => item.value === defaultSearchSort.value)?.label ?? '最新'
  const langLabel =
    searchLanguageOptions.find((item) => item.value === defaultSearchLanguage.value)?.label ?? '全部语言'
  return `搜索${sortLabel} · ${langLabel}`
})
</script>

<template>
  <div v-if="store.config" class="settings-page" :class="{ 'is-tablet': isTablet }">
    <PageHeader v-if="!isTablet" :title="panelTitle" @back="goBack" />

    <div class="settings-layout">
      <!-- 左侧导航（平板常驻 Master 栏；手机仅在一级列表态显示） -->
      <aside v-if="isTablet || activePanel === null" class="settings-master">
        <h2 v-if="isTablet" class="master-heading">应用设置</h2>

        <!-- 手机端顶部深浅主题快捷卡（两段式切换胶囊，零歧义） -->
        <div v-if="!isTablet" class="group">
          <div class="row theme-row">
            <span class="row-icon is-brand">
              <JmIcon :name="isDark ? 'moon' : 'sun'" :size="18" variant="duotone" />
            </span>
            <div class="row-copy">
              <strong>深浅主题</strong>
              <span>一键切换深浅外观</span>
            </div>
            <div class="theme-segment" role="group" aria-label="切换深浅主题">
              <button
                type="button"
                class="theme-seg-btn"
                :class="{ 'is-active': !isDark }"
                :aria-pressed="!isDark"
                @click="setTheme('light')">
                浅色
              </button>
              <button
                type="button"
                class="theme-seg-btn"
                :class="{ 'is-active': isDark }"
                :aria-pressed="isDark"
                @click="setTheme('dark')">
                深色
              </button>
            </div>
          </div>
        </div>

        <div class="group">
          <button
            type="button"
            class="nav-row"
            :class="{ 'is-selected': isTablet && activePanel === 'network' }"
            @click="selectPanel('network')">
            <span class="row-icon is-accent"><JmIcon name="wifi" :size="18" variant="duotone" /></span>
            <div class="nav-copy">
              <strong>网络与线路</strong>
              <span>{{ networkSummary }}</span>
            </div>
            <JmIcon v-if="!isTablet" name="chevron-right" :size="16" aria-hidden="true" />
          </button>
          <button
            type="button"
            class="nav-row"
            :class="{ 'is-selected': isTablet && activePanel === 'reading' }"
            @click="selectPanel('reading')">
            <span class="row-icon is-brand"><JmIcon name="book-open-text" :size="18" variant="duotone" /></span>
            <div class="nav-copy">
              <strong>阅读与操控</strong>
              <span>{{ readingSummary }}</span>
            </div>
            <JmIcon v-if="!isTablet" name="chevron-right" :size="16" aria-hidden="true" />
          </button>
          <button
            type="button"
            class="nav-row"
            :class="{ 'is-selected': isTablet && activePanel === 'storage' }"
            @click="selectPanel('storage')">
            <span class="row-icon is-accent"><JmIcon name="folder" :size="18" variant="duotone" /></span>
            <div class="nav-copy">
              <strong>下载与存储</strong>
              <span>{{ store.config.downloadDir }}</span>
            </div>
            <JmIcon v-if="!isTablet" name="chevron-right" :size="16" aria-hidden="true" />
          </button>
          <button
            type="button"
            class="nav-row"
            :class="{ 'is-selected': isTablet && activePanel === 'general' }"
            @click="selectPanel('general')">
            <span class="row-icon is-brand"><JmIcon name="sliders" :size="18" variant="duotone" /></span>
            <div class="nav-copy">
              <strong>浏览与通用</strong>
              <span>{{ generalSummary }}</span>
            </div>
            <JmIcon v-if="!isTablet" name="chevron-right" :size="16" aria-hidden="true" />
          </button>
        </div>

        <div class="group">
          <button
            type="button"
            class="nav-row"
            :class="{ 'is-selected': isTablet && activePanel === 'data' }"
            @click="selectPanel('data')">
            <span class="row-icon is-neutral"><JmIcon name="database" :size="18" variant="duotone" /></span>
            <div class="nav-copy">
              <strong>数据与关于</strong>
              <span>备份、缓存清理{{ appVersion ? ` · v${appVersion}` : '' }}</span>
            </div>
            <JmIcon v-if="!isTablet" name="chevron-right" :size="16" aria-hidden="true" />
          </button>
        </div>
      </aside>

      <!-- 右侧明细（平板常驻全宽铺满；手机仅在进入二级面板时显示） -->
      <section v-if="isTablet || activePanel !== null" class="settings-detail">
        <header v-if="isTablet" class="detail-header">
          <h1>{{ panelTitle }}</h1>
        </header>

        <!-- 二级：阅读与操控 -->
        <template v-if="activePanel === 'reading'">
          <section class="group">
            <div class="field">
              <label class="field-label">默认阅读方式</label>
              <JmSegmented v-model:value="readingMode" :options="readingModeOptions" block aria-label="默认阅读方式" />
            </div>
            <div v-if="readingMode === 'Paginated'" class="field">
              <label class="field-label">翻页方向</label>
              <JmSegmented
                v-model:value="readingDirection"
                :options="readingDirectionOptions"
                block
                aria-label="翻页方向" />
            </div>
            <div class="field">
              <label class="field-label">默认图片适配</label>
              <JmSelect v-model:value="defaultFitMode" :options="fitModeOptions" title="图片适配模式" />
            </div>
          </section>

          <section class="group">
            <div class="row">
              <div class="row-copy"><strong>默认沉浸全屏</strong></div>
              <JmSwitch v-model:value="readerFullscreen" aria-label="默认沉浸全屏" />
            </div>
            <div class="row">
              <div class="row-copy"><strong>屏幕常亮</strong></div>
              <JmSwitch v-model:value="keepScreenOn" aria-label="阅读时屏幕常亮" />
            </div>
            <div v-if="isAndroid" class="row">
              <div class="row-copy"><strong>音量键翻页</strong></div>
              <JmSwitch v-model:value="volumeKeyPaging" aria-label="音量键翻页" />
            </div>
            <div v-if="isAndroid && volumeKeyPaging" class="row">
              <div class="row-copy">
                <strong>反转音量键方向</strong>
                <span>音量加翻下一页，音量减翻上一页</span>
              </div>
              <JmSwitch v-model:value="invertVolumePaging" aria-label="反转音量键方向" />
            </div>
          </section>
        </template>

        <!-- 二级：下载与存储（含低频本地导入入口） -->
        <template v-else-if="activePanel === 'storage'">
          <section class="group">
            <div class="field">
              <PathField v-model:value="store.config.downloadDir" label="漫画书库" />
              <JmButton secondary size="small" block @click="showStoragePicker = true">更改位置</JmButton>
            </div>
            <div v-if="isAndroid" class="row">
              <div class="row-copy">
                <strong>仅 Wi-Fi 下载</strong>
              </div>
              <JmSwitch v-model:value="downloadOnlyWifi" aria-label="仅 Wi-Fi 下载" />
            </div>
            <div class="field">
              <div class="field-head">
                <label class="field-label">同时下载章节</label>
                <span class="field-val">{{ chapterConcurrency }}</span>
              </div>
              <JmSlider v-model:value="chapterConcurrency" :min="1" :max="10" :step="1" aria-label="同时下载章节" />
            </div>
            <div class="field">
              <div class="field-head">
                <label class="field-label">单话并发图片</label>
                <span class="field-val">{{ imgConcurrency }}</span>
              </div>
              <JmSlider v-model:value="imgConcurrency" :min="1" :max="50" :step="1" aria-label="单话并发图片" />
            </div>
            <StorageLocationDialog v-model:show="showStoragePicker" @select="chooseDownloadDir" />
          </section>

          <section class="group">
            <div class="field">
              <label class="field-label">本地漫画导入</label>
              <p class="import-hint">可在系统文件管理器直接用 JoyManga 打开 CBZ，或在此手动导入文件与目录。</p>
              <div class="import-actions">
                <button
                  type="button"
                  class="jm-btn"
                  :disabled="importing"
                  aria-label="导入漫画"
                  @click="importLocalComics(false)">
                  <JmIcon name="plus" :size="16" />
                  导入漫画
                </button>
                <button
                  type="button"
                  class="jm-btn"
                  :disabled="importing"
                  aria-label="导入文件夹"
                  @click="importLocalComics(true)">
                  <JmIcon name="folder-open" :size="16" />
                  导入文件夹
                </button>
              </div>
            </div>
          </section>
        </template>

        <!-- 二级：浏览与通用 -->
        <template v-else-if="activePanel === 'general'">
          <section class="group">
            <div class="field">
              <label class="field-label">默认搜索排序</label>
              <JmSelect v-model:value="defaultSearchSort" :options="searchSortOptions" title="默认搜索排序" />
            </div>
            <div class="field">
              <label class="field-label">默认搜索语言</label>
              <JmSelect v-model:value="defaultSearchLanguage" :options="searchLanguageOptions" title="默认搜索语言" />
            </div>
            <div class="row">
              <div class="row-copy"><strong>启动时自动检查更新</strong></div>
              <JmSwitch v-model:value="autoCheckUpdate" aria-label="启动时自动检查更新" />
            </div>
          </section>
        </template>

        <!-- 保留 KeepAlive 期间的激活/失活钩子，并显式传入二级面板可见态以协同草稿归并、测速取消与体积刷新 -->
        <SettingsNetworkPanel
          ref="networkPanelRef"
          v-show="activePanel === 'network'"
          :panel-active="activePanel === 'network'" />
        <SettingsDataPanel
          v-show="activePanel === 'data'"
          v-model:show-third-party-notices="showThirdPartyNotices"
          :app-version="appVersion"
          :panel-active="activePanel === 'data'" />
        <ThirdPartyNoticesDialog v-model:show="showThirdPartyNotices" />
      </section>
    </div>
  </div>
</template>

<style scoped src="./settings/settingsShared.css"></style>

<style scoped>
.settings-page {
  display: flex;
  height: 100%;
  min-height: 0;
  flex-direction: column;
  background: var(--jm-bg);
}

.settings-layout {
  display: flex;
  flex: 1 1 auto;
  min-height: 0;
  flex-direction: column;
  overflow: hidden;
}

.settings-page.is-tablet .settings-layout {
  flex-direction: row;
}

.settings-master {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
  overscroll-behavior: contain;
  touch-action: pan-y;
  padding: 12px var(--jm-gutter) 28px;
}

.settings-page.is-tablet .settings-master {
  flex: 0 0 260px;
  padding: calc(18px + var(--safe-top)) 16px 28px;
  border-right: 1px solid var(--jm-line);
  background: var(--jm-surface);
}

.master-heading {
  margin: 0 0 14px;
  padding: 0 8px;
  color: var(--jm-text);
  font-size: var(--jm-fs-title);
  font-weight: 700;
}

.settings-page.is-tablet .settings-master .group {
  border: 0;
  padding: 0;
  margin-bottom: 8px;
  background: transparent;
}

.settings-page.is-tablet .nav-row.is-selected {
  color: var(--jm-brand);
  background: var(--jm-brand-soft);
}

.settings-page.is-tablet .nav-row.is-selected .nav-copy strong {
  color: var(--jm-brand);
}

.settings-detail {
  flex: 1 1 auto;
  min-width: 0;
  min-height: 0;
  overflow-y: auto;
  overscroll-behavior: contain;
  touch-action: pan-y;
  padding: 12px var(--jm-gutter) 28px;
}

.settings-page.is-tablet .settings-detail {
  padding: calc(18px + var(--safe-top)) var(--jm-gutter) 32px;
}

.detail-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 16px;
}

.detail-header h1 {
  margin: 0;
  color: var(--jm-text);
  font-size: var(--jm-fs-title);
  font-weight: 700;
}

.theme-row {
  gap: 10px;
}

.theme-segment {
  display: inline-flex;
  flex: 0 0 auto;
  gap: 2px;
  padding: 3px;
  border-radius: var(--jm-r-pill);
  background: var(--jm-sunken);
}

.theme-seg-btn {
  height: 28px;
  padding: 0 12px;
  color: var(--jm-text-2);
  border: 0;
  border-radius: var(--jm-r-pill);
  background: transparent;
  font-size: var(--jm-fs-xs);
  font-weight: 600;
  white-space: nowrap;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out);
}

.theme-seg-btn.is-active {
  color: #fff;
  background: var(--jm-brand);
}

.import-hint {
  margin: 0;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
  line-height: 1.5;
}

.import-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}

.import-actions .jm-btn {
  flex: 1 1 130px;
}

.row-icon {
  display: grid;
  width: 34px;
  height: 34px;
  flex: 0 0 auto;
  place-items: center;
  border-radius: var(--jm-r-sm);
}

.row-icon.is-brand {
  color: var(--jm-brand);
  background: var(--jm-brand-soft);
}

.row-icon.is-accent {
  color: var(--jm-accent);
  background: var(--jm-accent-soft);
}

.row-icon.is-neutral {
  color: var(--jm-text-2);
  background: var(--jm-sunken);
}

.field-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.field-val {
  color: var(--jm-brand);
  font-size: var(--jm-fs-sm);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

/* 自适应控件尺寸：手机 38px 轻巧紧凑，平板 44px 舒适易点 */
.settings-page :deep(.jm-ui-select),
.settings-page :deep(.jm-ui-input),
.settings-page :deep(.jm-ui-segmented) {
  min-height: var(--jm-btn-h);
}

.settings-page :deep(.jm-ui-btn--block),
.settings-page :deep(.jm-ui-btn--medium:not(.inline-action-btn)) {
  min-height: var(--jm-btn-h);
}
</style>
