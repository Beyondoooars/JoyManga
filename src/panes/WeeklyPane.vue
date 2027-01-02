<script setup lang="ts">
import { computed, onActivated, onDeactivated, onMounted, onUnmounted, ref, watch } from 'vue'
import { commands, type GetWeeklyInfoRespData } from '../bindings.ts'
import { useMessage } from '../ui/index.ts'
import ComicCard from '../components/ComicCard.vue'
import { useStore } from '../store.ts'
import JmIcon from '../components/JmIcon.vue'
import { getErrorMessage } from '../utils/errors.ts'

const store = useStore()
const message = useMessage()

const weeklyInfo = ref<GetWeeklyInfoRespData>()
const selectedIssueId = ref('')
const selectedTypeId = ref('')
const loading = ref(false)
const infoLoading = ref(true)
const infoUnavailable = ref(false)
const loadError = ref<string | null>(null)
const weeklyResultLibraryEpoch = ref(store.downloadedLibraryResetEpoch)
let initialized = false
let isMounted = false
let paneActive = true
let epochStaleWhileInactive = false
let requestGeneration = 0
let activeRequestKey = ''

const issueOptions = computed(() =>
  (weeklyInfo.value?.categories ?? []).flatMap(({ id, time, title }) =>
    id ? [{ label: time || title || id, value: id }] : [],
  ),
)
const typeOptions = computed(() =>
  (weeklyInfo.value?.type ?? []).flatMap(({ id, title }) => (id ? [{ label: title || id, value: id }] : [])),
)
const activeIssueLabel = computed(() => issueOptions.value.find(({ value }) => value === selectedIssueId.value)?.label)
const activeTypeLabel = computed(() => typeOptions.value.find(({ value }) => value === selectedTypeId.value)?.label)

async function initWeeklyInfo() {
  infoLoading.value = true
  infoUnavailable.value = false
  let result: Awaited<ReturnType<typeof commands.getWeeklyInfo>>
  try {
    result = await commands.getWeeklyInfo()
  } catch (error) {
    // IPC 被拒绝（后端异常、窗口销毁）时也要结束加载态，不能一直转圈
    if (!isMounted) return
    console.error(error)
    if (paneActive && !store.activeReaderTarget) {
      message.error(`获取每周必看失败：${getErrorMessage(error)}`)
    }
    infoLoading.value = false
    infoUnavailable.value = true
    return
  }
  if (!isMounted) return
  if (result.status === 'error') {
    console.error(result.error)
    if (paneActive && !store.activeReaderTarget) {
      message.error(`${result.error.err_title}：${result.error.err_message}`)
    }
    infoLoading.value = false
    infoUnavailable.value = true
    return
  }

  weeklyInfo.value = result.data
  infoLoading.value = false

  const firstIssue = issueOptions.value[0]
  const defaultType = typeOptions.value.find(({ value }) => value === 'manga') ?? typeOptions.value[0]
  if (!firstIssue || !defaultType) {
    if (paneActive && !store.activeReaderTarget) {
      message.warning('每周必看暂时没有可用期数或分类')
    }
    infoUnavailable.value = true
    return
  }

  selectedIssueId.value = firstIssue.value
  selectedTypeId.value = defaultType.value
  initialized = true
}

onMounted(() => {
  isMounted = true
  paneActive = true
  void initWeeklyInfo()
})

onActivated(() => {
  paneActive = true
  if (epochStaleWhileInactive) {
    epochStaleWhileInactive = false
    if (initialized) void getWeekly()
  }
})

onDeactivated(() => {
  paneActive = false
})

onUnmounted(() => {
  isMounted = false
  requestGeneration++
})

watch([selectedIssueId, selectedTypeId], () => {
  if (!initialized) return
  store.getWeeklyResult = undefined
  loadError.value = null
  void getWeekly()
})

watch(
  () => store.sessionEpoch,
  () => {
    requestGeneration++
    loading.value = false
    activeRequestKey = ''
    if (!paneActive) {
      if (initialized) epochStaleWhileInactive = true
      return
    }
    if (initialized) void getWeekly()
  },
)

async function getWeekly() {
  const issueId = selectedIssueId.value
  const typeId = selectedTypeId.value
  if (!isMounted || !issueId || !typeId) return
  const requestKey = `${issueId}:${typeId}`
  if (loading.value && activeRequestKey === requestKey) return
  activeRequestKey = requestKey
  const generation = ++requestGeneration
  const epoch = store.sessionEpoch
  const observedRevision = store.favoriteRevision
  const libraryResetEpoch = store.downloadedLibraryResetEpoch
  const isCurrentRequest = () =>
    isMounted &&
    generation === requestGeneration &&
    epoch === store.sessionEpoch &&
    issueId === selectedIssueId.value &&
    typeId === selectedTypeId.value

  loading.value = true
  loadError.value = null
  try {
    const result = await commands.getWeekly(issueId, typeId)
    if (!isCurrentRequest()) return
    if (result.status === 'error') {
      console.error(result.error)
      loadError.value = `${result.error.err_title}：${result.error.err_message}`
      if (paneActive && !store.activeReaderTarget) {
        message.error(`${result.error.err_title}：${result.error.err_message}`)
      }
      return
    }

    store.getWeeklyResult = result.data
    store.weeklyResultEpoch = epoch
    weeklyResultLibraryEpoch.value = libraryResetEpoch
    for (const comic of result.data.list) {
      if (comic.id === undefined) continue
      store.recordFavorite(comic.id, comic.is_favorite === true, epoch, observedRevision)
    }
  } catch (error) {
    if (!isCurrentRequest()) return
    console.error(error)
    loadError.value = getErrorMessage(error)
    if (paneActive && !store.activeReaderTarget) {
      message.error(`获取每周必看失败：${loadError.value}`)
    }
  } finally {
    // 无论成功、失败还是被拒绝，都要结束本次请求的加载态
    if (isCurrentRequest()) loading.value = false
  }
}
</script>

