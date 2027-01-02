<script setup lang="ts">
import { computed, onActivated, onMounted, ref, toRaw, watch } from 'vue'
import JmIcon from '../../components/JmIcon.vue'
import JmBrandLogo from '../../components/JmBrandLogo.vue'
import { JmAlert, JmButton, JmSelect, JmSpin, useDialog, useMessage } from '../../ui/index.ts'
import { commands, type LogLevel, type Value } from '../../bindings.ts'
import { useStore } from '../../store.ts'
import { useDialogBack } from '../../composables/useDialogBack.ts'
import { useAppUpdate } from '../../composables/useAppUpdate.ts'
import {
  withAndroidSelection,
  exportToAndroidDownloads,
  isUnderPublicDownloads,
  hasAllFilesAccess,
  hasAndroidBridge,
  canWritePublicDownloads,
  clearAndroidNativeCache,
  downloadsPath,
  libraryPath,
  getAndroidInactiveStagingBytes,
} from '../../utils/androidStorage.ts'
import { isAndroid } from '../../composables/useIsMobile.ts'
import { getErrorMessage } from '../../utils/errors.ts'
import { getFrontendErrorLogs } from '../../utils/frontendErrors.ts'
import { isTauriRuntime } from '../../utils/runtime.ts'

const props = withDefaults(
  defineProps<{
    appVersion?: string
    panelActive?: boolean
  }>(),
  { panelActive: true },
)

const showThirdPartyNotices = defineModel<boolean>('showThirdPartyNotices', { default: false })

const store = useStore()
const message = useMessage()
const dialog = useDialog()
const { openDialogWithBack } = useDialogBack()
const {
  checking: updateChecking,
  hasUpdate: updateHasUpdate,
  latestVersion: updateLatestVersion,
  errorMessage: updateError,
  showUpdateDialog,
  checkForUpdates,
} = useAppUpdate()

const logLevelOptions: Array<{ label: string; value: LogLevel }> = [
  { label: 'TRACE', value: 'TRACE' },
  { label: 'DEBUG', value: 'DEBUG' },
  { label: 'INFO', value: 'INFO' },
  { label: 'WARN', value: 'WARN' },
  { label: 'ERROR', value: 'ERROR' },
  { label: '关闭', value: 'OFF' },
]

const cacheSize = ref<number | undefined>(undefined)
const cacheSizeLoading = ref(false)
const logsDirSize = ref<number | undefined>(undefined)
const logsSizeLoading = ref(false)
const dataBusy = ref('')
const dataError = ref('')

const logLevel = computed({
  get: () => store.config?.logLevel ?? 'INFO',
  set: (value: LogLevel) => {
    if (store.config) store.config.logLevel = value
  },
})

function formatBytes(bytes: number | undefined, loading: boolean, emptyText: string): string {
  if (loading && bytes === undefined) return '统计中…'
  if (bytes === undefined) return ''
  if (bytes === 0) return emptyText
  if (bytes < 1024 * 1024) return `${Math.max(0.1, bytes / 1024).toFixed(0)} KB`
  return `${(bytes / 1048576).toFixed(1)} MB`
}

const cacheSizeText = computed(() => formatBytes(cacheSize.value, cacheSizeLoading.value, '0 MB'))
const logsSizeText = computed(() => formatBytes(logsDirSize.value, logsSizeLoading.value, '无日志'))

async function refreshCacheSize() {
  if (!isTauriRuntime()) return
  cacheSizeLoading.value = true
  try {
    const result = await commands.getCacheSize()
    if (result.status === 'ok') {
      cacheSize.value = result.data + getAndroidInactiveStagingBytes()
    }
  } catch {
    /* 被动刷新不打断用户操作 */
  } finally {
    cacheSizeLoading.value = false
  }
}

async function refreshLogsDirSize() {
  if (!isTauriRuntime()) return
  logsSizeLoading.value = true
  try {
    const result = await commands.getLogsDirSize()
    if (result.status === 'ok') logsDirSize.value = result.data
  } catch {
    /* 被动刷新不打断用户操作 */
  } finally {
    logsSizeLoading.value = false
  }
}

function refreshStorageSizes() {
  void refreshCacheSize()
  void refreshLogsDirSize()
}

onMounted(() => {
  if (props.panelActive) refreshStorageSizes()
})
onActivated(() => {
  if (props.panelActive) refreshStorageSizes()
})
watch(
  () => props.panelActive,
  (active) => {
    if (active) {
      dataError.value = ''
      refreshStorageSizes()
    }
  },
)

async function dataAction(name: string, action: () => Promise<void>) {
  if (dataBusy.value) return
  dataBusy.value = name
  dataError.value = ''
  try {
    await action()
  } catch (error) {
    dataError.value = getErrorMessage(error)
    message.error(dataError.value)
  } finally {
    dataBusy.value = ''
  }
}

