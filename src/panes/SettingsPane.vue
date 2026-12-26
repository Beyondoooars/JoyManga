<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import JmIcon from '../components/JmIcon.vue'
import PageHeader from '../components/PageHeader.vue'
import { getVersion } from '@tauri-apps/api/app'
import { useDialog, useMessage } from 'naive-ui'
import {
  type NetworkProbe,
  type ReaderFitMode,
  type ReadingDirection,
  type ReadingMode,
  type SearchSort,
} from '../bindings.ts'
import { useStore } from '../store.ts'
import { useBackHandler } from '../composables/useAndroidBack.ts'
import { useDialogBack } from '../composables/useDialogBack.ts'
import { isAndroid as isAndroidDevice } from '../composables/useIsMobile.ts'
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
const isAndroid = computed(() => isAndroidDevice)
const emit = defineEmits<{ (e: 'back'): void }>()

const showStoragePicker = ref(false)
const showThirdPartyNotices = ref(false)
// 扁平化五大分类：网络与线路 / 阅读与操控 / 下载与存储 / 浏览与通用 / 数据与关于
const openPanel = ref<'network' | 'reading' | 'storage' | 'general' | 'data' | null>(null)
const networkPanelRef = ref<InstanceType<typeof SettingsNetworkPanel> | null>(null)
let disposed = false

const domainStatus = ref<NetworkProbe>()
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
  if (openPanel.value !== null) {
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
  openDialogWithBack(dialog, {
    tone: 'info',
    title: '更改漫画书库位置',
    content: `新下载将写入 ${path}；已下载内容保留在原处，不会被移动。`,
    positiveText: '确认更改',
    negativeText: '取消',
    onPositiveClick: async () => {
      const config = store.config
      if (!config) return
      const previous = config.downloadDir
      config.downloadDir = path
      try {
        await store.saveConfigNow()
        message.success('书库位置已更新')
      } catch (error) {
        config.downloadDir = previous
        message.error(`书库位置未能保存：${getErrorMessage(error)}`)
      }
    },
  })
}