<template>
  <section class="weekly" aria-label="每周必看">
    <!-- 加载中 -->
    <div v-if="infoLoading" class="weekly-shell">
      <div class="cover-grid">
        <div v-for="n in 6" :key="n" class="skeleton-card">
          <div class="jm-skeleton skeleton-cover"></div>
          <div class="jm-skeleton skeleton-line"></div>
          <div class="jm-skeleton skeleton-line short"></div>
        </div>
      </div>
    </div>

    <!-- 不可用 -->
    <div v-else-if="infoUnavailable" class="jm-empty">
      <div class="jm-empty-icon is-muted"><JmIcon name="compass" :size="28" variant="duotone" /></div>
      <strong>暂无榜单</strong>
      <div class="jm-empty-actions">
        <button type="button" class="jm-btn" @click="initWeeklyInfo">重新加载</button>
      </div>
    </div>

    <div v-else-if="weeklyInfo !== undefined" class="weekly-shell">
      <header class="weekly-head">
        <div class="weekly-filters">
          <JmPopselect
            v-model:value="selectedIssueId"
            :options="issueOptions"
            trigger="click"
            size="small"
            scrollable
            title="选择榜单期数">
            <button type="button" class="issue-select" aria-label="选择榜单期数">
              <span>{{ activeIssueLabel || '期数' }}</span>
              <JmIcon name="chevron-down" :size="13" aria-hidden="true" />
            </button>
          </JmPopselect>
          <JmPopselect
            v-model:value="selectedTypeId"
            :options="typeOptions"
            trigger="click"
            size="small"
            scrollable
            title="选择榜单分类">
            <button type="button" class="issue-select" aria-label="选择榜单分类">
              <span>{{ activeTypeLabel || '分类' }}</span>
              <JmIcon name="chevron-down" :size="13" aria-hidden="true" />
            </button>
          </JmPopselect>
        </div>
        <button
          type="button"
          class="jm-icon-btn"
          :disabled="loading"
          aria-label="刷新榜单"
          title="刷新榜单"
          @click="getWeekly">
          <JmIcon name="refresh" :size="18" :class="{ 'jm-spin': loading }" />
        </button>
      </header>

      <div v-if="loading && store.getWeeklyResult === undefined" class="cover-grid">
        <div v-for="n in 6" :key="n" class="skeleton-card">
          <div class="jm-skeleton skeleton-cover"></div>
          <div class="jm-skeleton skeleton-line"></div>
          <div class="jm-skeleton skeleton-line short"></div>
        </div>
      </div>

      <div v-else-if="loadError && store.getWeeklyResult === undefined" class="jm-empty">
        <div class="jm-empty-icon is-muted"><JmIcon name="alert-circle" :size="28" variant="duotone" /></div>
        <strong>获取榜单失败</strong>
        <p>{{ loadError }}</p>
        <div class="jm-empty-actions">
          <button type="button" class="jm-btn is-primary" @click="getWeekly">重新加载</button>
        </div>
      </div>

      <div v-else-if="store.getWeeklyResult" class="weekly-body" :aria-busy="loading">
        <div v-if="store.getWeeklyResult.list.length === 0" class="jm-empty">
          <div class="jm-empty-icon is-muted"><JmIcon name="inbox" :size="28" variant="duotone" /></div>
          <strong>该期该分类暂无内容</strong>
        </div>
        <div v-else class="cover-grid">
          <ComicCard
            v-for="comic in store.getWeeklyResult.list"
            :key="comic.id"
            :comic-id="comic.id ?? 0"
            :comic-favorite="comic.is_favorite ?? false"
            :favorite-epoch="store.weeklyResultEpoch"
            :comic-title="comic.name ?? ''"
            :comic-author="comic.author ?? ''"
            :comic-category="comic.category ?? { id: null, title: null }"
            :comic-category-sub="comic.category_sub ?? { id: null, title: null }"
            :comic-downloaded="comic.is_downloaded ?? null"
            :downloaded-epoch="weeklyResultLibraryEpoch" />
        </div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.weekly {
  flex: 0 0 auto;
  background: var(--jm-surface);
}

.weekly-shell {
  display: flex;
  flex-direction: column;
}

.weekly-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 4px var(--jm-gutter) 8px;
}

.weekly-filters {
  display: flex;
  min-width: 0;
  align-items: center;
  gap: 7px;
}

/* 期数选择：小框点开后弹层可上下滑动 */
.issue-select {
  display: inline-flex;
  height: 32px;
  max-width: 100%;
  align-items: center;
  align-self: center;
  gap: 4px;
  padding: 0 10px 0 11px;
  color: var(--jm-text-2);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-pill);
  background: var(--jm-surface);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.issue-select:hover:not(:disabled) {
  color: var(--jm-brand);
  border-color: var(--jm-brand-border);
  background: var(--jm-brand-soft);
}

.issue-select:active:not(:disabled) {
  transform: scale(0.96);
}

.issue-select:disabled {
  opacity: 0.6;
  cursor: default;
}

.issue-select span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.weekly-body {
  display: flex;
  flex-direction: column;
}

.cover-grid {
  padding: 4px var(--jm-gutter) 12px;
}
</style>