async function backup() {
  await dataAction('backup', async () => {
    if (store.configIsDirty()) {
      await store.saveConfigNow()
    }
    await store.flushReadingStateSave()
    const readingState: Value = JSON.parse(JSON.stringify(toRaw(store.readingState)))
    const result = await commands.backupAppData(readingState)
    if (result.status === 'error') throw new Error(result.error.err_message)
    if (isUnderPublicDownloads(result.data)) {
      message.success(`备份已保存到 ${result.data}`)
      return
    }
    const published = await exportToAndroidDownloads(result.data)
    if (!published.cancelled) message.success('备份已保存到系统下载')
  })
}

function restore() {
  openDialogWithBack(dialog, {
    tone: 'info',
    title: '恢复备份',
    content: '将用备份覆盖当前设置和任务队列。备份包含阅读记录或归档设置时，也会恢复这些内容。已下载的漫画文件将保留。',
    positiveText: '选择备份文件',
    negativeText: '取消',
    onPositiveClick: () => {
      void dataAction('restore', async () => {
        await withAndroidSelection('backup', async (paths) => {
          store.cancelPendingReadingStateSave()
          const result = await store.runConfigMaintenance(() => commands.restoreAppData(paths[0]))
          if (result.status === 'error') throw new Error(result.error.err_message)
          const outcome = result.data
          store.applyConfig(outcome.config, true)
          store.resetProgressHistory()
          store.invalidateDownloadedLibrary({ clear: true })

          const completed = ['设置和任务队列已写入']
          const retained: string[] = []
          const failures: string[] = []
          if (outcome.archiveIntentsRestored === null) retained.push('已保留现有归档设置')
          let readingStateAppliedInline = false
          if (outcome.readingState === null) {
            retained.push('备份未包含阅读记录，已保留现有进度和书签')
          } else {
            try {
              const imported = store.importReadingStateSnapshot(outcome.readingState)
              if (imported === 'invalid') failures.push('阅读记录格式无效，已保留现有进度和书签')
              else if (imported === 'write-failed') failures.push('阅读记录未能写入，已保留现有进度和书签')
              else {
                completed.push('阅读进度和书签已恢复')
                readingStateAppliedInline = true
              }
            } catch (error) {
              failures.push(`阅读记录导入失败（${getErrorMessage(error)}）`)
            }
          }

          const [session, tasks] = await Promise.allSettled([
            (async () => store.applySession(await commands.getSession()))(),
            store.reloadTasks(),
            ...(readingStateAppliedInline ? [] : [store.hydrateReadingState(outcome.config.downloadDir)]),
          ])
          if (session.status === 'rejected') failures.push(`会话刷新失败（${getErrorMessage(session.reason)}）`)
          if (tasks.status === 'rejected') failures.push(`任务列表刷新失败（${getErrorMessage(tasks.reason)}）`)

          if (failures.length) {
            message.warning(['备份部分恢复', ...completed, ...retained, ...failures].join('；'))
          } else {
            message.success(['备份已恢复', ...retained].join('；'))
          }
        })
      })
    },
  })
}

async function clearCache() {
  await dataAction('cache', async () => {
    clearAndroidNativeCache()
    const result = await commands.clearCache()
    if (result.status === 'error') throw new Error(result.error.err_message)
    store.bumpCoverRetryEpoch()
    message.success('缓存已清理，漫画与阅读记录保留')
    await refreshCacheSize()
  })
}

function resetSettings() {
  openDialogWithBack(dialog, {
    tone: 'error',
    title: '重置设置',
    content: '恢复默认设置并清除账号、任务队列与归档设置；已下载的漫画与阅读记录保留。',
    positiveText: '重置设置',
    negativeText: '取消',
    onPositiveClick: () =>
      dataAction('reset', async () => {
        await store.runConfigMaintenance(async () => {
          const result = await commands.resetAppState()
          if (result.status === 'error') throw new Error(result.error.err_message)
          let nextCfg = result.data
          if (isAndroid && hasAndroidBridge() && !nextCfg.androidStorageInitialized) {
            const targetDir = hasAllFilesAccess() && canWritePublicDownloads() ? downloadsPath() : libraryPath()
            if (targetDir) {
              const initResult = await commands.initializeAndroidStorage(targetDir, null)
              if (initResult.status === 'ok') {
                nextCfg = initResult.data
              }
            }
          }
          store.applyConfig(nextCfg, true)
          return nextCfg
        })
        store.applySession(await commands.getSession())
        store.resetProgressHistory()
        store.invalidateDownloadedLibrary({ clear: true })
        message.success('设置已重置')
      }),
  })
}

async function exportLogs() {
  await dataAction('logs', async () => {
    const logs = getFrontendErrorLogs()
    const result = await commands.exportLogs(logs)
    if (result.status === 'error') throw new Error(result.error.err_message)
    if (isUnderPublicDownloads(result.data.filePath)) {
      message.success(`诊断包已保存到 ${result.data.filePath}`)
      return
    }
    const published = await exportToAndroidDownloads(result.data.filePath)
    if (!published.cancelled) message.success('诊断包已保存到系统下载')
  })
}

async function clearLogsAction() {
  await dataAction('logs-clear', async () => {
    if (store.configIsDirty()) {
      await store.saveConfigNow()
    }
    const result = await store.runConfigMaintenance(() => commands.clearLogs())
    if (result.status === 'error') throw new Error(result.error.err_message)
    message.success('日志已清理')
    await refreshLogsDirSize()
  })
}
</script>

