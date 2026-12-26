<script setup lang="ts">
import type { Comic } from '../../bindings.ts'
import { computed, h, onActivated, onDeactivated, onMounted, onScopeDispose, ref, watch, watchEffect } from 'vue'
import DownloadedComicCard from './components/DownloadedComicCard.vue'
import { useStore } from '../../store.ts'
import { NCheckbox, useDialog, useMessage } from 'naive-ui'
import JmIcon from '../../components/JmIcon.vue'
import ProgressesPane from '../ProgressesPane/ProgressesPane.vue'
import { getErrorMessage } from '../../utils/errors.ts'
import { hasAllFilesAccess, requestAllFilesAccessAndWait, withAndroidSelection } from '../../utils/androidStorage.ts'
import { isAndroid } from '../../composables/useIsMobile.ts'
import { filterLibrary } from '../../utils/librarySearch.ts'
import { libraryApi } from '../../libraryApi.ts'
import { useDialogBack } from '../../composables/useDialogBack.ts'
import { useBackHandler } from '../../composables/useAndroidBack.ts'

const store = useStore()
const message = useMessage()
const dialog = useDialog()
const { openDialogWithBack } = useDialogBack()

const checkedIds = ref<Set<number>>(new Set())
const loading = ref(false)
const importing = ref(false)
const searchQuery = ref('')
const libraryFilter = ref<'all' | 'reading' | 'bookmarks' | 'imported'>('all')
const sortOrder = ref<'added' | 'read' | 'title'>('added')
const filterSheetOpen = ref(false)

const PAGE_SIZE = 24

// 选中项按整个书库取，而不是只看当前页：下载完成会刷新列表并重排，
// 选中的漫画可能被挤到其它页，只看当前页会弹出「删除 0 本」的空操作。
const checkedComics = computed(() => store.downloadedComics.filter((comic) => checkedIds.value.has(comic.id)))

const filters = computed(() => [
  { value: 'all' as const, label: '全部', count: store.downloadedComics.length },
  {
    value: 'reading' as const,
    label: '在读',
    count: store.downloadedComics.filter((comic) => !!store.readingState.progress[String(comic.id)]).length,
  },
  {
    value: 'bookmarks' as const,
    label: '有书签',
    count: store.downloadedComics.filter((comic) => store.bookmarkedComicIds.has(comic.id)).length,
  },
  {
    value: 'imported' as const,
    label: '本地导入',
    count: store.downloadedComics.filter((comic) => comic.id < 0).length,
  },
])

const sortOptions = [
  { value: 'added' as const, label: '最近加入' },
  { value: 'read' as const, label: '最近阅读' },
  { value: 'title' as const, label: '标题' },
]

const activeFilterLabel = computed(
  () => filters.value.find((filter) => filter.value === libraryFilter.value)?.label ?? '全部',
)

const filteredComics = computed(() => {
  let comics = store.downloadedComics
  if (libraryFilter.value === 'reading')
    comics = comics.filter((comic) => !!store.readingState.progress[String(comic.id)])
  else if (libraryFilter.value === 'bookmarks')
    comics = comics.filter((comic) => store.bookmarkedComicIds.has(comic.id))
  else if (libraryFilter.value === 'imported') comics = comics.filter((comic) => comic.id < 0)

  comics = filterLibrary(comics, searchQuery.value)
  if (sortOrder.value === 'title')
    return [...comics].sort((a, b) => a.name.localeCompare(b.name, 'zh-CN', { numeric: true }))
  if (sortOrder.value === 'read') {
    return [...comics].sort(
      (a, b) =>
        (store.readingState.progress[String(b.id)]?.updatedAt ?? 0) -
        (store.readingState.progress[String(a.id)]?.updatedAt ?? 0),
    )
  }
  return comics
})

const currentPage = ref(1)
const pageCount = computed(() => Math.max(1, Math.ceil(filteredComics.value.length / PAGE_SIZE)))
const currentPageComics = computed(() => {
  const start = (currentPage.value - 1) * PAGE_SIZE
  return filteredComics.value.slice(start, start + PAGE_SIZE)
})
const allChecked = computed(
  () => currentPageComics.value.length > 0 && currentPageComics.value.every((comic) => checkedIds.value.has(comic.id)),
)
const selectionMode = computed(() => checkedIds.value.size > 0)