const panelTitle = computed(() => {
  switch (openPanel.value) {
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
  <div v-if="store.config" class="settings-page">
    <PageHeader :title="panelTitle" @back="goBack" />

    <div class="settings-scroll">
      <!-- 一级：五大扁平分类 -->
      <template v-if="openPanel === null">
        <div class="group">
          <button type="button" class="nav-row" @click="openPanel = 'network'">
            <span class="row-icon is-accent"><JmIcon name="wifi" :size="19" variant="duotone" /></span>
            <div class="nav-copy">
              <strong>网络与线路</strong>
              <span>{{ networkSummary }}</span>
            </div>
            <JmIcon name="chevron-right" :size="16" aria-hidden="true" />
          </button>
          <button type="button" class="nav-row" @click="openPanel = 'reading'">
            <span class="row-icon is-brand"><JmIcon name="book-open-text" :size="19" variant="duotone" /></span>
            <div class="nav-copy">
              <strong>阅读与操控</strong>
              <span>{{ readingSummary }}</span>
            </div>
            <JmIcon name="chevron-right" :size="16" aria-hidden="true" />
          </button>
          <button type="button" class="nav-row" @click="openPanel = 'storage'">
            <span class="row-icon is-brand"><JmIcon name="folder" :size="19" variant="duotone" /></span>
            <div class="nav-copy">
              <strong>下载与存储</strong>
              <span>{{ store.config.downloadDir }}</span>
            </div>
            <JmIcon name="chevron-right" :size="16" aria-hidden="true" />
          </button>
          <button type="button" class="nav-row" @click="openPanel = 'general'">
            <span class="row-icon is-accent"><JmIcon name="sliders" :size="19" variant="duotone" /></span>
            <div class="nav-copy">
              <strong>浏览与通用</strong>
              <span>{{ generalSummary }}</span>
            </div>
            <JmIcon name="chevron-right" :size="16" aria-hidden="true" />
          </button>
        </div>

        <div class="group">
          <button type="button" class="nav-row" @click="openPanel = 'data'">
            <span class="row-icon is-neutral"><JmIcon name="database" :size="19" variant="duotone" /></span>
            <div class="nav-copy">
              <strong>数据与关于</strong>
              <span>备份、缓存清理{{ appVersion ? ` · v${appVersion}` : '' }}</span>
            </div>
            <JmIcon name="chevron-right" :size="16" aria-hidden="true" />
          </button>
        </div>
      </template>

      <!-- 二级：阅读与操控 -->
      <template v-else-if="openPanel === 'reading'">
        <section class="group">
          <div class="field">
            <label class="field-label">阅读方式</label>
            <n-select v-model:value="readingMode" :options="readingModeOptions" />
          </div>
          <div v-if="readingMode === 'Paginated'" class="field">
            <label class="field-label">翻页方向</label>
            <n-select v-model:value="readingDirection" :options="readingDirectionOptions" />
          </div>
          <div class="field">
            <label class="field-label">默认图片适配</label>
            <n-select v-model:value="defaultFitMode" :options="fitModeOptions" />
          </div>
        </section>

        <section class="group">
          <div class="row">
            <div class="row-copy"><strong>默认沉浸全屏</strong></div>
            <n-switch v-model:value="readerFullscreen" aria-label="默认沉浸全屏" />
          </div>
          <div class="row">
            <div class="row-copy"><strong>屏幕常亮</strong></div>
            <n-switch v-model:value="keepScreenOn" aria-label="阅读时屏幕常亮" />
          </div>
          <div v-if="isAndroid" class="row">
            <div class="row-copy"><strong>音量键翻页</strong></div>
            <n-switch v-model:value="volumeKeyPaging" aria-label="音量键翻页" />
          </div>
          <div v-if="isAndroid && volumeKeyPaging" class="row">
            <div class="row-copy">
              <strong>反转音量键方向</strong>
              <span>音量加翻下一页，音量减翻上一页</span>
            </div>
            <n-switch v-model:value="invertVolumePaging" aria-label="反转音量键方向" />
          </div>
        </section>
      </template>

      <!-- 二级：下载与存储 -->
      <template v-else-if="openPanel === 'storage'">
        <section class="group">
          <div class="field">
            <PathField v-model:value="store.config.downloadDir" label="漫画书库" />
            <n-button secondary size="small" block @click="showStoragePicker = true">更改位置</n-button>
          </div>
          <div v-if="isAndroid" class="row">
            <div class="row-copy">
              <strong>仅 Wi-Fi 下载</strong>
            </div>
            <n-switch v-model:value="downloadOnlyWifi" aria-label="仅 Wi-Fi 下载" />
          </div>
          <div class="field">
            <div class="field-head">
              <label class="field-label">同时下载章节</label>
              <span class="field-val">{{ chapterConcurrency }}</span>
            </div>
            <n-slider v-model:value="chapterConcurrency" :min="1" :max="10" :step="1" />
          </div>
          <div class="field">
            <div class="field-head">
              <label class="field-label">单话并发图片</label>
              <span class="field-val">{{ imgConcurrency }}</span>
            </div>
            <n-slider v-model:value="imgConcurrency" :min="1" :max="50" :step="1" />
          </div>
          <StorageLocationDialog v-model:show="showStoragePicker" @select="chooseDownloadDir" />
        </section>
      </template>

      <!-- 二级：浏览与通用 -->
      <template v-else-if="openPanel === 'general'">
        <section class="group">
          <div class="field">
            <label class="field-label">默认搜索排序</label>
            <n-select v-model:value="defaultSearchSort" :options="searchSortOptions" />
          </div>
          <div class="field">
            <label class="field-label">默认搜索语言</label>
            <n-select v-model:value="defaultSearchLanguage" :options="searchLanguageOptions" />
          </div>
          <div class="row">
            <div class="row-copy"><strong>启动时自动检查更新</strong></div>
            <n-switch v-model:value="autoCheckUpdate" aria-label="启动时自动检查更新" />
          </div>
        </section>
      </template>

      <!-- 保留 KeepAlive 期间的激活/失活钩子，并显式传入二级面板可见态以协同草稿归并、测速取消与体积刷新 -->
      <SettingsNetworkPanel
        ref="networkPanelRef"
        v-show="openPanel === 'network'"
        v-model:domain-status="domainStatus"
        :panel-active="openPanel === 'network'" />
      <SettingsDataPanel
        v-show="openPanel === 'data'"
        v-model:show-third-party-notices="showThirdPartyNotices"
        :app-version="appVersion"
        :panel-active="openPanel === 'data'" />
      <ThirdPartyNoticesDialog v-model:show="showThirdPartyNotices" />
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

.settings-scroll {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
  overscroll-behavior: contain;
  touch-action: pan-y;
  padding: 12px var(--jm-gutter) 28px;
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

/* 触控尺寸：控件统一 46dp */
.settings-page :deep(.n-base-selection),
.settings-page :deep(.n-input) {
  --n-height: 46px !important;
  min-height: 46px;
}

.settings-page :deep(.n-button:not(.inline-action-btn)) {
  min-height: 42px;
}
</style>