<template>
  <div class="data-panel">
    <!-- 1. 备份与恢复 -->
    <section class="group">
      <button type="button" class="nav-row" :disabled="!!dataBusy" @click="backup">
        <div class="nav-copy">
          <strong>导出备份</strong>
        </div>
        <JmIcon name="chevron-right" v-if="dataBusy !== 'backup'" :size="16" aria-hidden="true" />
        <JmSpin v-else :size="16" />
      </button>
      <button type="button" class="nav-row" :disabled="!!dataBusy" @click="restore">
        <div class="nav-copy">
          <strong>恢复备份</strong>
        </div>
        <JmIcon name="chevron-right" v-if="dataBusy !== 'restore'" :size="16" aria-hidden="true" />
        <JmSpin v-else :size="16" />
      </button>
    </section>

    <!-- 2. 缓存、日志与重置（直接平铺展示，无折叠套娃） -->
    <section class="group">
      <button type="button" class="nav-row" :disabled="!!dataBusy" @click="clearCache">
        <div class="nav-copy">
          <strong>清理缓存</strong>
        </div>
        <span v-if="cacheSizeText" class="row-metric">{{ cacheSizeText }}</span>
        <JmIcon name="chevron-right" v-if="dataBusy !== 'cache'" :size="16" aria-hidden="true" />
        <JmSpin v-else :size="16" />
      </button>
      <button type="button" class="nav-row" :disabled="!!dataBusy" @click="exportLogs">
        <div class="nav-copy">
          <strong>导出诊断包</strong>
        </div>
        <JmIcon name="chevron-right" v-if="dataBusy !== 'logs'" :size="16" aria-hidden="true" />
        <JmSpin v-else :size="16" />
      </button>
      <div class="field">
        <label class="field-label">日志等级</label>
        <JmSelect v-model:value="logLevel" :disabled="!!dataBusy" :options="logLevelOptions" title="日志等级" />
      </div>
      <div class="row">
        <div class="row-copy">
          <strong>运行日志</strong>
          <span v-if="logsSizeText" class="jm-tabular">{{ logsSizeText }}</span>
        </div>
        <JmButton
          size="small"
          secondary
          :disabled="!!dataBusy"
          :loading="dataBusy === 'logs-clear'"
          @click="clearLogsAction">
          清理日志
        </JmButton>
      </div>
      <div class="reset-wrap">
        <JmButton type="error" secondary block :disabled="!!dataBusy" @click="resetSettings">重置设置</JmButton>
      </div>
    </section>

    <JmAlert v-if="dataError" type="error" :show-icon="false" class="data-alert">{{ dataError }}</JmAlert>

    <!-- 3. 版本与关于 -->
    <section class="group">
      <div class="brand-row">
        <JmBrandLogo :size="42" class="brand-mark" />
        <div class="brand-copy">
          <strong>JoyManga</strong>
          <span v-if="appVersion" class="jm-tabular">v{{ appVersion }}</span>
        </div>
      </div>
      <div class="row">
        <div class="row-copy">
          <strong>版本更新</strong>
        </div>
        <div class="update-cell">
          <span v-if="updateHasUpdate" class="update-new">v{{ updateLatestVersion }}</span>
          <span v-else-if="updateError" class="update-error">{{ updateError }}</span>
          <span v-else-if="!updateChecking && updateLatestVersion" class="update-ok">已是最新</span>
          <JmButton v-if="updateHasUpdate" type="primary" size="small" @click="showUpdateDialog = true">查看</JmButton>
          <JmButton size="small" secondary :loading="updateChecking" @click="checkForUpdates(false)">检查更新</JmButton>
        </div>
      </div>
      <button type="button" class="nav-row inner" @click="showThirdPartyNotices = true">
        <div class="nav-copy">
          <strong>开源许可</strong>
        </div>
        <JmIcon name="chevron-right" :size="16" aria-hidden="true" />
      </button>
    </section>
  </div>
</template>

<style scoped src="./settingsShared.css"></style>

<style scoped>
.row-metric {
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
  font-variant-numeric: tabular-nums;
}

.reset-wrap {
  padding: 6px 12px 10px;
}

.data-alert {
  margin-bottom: 12px;
}

.brand-row {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 14px 12px;
}

.brand-mark {
  width: 44px;
  height: 44px;
  flex: 0 0 auto;
  border-radius: var(--jm-r-md);
}

.brand-copy {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.brand-copy strong {
  font-size: var(--jm-fs-title);
  font-weight: 700;
  letter-spacing: -0.015em;
}

.brand-copy span {
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
}

.update-cell {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  justify-content: flex-end;
  font-variant-numeric: tabular-nums;
}

.update-new {
  color: var(--jm-brand);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
}

.update-ok {
  color: var(--jm-success);
  font-size: var(--jm-fs-xs);
}

.update-error {
  color: var(--jm-danger);
  font-size: var(--jm-fs-xs);
}
</style>