watchEffect(() => {
  if (currentPage.value > pageCount.value) currentPage.value = pageCount.value
})

watch([libraryFilter, sortOrder, searchQuery], () => {
  currentPage.value = 1
  checkedIds.value.clear()
})

watch(currentPage, () => checkedIds.value.clear())

function toggleSelectAll() {
  if (allChecked.value) {
    currentPageComics.value.forEach((comic) => checkedIds.value.delete(comic.id))
  } else {
    currentPageComics.value.forEach((comic) => checkedIds.value.add(comic.id))
  }
}

function toggleCheck(comic: Comic) {
  if (checkedIds.value.has(comic.id)) checkedIds.value.delete(comic.id)
  else checkedIds.value.add(comic.id)
}

function clearSelection() {
  checkedIds.value.clear()
}

useBackHandler(() => {
  if (!libraryActive || store.currentTabName !== 'downloaded' || store.downloadedSubTab !== 'library') {
    return false
  }
  if (filterSheetOpen.value) {
    filterSheetOpen.value = false
    return true
  }
  if (selectionMode.value) {
    clearSelection()
    return true
  }
  return false
}, 25)

watch(
  () => store.downloadedSubTab,
  (subTab) => {
    if (subTab !== 'library') {
      filterSheetOpen.value = false
      clearSelection()
    }
  },
)

async function importComics(directory = false) {
  if (importing.value) return
  const expectedRoot = store.authoritativeConfig?.downloadDir
  if (!expectedRoot) {
    message.error('书库目录尚未就绪')
    return
  }
  importing.value = true
  // Android 通过 SAF 选择文件/目录；应用只面向 Android，不再有桌面分支。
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

// 书库为空或被跳过了文件时，后端能给出具体原因（目录不存在/不可读/文件损坏）。
// 只显示「暂无漫画」时用户无从判断是没下载好、位置不对还是权限丢了。
const diagnosis = computed(() => store.libraryDiagnosis)
const dismissedDiagnosis = ref('')
const libraryProblem = computed(() => {
  const value = diagnosis.value
  if (store.libraryRefreshError && (value?.kind === 'Missing' || value?.kind === 'Unreadable')) return value.message
  return store.libraryRefreshError || store.libraryDiagnosisError
})

function libraryVisible() {
  return libraryActive && store.currentTabName === 'downloaded' && store.downloadedSubTab === 'library'
}

const partialWarning = computed(() => {
  const value = diagnosis.value
  if (value?.kind !== 'Partial' || value.message === dismissedDiagnosis.value) return null
  return value
})

let libraryActive = false
let refreshInFlight = false
let refreshQueued = false
let forceQueued = false
let refreshTimer: ReturnType<typeof setTimeout> | undefined

function dismissPartialWarning() {
  dismissedDiagnosis.value = diagnosis.value?.message ?? ''
}

async function performLibraryRefresh(manual = false) {
  refreshInFlight = true
  loading.value = true
  let succeeded = false
  try {
    const refreshed = await store.refreshDownloadedComics()
    if (refreshed) await store.refreshLibraryDiagnosis()
    succeeded = refreshed
  } catch (error) {
    if (manual) message.error(`刷新书库失败：${getErrorMessage(error)}`)
    else console.error('自动刷新书库失败', error)
    if (typeof error === 'object' && error !== null && 'kind' in error && error.kind === 'Storage') {
      await store.refreshLibraryDiagnosis()
    }
  } finally {
    refreshInFlight = false
    loading.value = false
    const queued = refreshQueued || (succeeded && store.downloadedComicsStale)
    const force = forceQueued
    refreshQueued = false
    forceQueued = false
    if (queued) requestLibraryRefresh({ force })
  }
}

function refreshLibrary() {
  requestLibraryRefresh({ force: true })
}

function retryLibraryProblem() {
  if (store.libraryRefreshError) refreshLibrary()
  else void store.refreshLibraryDiagnosis()
}

/** 页面所有扫描入口共用同一个可见性、防抖与在途补扫边界。 */
function requestLibraryRefresh({ force = false }: { force?: boolean } = {}) {
  if (!libraryVisible()) return
  forceQueued ||= force
  if (!force && store.downloadedComicsLoaded && !store.downloadedComicsStale) return
  if (refreshInFlight) {
    refreshQueued = true
    return
  }
  if (refreshTimer !== undefined) return
  refreshTimer = setTimeout(() => {
    refreshTimer = undefined
    if (!libraryVisible()) return
    const manual = forceQueued
    forceQueued = false
    if (!manual && store.downloadedComicsLoaded && !store.downloadedComicsStale) return
    void performLibraryRefresh(manual)
  }, manualDelay(force))
}

function manualDelay(force: boolean) {
  return force ? 0 : 120
}

onScopeDispose(() => {
  if (refreshTimer !== undefined) clearTimeout(refreshTimer)
})

onMounted(() => {
  libraryActive = true
  requestLibraryRefresh()
})
onActivated(() => {
  libraryActive = true
  requestLibraryRefresh()
})
onDeactivated(() => {
  libraryActive = false
  if (refreshTimer !== undefined) {
    clearTimeout(refreshTimer)
    refreshTimer = undefined
  }
  // 在途结果由 epoch 判定失效；重新进入可见页时再登记补扫。
  refreshQueued = false
  forceQueued = false
})

watch(
  () => [store.currentTabName, store.downloadedSubTab, store.downloadedLibraryEpoch] as const,
  () => requestLibraryRefresh(),
  { immediate: true },
)

async function grantStorageAndRetry() {
  const granted = await requestAllFilesAccessAndWait()
  if (!granted) message.warning('未获得「所有文件访问」权限，书库仍可能无法读取')
  refreshLibrary()
}

function openStorageSettings() {
  store.openSettings()
}

watch(
  () => store.authoritativeConfig?.downloadDir,
  (path, previous) => {
    if (path !== previous) {
      checkedIds.value.clear()
      store.invalidateDownloadedLibrary({ clear: true })
    }
  },
)

// 书库页在 KeepAlive 下常驻；所有可见性变化均由上述调度入口统一处理。

function deleteDownloadedComics() {
  if (checkedIds.value.size === 0) return
  confirmDeleteComics([...checkedComics.value])
}

// 单本（卡片菜单）与批量删除共用同一个确认框；删除文件默认关闭，勾选后才连本地文件一起删。
function confirmDeleteComics(selected: Comic[]) {
  const expectedRoot = store.authoritativeConfig?.downloadDir
  if (!expectedRoot) {
    message.warning('书库目录尚未就绪，请稍后重试')
    return
  }
  const expectedEpoch = store.downloadedLibraryResetEpoch
  const isSameLibrary = () =>
    store.authoritativeConfig?.downloadDir === expectedRoot && store.downloadedLibraryResetEpoch === expectedEpoch
  // 正在整理 CBZ 的漫画后端会拒绝删除：先提示并跳过，只处理其余项。
  const archiving = selected.filter((comic) => store.isArchiving(comic.id))
  const comics = selected.filter((comic) => !store.isArchiving(comic.id))
  if (archiving.length > 0) {
    message.warning(`《${archiving[0].name}》正在整理 CBZ，完成后再删除`)
  }
  if (comics.length === 0) {
    if (archiving.length === 0) message.warning('没有可删除的漫画，请重新选择')
    return
  }

  const deleteFiles = ref(false)
  void openDialogWithBack(dialog, {
    tone: 'error',
    title: `删除 ${comics.length} 本漫画`,
    content: () =>
      h('div', [
        h('p', '仅删除库存记录，阅读进度与书签会同步清理。'),
        h(
          NCheckbox,
          {
            checked: deleteFiles.value,
            'onUpdate:checked': (value: boolean) => {
              deleteFiles.value = value
            },
          },
          { default: () => '同时删除本地文件' },
        ),
        deleteFiles.value
          ? h('p', { style: 'color: var(--jm-danger); font-weight: 600; margin: 8px 0 0' }, '本地文件删除后无法恢复')
          : null,
      ]),
    positiveText: '删除',
    negativeText: '取消',
    onPositiveClick: async () => {
      // 返回键在异步删除执行期间只消费事件，不会伪装成取消。
      let failedCount = 0
      const failures: string[] = []
      for (const comic of comics) {
        try {
          if (!isSameLibrary()) throw new Error('书库目录已切换，请重新选择要删除的漫画')
          await libraryApi.removeComic(comic.id, deleteFiles.value, expectedRoot)
          if (isSameLibrary()) {
            store.markComicRemoved(comic.id, { deletedFiles: deleteFiles.value })
            if (store.activeReaderTarget?.comicId === comic.id) store.closeReader()
            store.forgetComicReadingState(comic.id)
          }
        } catch (error) {
          // 失败原因写入控制台日志，便于真机排查具体卡在哪一步
          console.error('删除漫画失败', comic.id, error)
          failures.push(`${comic.name}：${getErrorMessage(error)}`)
          failedCount += 1
        }
      }
      if (isSameLibrary()) {
        checkedIds.value.clear()
        store.invalidateDownloadedLibrary()
        requestLibraryRefresh({ force: true })
      }
      if (failedCount > 0) {
        message.warning(
          `${failedCount} 本未能删除：${failures.slice(0, 2).join('；')}${failures.length > 2 ? '…' : ''}`,
        )
      } else {
        message.success(deleteFiles.value ? `已删除 ${comics.length} 本及本地文件` : `已删除 ${comics.length} 本记录`)
      }
    },
  })
}

function openTransfers() {
  store.openTransfers()
}

const pendingCount = computed(() => {
  let count = 0
  for (const progress of store.progresses.values()) {
    if (progress.state !== 'Completed' && progress.state !== 'Cancelled') count++
  }
  return count
})
</script>

<template>
  <div v-if="store.config !== undefined" class="library-page">
    <!-- 分段控件：已入库 / 传输 -->
    <div class="library-segment-bar">
      <div class="segment" role="tablist" aria-label="书库视图">
        <button
          type="button"
          role="tab"
          class="segment-btn"
          :class="{ 'is-active': store.downloadedSubTab === 'library' }"
          :aria-selected="store.downloadedSubTab === 'library'"
          @click="store.downloadedSubTab = 'library'">
          已入库
          <span class="segment-count">{{ store.downloadedComics.length }}</span>
        </button>
        <button
          type="button"
          role="tab"
          class="segment-btn"
          :class="{ 'is-active': store.downloadedSubTab === 'transfers' }"
          :aria-selected="store.downloadedSubTab === 'transfers'"
          @click="store.downloadedSubTab = 'transfers'">
          传输
          <span v-if="pendingCount > 0" class="segment-badge">{{ pendingCount }}</span>
        </button>
      </div>
      <button
        v-if="store.downloadedSubTab === 'library'"
        type="button"
        class="jm-icon-btn"
        :disabled="loading"
        aria-label="刷新书库"
        title="刷新书库"
        @click="refreshLibrary">
        <JmIcon name="refresh" :size="19" :class="{ 'jm-spin': loading }" />
      </button>
    </div>

    <!-- 传输页 -->
    <div v-if="store.downloadedSubTab === 'transfers'" class="transfers-wrap">
      <ProgressesPane />
    </div>

    <template v-else>
      <!-- 正在下载提示条 -->
      <button v-if="store.activeDownloadCount > 0" type="button" class="live-strip" @click="openTransfers">
        <span class="live-dot" aria-hidden="true"></span>
        <span class="live-copy">
          正在下载
          <strong>{{ store.activeDownloadCount }}</strong>
          个章节
          <em v-if="store.downloadSpeed">{{ store.downloadSpeed }}</em>
        </span>
        <span class="live-more">
          <span>查看</span>
          <JmIcon name="chevron-right" :size="14" aria-hidden="true" />
        </span>
      </button>

      <div v-if="libraryProblem && currentPageComics.length > 0" class="inline-warning" role="status">
        <JmIcon name="alert-circle" :size="17" variant="duotone" aria-hidden="true" />
        <div>{{ libraryProblem }}</div>
        <button type="button" class="jm-btn" :disabled="loading" @click="retryLibraryProblem">重试</button>
      </div>

      <div v-if="partialWarning" class="inline-warning" role="status">
        <JmIcon name="alert-circle" :size="17" variant="duotone" aria-hidden="true" />
        <div>
          <strong>{{ partialWarning.message }}</strong>
          <ul v-if="partialWarning.skipped.length">
            <li v-for="item in partialWarning.skipped" :key="item">{{ item }}</li>
          </ul>
        </div>
        <button type="button" class="warning-close" aria-label="关闭提示" @click="dismissPartialWarning">
          <JmIcon name="close" :size="15" />
        </button>
      </div>

      <!-- 搜索 + 筛选 -->
      <div class="library-tools">
        <div class="search-box">
          <JmIcon name="search" :size="16" class="search-lead-icon" aria-hidden="true" />
          <input
            v-model="searchQuery"
            class="search-input"
            type="search"
            placeholder="搜索书名、作者或 JM 号"
            aria-label="搜索书库" />
          <button v-if="searchQuery" type="button" class="search-clear" aria-label="清空搜索" @click="searchQuery = ''">
            <JmIcon name="close" :size="14" />
          </button>
        </div>
        <button
          type="button"
          class="filter-trigger"
          :class="{ 'is-active': libraryFilter !== 'all' }"
          :aria-expanded="filterSheetOpen"
          aria-label="筛选与排序"
          @click="filterSheetOpen = !filterSheetOpen">
          <JmIcon name="filter" :size="16" />
          <span>{{ activeFilterLabel }}</span>
        </button>
        <button
          type="button"
          class="jm-icon-btn add-btn"
          aria-label="导入漫画"
          title="导入漫画"
          :disabled="importing"
          @click="importComics(false)">
          <JmIcon name="plus" :size="19" />
        </button>
        <button
          type="button"
          class="jm-icon-btn add-btn"
          aria-label="导入文件夹"
          title="导入文件夹"
          :disabled="importing"
          @click="importComics(true)">
          <JmIcon name="folder-open" :size="19" aria-hidden="true" />
        </button>
      </div>

      <!-- 筛选与排序抽屉 -->
      <div v-if="filterSheetOpen" class="filter-sheet">
        <div class="filter-group">
          <span class="filter-label">筛选</span>
          <div class="filter-chips">
            <button
              v-for="filter in filters"
              :key="filter.value"
              type="button"
              class="filter-chip"
              :class="{ 'is-active': libraryFilter === filter.value }"
              @click="libraryFilter = filter.value">
              {{ filter.label }}
              <span class="chip-count">{{ filter.count }}</span>
            </button>
          </div>
        </div>
        <div class="filter-group">
          <span class="filter-label">排序</span>
          <div class="filter-chips">
            <button
              v-for="option in sortOptions"
              :key="option.value"
              type="button"
              class="filter-chip"
              :class="{ 'is-active': sortOrder === option.value }"
              @click="sortOrder = option.value">
              {{ option.label }}
            </button>
          </div>
        </div>
      </div>

      <!-- 选择模式工具条：移动端大拇指热区，极简批量删除 -->
      <div v-if="selectionMode" class="selection-bar">
        <button type="button" class="sel-btn" @click="clearSelection">
          <JmIcon name="close" :size="16" />
          退出
        </button>
        <span class="sel-count">已选 {{ checkedIds.size }} 本</span>
        <button
          type="button"
          class="sel-icon"
          :aria-label="allChecked ? '取消全选' : '全选'"
          :title="allChecked ? '取消全选' : '全选'"
          @click="toggleSelectAll">
          {{ allChecked ? '取消全选' : '全选' }}
        </button>
        <button type="button" class="sel-icon is-danger" title="删除所选漫画" @click="deleteDownloadedComics">
          <JmIcon name="trash" :size="17" />
          删除 ({{ checkedIds.size }})
        </button>
      </div>

      <div class="jm-scroll library-scroll">
        <!-- 空状态（带诊断） -->
        <div v-if="loading && currentPageComics.length === 0" class="library-grid">
          <div v-for="n in 6" :key="n" class="skeleton-card">
            <div class="jm-skeleton skeleton-cover"></div>
            <div class="jm-skeleton skeleton-line"></div>
            <div class="jm-skeleton skeleton-line short"></div>
          </div>
        </div>

        <div v-else-if="currentPageComics.length === 0" class="jm-empty">
          <div class="jm-empty-icon is-muted">
            <JmIcon name="archive" :size="28" variant="duotone" />
          </div>
          <strong v-if="store.libraryRefreshError && !store.downloadedComicsLoaded">暂时无法读取书库</strong>
          <strong v-else-if="searchQuery.trim()">没有匹配「{{ searchQuery.trim() }}」的漫画</strong>
          <strong v-else-if="libraryFilter !== 'all'">这个筛选下还没有漫画</strong>
          <strong v-else>书库还是空的</strong>
          <p v-if="libraryProblem">{{ libraryProblem }}</p>
          <p v-else-if="searchQuery.trim()">试试更短的关键词，或清空搜索框。</p>
          <template v-else-if="diagnosis">
            <p>{{ diagnosis.message }}</p>
            <ul v-if="diagnosis.skipped.length" class="diagnosis-list">
              <li v-for="item in diagnosis.skipped" :key="item">{{ item }}</li>
            </ul>
          </template>
          <p v-else>从「发现」下载漫画，或导入本地的 CBZ 文件。</p>
          <div class="jm-empty-actions">
            <template v-if="libraryProblem">
              <button
                v-if="store.libraryRefreshError && isAndroid && !hasAllFilesAccess()"
                type="button"
                class="jm-btn is-primary"
                @click="grantStorageAndRetry">
                授予存储权限
              </button>
              <button type="button" class="jm-btn" :disabled="loading" @click="retryLibraryProblem">重试</button>
              <button v-if="store.libraryRefreshError" type="button" class="jm-btn" @click="openStorageSettings">
                更改位置
              </button>
            </template>
            <template v-else-if="diagnosis && !searchQuery.trim() && libraryFilter === 'all'">
              <button
                v-if="isAndroid && !hasAllFilesAccess()"
                type="button"
                class="jm-btn is-primary"
                @click="grantStorageAndRetry">
                授予存储权限
              </button>
              <button type="button" class="jm-btn" :disabled="loading" @click="refreshLibrary">重新扫描</button>
              <button type="button" class="jm-btn" @click="openStorageSettings">更改位置</button>
            </template>
            <template v-else>
              <button type="button" class="jm-btn is-primary" :disabled="importing" @click="importComics(false)">
                <JmIcon name="image" :size="17" />
                导入 CBZ
              </button>
              <button type="button" class="jm-btn" :disabled="importing" @click="importComics(true)">导入文件夹</button>
            </template>
          </div>
        </div>

        <!-- 封面墙 -->
        <div v-else class="library-grid">
          <DownloadedComicCard
            v-for="comic in currentPageComics"
            :key="comic.id"
            :comic="comic"
            :library-root="store.downloadedLibraryRoot"
            :checked="checkedIds.has(comic.id)"
            :selection-mode="selectionMode"
            @toggle-check="toggleCheck"
            @long-press="toggleCheck"
            @delete="confirmDeleteComics([$event])" />
        </div>

        <nav v-if="pageCount > 1" class="jm-pager" aria-label="书库分页">
          <button
            type="button"
            class="jm-pager-btn"
            :disabled="currentPage <= 1"
            aria-label="上一页"
            @click="currentPage--">
            <JmIcon name="arrow-left" :size="17" />
          </button>
          <span class="jm-pager-info">{{ currentPage }} / {{ pageCount }}</span>
          <button
            type="button"
            class="jm-pager-btn"
            :disabled="currentPage >= pageCount"
            aria-label="下一页"
            @click="currentPage++">
            <JmIcon name="arrow-right" :size="17" />
          </button>
        </nav>
      </div>
    </template>
  </div>
</template>

<style scoped>
.library-page {
  display: flex;
  height: 100%;
  min-height: 0;
  flex-direction: column;
  background: var(--jm-surface);
}

/* 顶部视图切换 */
.library-segment-bar {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 10px var(--jm-gutter) 8px;
  background: var(--jm-surface);
}

.segment {
  display: flex;
  gap: 3px;
  padding: 3px;
  border-radius: var(--jm-r-md);
  background: var(--jm-sunken);
}

.segment-btn {
  display: inline-flex;
  height: 36px;
  align-items: center;
  gap: 6px;
  padding: 0 15px;
  color: var(--jm-text-2);
  border: 0;
  border-radius: var(--jm-r-sm);
  background: transparent;
  font-size: 13.5px;
  font-weight: 600;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    box-shadow var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.segment-btn:active {
  transform: scale(0.97);
}

.segment-btn.is-active {
  color: var(--jm-brand);
  background: var(--jm-surface);
  box-shadow: var(--jm-shadow-1);
}

.segment-count {
  color: var(--jm-text-3);
  font-size: var(--jm-fs-2xs);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.segment-btn.is-active .segment-count {
  color: var(--jm-brand);
}

.segment-badge {
  display: inline-flex;
  min-width: 17px;
  height: 17px;
  align-items: center;
  justify-content: center;
  padding: 0 4px;
  color: #fff;
  border-radius: var(--jm-r-pill);
  background: var(--jm-accent);
  font-size: 10px;
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.transfers-wrap {
  min-height: 0;
  flex: 1;
  overflow: hidden;
}

/* 下载中提示条 */
.live-strip {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  gap: 8px;
  margin: 0 var(--jm-gutter) 8px;
  padding: 10px 13px;
  text-align: left;
  border: 1px solid var(--jm-accent-border);
  border-radius: var(--jm-r-md);
  background: linear-gradient(100deg, var(--jm-accent-soft), var(--jm-brand-soft));
  cursor: pointer;
  transition: transform var(--jm-dur-fast) var(--jm-ease-out);
}

.live-strip:active {
  transform: scale(0.99);
}

.live-dot {
  width: 7px;
  height: 7px;
  flex: 0 0 auto;
  border-radius: 50%;
  background: var(--jm-accent);
  animation: live-pulse 1.6s ease-in-out infinite;
}

@keyframes live-pulse {
  0%,
  100% {
    opacity: 1;
    transform: scale(1);
  }
  50% {
    opacity: 0.5;
    transform: scale(0.8);
  }
}

.live-copy {
  display: flex;
  min-width: 0;
  flex: 1;
  align-items: baseline;
  gap: 4px;
  color: var(--jm-text-2);
  font-size: var(--jm-fs-sm);
}

.live-copy strong {
  color: var(--jm-accent);
  font-variant-numeric: tabular-nums;
}

.live-copy em {
  overflow: hidden;
  color: var(--jm-text-3);
  font-family: var(--jm-font-mono);
  font-size: var(--jm-fs-2xs);
  font-style: normal;
  font-variant-numeric: tabular-nums;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.live-more {
  display: inline-flex;
  flex: 0 0 auto;
  align-items: center;
  gap: 2px;
  color: var(--jm-accent-deep);
  font-size: var(--jm-fs-sm);
  font-weight: 700;
}

/* 诊断提示 */
.inline-warning {
  display: flex;
  flex: 0 0 auto;
  align-items: flex-start;
  gap: 8px;
  margin: 0 var(--jm-gutter) 8px;
  padding: 10px 12px;
  color: var(--jm-warning);
  border: 1px solid var(--jm-warning-border);
  border-radius: var(--jm-r-md);
  background: var(--jm-warning-soft);
  font-size: var(--jm-fs-sm);
}

.inline-warning > div {
  min-width: 0;
  flex: 1;
}

.inline-warning strong {
  color: var(--jm-text);
  font-weight: 600;
}

.inline-warning ul {
  margin: 6px 0 0;
  padding-left: 16px;
  color: var(--jm-text-2);
  font-size: var(--jm-fs-xs);
  line-height: 1.5;
}

.warning-close {
  display: grid;
  width: 30px;
  height: 30px;
  flex: 0 0 auto;
  padding: 0;
  color: var(--jm-text-3);
  border: 0;
  border-radius: var(--jm-r-pill);
  background: transparent;
  place-items: center;
  cursor: pointer;
}

/* 搜索 / 筛选 */
.library-tools {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  gap: 7px;
  padding: 0 var(--jm-gutter) 10px;
  border-bottom: 1px solid var(--jm-line);
}

.search-box {
  display: flex;
  height: 40px;
  min-width: 0;
  flex: 1;
  align-items: center;
  gap: 7px;
  padding: 0 10px 0 12px;
  border: 1px solid transparent;
  border-radius: var(--jm-r-md);
  background: var(--jm-sunken);
  transition:
    border-color var(--jm-dur-base) var(--jm-ease-out),
    background-color var(--jm-dur-base) var(--jm-ease-out),
    box-shadow var(--jm-dur-base) var(--jm-ease-out);
}

.search-lead-icon {
  flex: 0 0 auto;
  color: var(--jm-text-3);
  transition: color var(--jm-dur-fast) var(--jm-ease-out);
}

.search-box:focus-within {
  border-color: var(--jm-brand);
  background: var(--jm-surface);
  box-shadow: 0 0 0 3px var(--jm-brand-tint);
}

.search-box:focus-within .search-lead-icon {
  color: var(--jm-brand);
}

.search-input {
  min-width: 0;
  flex: 1;
  height: 100%;
  padding: 0;
  color: var(--jm-text);
  border: 0;
  outline: none;
  background: transparent;
  font-size: var(--jm-fs-body);
}

.search-input::placeholder {
  color: var(--jm-text-3);
}

.search-input::-webkit-search-cancel-button {
  display: none;
}

.search-clear {
  display: grid;
  width: 26px;
  height: 26px;
  flex: 0 0 auto;
  padding: 0;
  color: var(--jm-text-2);
  border: 0;
  border-radius: var(--jm-r-pill);
  background: rgba(23, 24, 28, 0.06);
  place-items: center;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.search-clear:active {
  transform: scale(0.9);
}

.filter-trigger {
  display: inline-flex;
  height: 40px;
  flex: 0 0 auto;
  align-items: center;
  gap: 5px;
  padding: 0 12px;
  color: var(--jm-text-2);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-md);
  background: var(--jm-surface);
  font-size: var(--jm-fs-sm);
  font-weight: 600;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.filter-trigger:active {
  transform: scale(0.96);
}

.filter-trigger.is-active {
  color: var(--jm-brand);
  border-color: var(--jm-brand-border);
  background: var(--jm-brand-soft);
}

.add-btn {
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-md);
}

.filter-sheet {
  display: flex;
  flex: 0 0 auto;
  flex-direction: column;
  gap: 12px;
  padding: 12px var(--jm-gutter);
  border-bottom: 1px solid var(--jm-line);
  background: var(--jm-surface);
  animation: filter-drop-in 180ms var(--jm-ease-out);
}

@keyframes filter-drop-in {
  from {
    opacity: 0;
    transform: translateY(-6px);
  }
}

.filter-group {
  display: flex;
  flex-direction: column;
  gap: 7px;
}

.filter-label {
  color: var(--jm-text-3);
  font-size: var(--jm-fs-2xs);
  font-weight: 700;
  letter-spacing: 0.04em;
}

.filter-chips {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.filter-chip {
  display: inline-flex;
  height: 32px;
  align-items: center;
  gap: 5px;
  padding: 0 12px;
  color: var(--jm-text-2);
  border: 1px solid transparent;
  border-radius: var(--jm-r-pill);
  background: var(--jm-sunken);
  font-size: var(--jm-fs-sm);
  font-weight: 600;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.filter-chip:active {
  transform: scale(0.96);
}

.filter-chip.is-active {
  color: var(--jm-brand);
  border-color: var(--jm-brand-border);
  background: var(--jm-brand-soft);
}

.chip-count {
  color: var(--jm-text-4);
  font-size: var(--jm-fs-2xs);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.filter-chip.is-active .chip-count {
  color: var(--jm-brand-text-deep);
}

/* 选择模式 */
.selection-bar {
  display: flex;
  flex: 0 0 auto;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  padding: 8px var(--jm-gutter);
  border-bottom: 1px solid var(--jm-line);
  background: var(--jm-surface);
  animation: filter-drop-in 160ms var(--jm-ease-out);
}

.sel-btn,
.sel-icon {
  display: inline-flex;
  height: 34px;
  flex: 0 0 auto;
  align-items: center;
  gap: 4px;
  padding: 0 12px;
  color: var(--jm-text-2);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-pill);
  background: var(--jm-surface);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
  cursor: pointer;
  transition:
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.sel-btn:active,
.sel-icon:active:not(:disabled) {
  transform: scale(0.96);
}

.sel-count {
  flex: 0 0 auto;
  padding: 0 4px;
  color: var(--jm-brand);
  font-size: var(--jm-fs-xs);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.sel-icon.is-danger {
  color: var(--jm-danger);
  border-color: var(--jm-danger-border);
  background: var(--jm-danger-soft);
}

.sel-icon:disabled {
  opacity: 0.5;
  cursor: wait;
}

/* 封面墙 */
.library-scroll {
  background: var(--jm-bg);
  padding-bottom: 24px;
}

.library-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(104px, 1fr));
  gap: 16px 10px;
  padding: 14px var(--jm-gutter) 8px;
}

@media (min-width: 720px) {
  .library-grid {
    grid-template-columns: repeat(auto-fill, minmax(124px, 1fr));
    gap: 20px 14px;
  }
}

.diagnosis-list {
  margin: 8px 0 0;
  padding: 0 0 0 16px;
  text-align: left;
  color: var(--jm-text-2);
  font-size: var(--jm-fs-xs);
  line-height: 1.55;
  word-break: break-all;
}
</style>
