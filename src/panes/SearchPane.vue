<script setup lang="ts">
import { computed, onActivated, onDeactivated, ref, watch } from 'vue'
import { commands, type ComicInSearch, type SearchResultVariant, type SearchSort } from '../bindings.ts'
import { useMessage } from '../ui/index.ts'
import ComicCard from '../components/ComicCard.vue'
import WeeklyPane from './WeeklyPane.vue'
import JmIcon from '../components/JmIcon.vue'
import ThemeToggleButton from '../components/ThemeToggleButton.vue'
import { useStore } from '../store.ts'
import { useLayoutTier } from '../composables/useLayoutTier.ts'
import { useBackHandler } from '../composables/useAndroidBack.ts'
import { getErrorMessage } from '../utils/errors.ts'
import {
  SearchSession,
  SEARCH_PAGE_SIZE,
  type DualSearchRequest,
  type DualSearchResponse,
  type SearchVariantPage,
} from '../utils/searchSession.ts'
import { LANGUAGE_FILTER_LABELS, type SearchFilter } from '../utils/searchLanguage.ts'
import type { SearchContentTag } from '../utils/searchTags.ts'

const store = useStore()
const message = useMessage()
const { isPhone } = useLayoutTier()

type DiscoverView = 'weekly' | 'search'
type LanguageFilter = Exclude<SearchFilter, 'fullColor'>
// 发现页默认展示每周必看；搜索时临时切到结果，清空搜索后回到榜单
const view = ref<DiscoverView>('weekly')

const sortOptions: Array<{ label: string; value: SearchSort }> = [
  { label: '最新', value: 'Latest' },
  { label: '点击', value: 'View' },
  { label: '页数', value: 'Picture' },
  { label: '喜欢', value: 'Like' },
]

const VALID_SEARCH_LANGUAGES = new Set<LanguageFilter>(['all', 'zh', 'ja', 'en', 'ko'])
function preferredSearchSort(): SearchSort {
  return store.config?.defaultSearchSort ?? 'Latest'
}
function preferredSearchLanguage(): LanguageFilter {
  const raw = store.config?.defaultSearchLanguage as LanguageFilter | undefined
  return raw && VALID_SEARCH_LANGUAGES.has(raw) ? raw : 'all'
}

const searchInput = ref<string>(store.searchResult?.searchQuery ?? '')
const searching = ref(false)
const sortSelected = ref<SearchSort>(preferredSearchSort())
const searchPage = ref<number>(1)
const committedKeyword = ref(store.searchResult?.searchQuery ?? '')
const committedSort = ref<SearchSort>(preferredSearchSort())
const languageFilter = ref<LanguageFilter>(preferredSearchLanguage())
const contentTag = ref<SearchContentTag | null>(null)
// SearchSession 是普通对象（不依赖 Vue 响应式），每次取页/筛选后递增版本号触发重算
const sessionRevision = ref(0)
const sessionLibraryResetEpoch = ref(store.downloadedLibraryResetEpoch)
let activeSession: SearchSession | null = null
let searchGeneration = 0

watch(
  () => [store.config?.defaultSearchSort, store.config?.defaultSearchLanguage] as const,
  () => {
    if (activeSession === null && committedKeyword.value === '') {
      const nextSort = preferredSearchSort()
      sortSelected.value = nextSort
      committedSort.value = nextSort
      languageFilter.value = preferredSearchLanguage()
    }
  },
)

const languageFilters: Array<{ label: string; value: LanguageFilter }> = [
  { label: '全部', value: 'all' },
  { label: '中文', value: 'zh' },
  { label: '日文', value: 'ja' },
  { label: '英文', value: 'en' },
  { label: '韩文', value: 'ko' },
]

// SearchSession 是普通对象：computed 通过读取版本号来建立依赖，会话更新后由 bump 触发重算
function sessionVersion(): number {
  return sessionRevision.value
}

const currentSession = computed(() => {
  sessionVersion()
  return activeSession
})
const pageItems = computed<ComicInSearch[]>(() => {
  sessionVersion()
  return activeSession?.pageItems(searchPage.value) ?? []
})
const visibleCount = computed(() => {
  sessionVersion()
  return activeSession?.visibleCount ?? 0
})
const hasNextPage = computed(() => {
  sessionVersion()
  return activeSession?.hasMoreAfter(searchPage.value) ?? false
})
const isExhausted = computed(() => {
  sessionVersion()
  return activeSession?.exhausted ?? false
})
const fatalError = computed(() => {
  sessionVersion()
  return activeSession?.fatalError ?? null
})
const resultWarnings = computed(() => {
  sessionVersion()
  return activeSession?.warningsList ?? []
})
const exactTotal = computed(() => {
  sessionVersion()
  return activeSession?.exactTotal ?? null
})
const pageCount = computed(() => Math.max(1, Math.ceil(visibleCount.value / SEARCH_PAGE_SIZE)))
const isFiltering = computed(() => languageFilter.value !== 'all' || contentTag.value !== null)
const filterLabel = computed(() =>
  [languageFilter.value === 'all' ? null : LANGUAGE_FILTER_LABELS[languageFilter.value], contentTag.value?.label]
    .filter(Boolean)
    .join(' · '),
)
const contentTagOptions = computed(() => {
  sessionVersion()
  const options = activeSession?.contentTags ?? []
  const selected = contentTag.value
  return selected && !options.some(({ id }) => id === selected.id) ? [selected, ...options] : options
})
const resultSummary = computed(() => {
  if (activeSession === null) return ''
  if (isFiltering.value) return `${visibleCount.value} 部`
  if (exactTotal.value !== null) return `${exactTotal.value} 部`
  return isExhausted.value ? `${visibleCount.value} 部` : `${visibleCount.value}+ 部`
})

const SEARCH_HISTORY_KEY = 'joymanga_search_history'
const searchHistory = ref<string[]>([])
const historyOpen = ref(false)
const historyCollapsed = ref(false)

function loadHistory() {
  try {
    const raw = localStorage.getItem(SEARCH_HISTORY_KEY)
    if (raw) {
      const parsed: unknown = JSON.parse(raw)
      // 存储被写坏（非数组/含非字符串）时丢弃脏数据，避免后续渲染与保存直接抛错
      searchHistory.value = Array.isArray(parsed)
        ? parsed.filter((item): item is string => typeof item === 'string')
        : []
    }
  } catch (e) {
    console.error('加载搜索历史失败', e)
  }
}

function saveHistory(keyword: string) {
  const filtered = searchHistory.value.filter((k) => k !== keyword)
  filtered.unshift(keyword)
  if (filtered.length > 12) {
    filtered.length = 12
  }
  searchHistory.value = filtered
  try {
    localStorage.setItem(SEARCH_HISTORY_KEY, JSON.stringify(filtered))
  } catch (e) {
    console.error('保存搜索历史失败', e)
  }
}

function removeHistoryItem(keyword: string) {
  // 列表展示的是过滤后的匹配项，下标与完整历史不对应，必须按值删除
  searchHistory.value = searchHistory.value.filter((item) => item !== keyword)
  try {
    localStorage.setItem(SEARCH_HISTORY_KEY, JSON.stringify(searchHistory.value))
  } catch (e) {
    console.error('更新搜索历史失败', e)
  }
}

function clearHistory() {
  searchHistory.value = []
  try {
    localStorage.removeItem(SEARCH_HISTORY_KEY)
  } catch (e) {
    console.error('清空搜索历史失败', e)
  }
}

function handleHistoryClick(kw: string) {
  searchInput.value = kw
  historyOpen.value = false
  void startSearch(kw, sortSelected.value)
}

const matchingHistory = computed(() => {
  const kw = searchInput.value.trim().toLowerCase()
  if (!kw) return searchHistory.value
  return searchHistory.value.filter((h) => h.toLowerCase().includes(kw))
})

loadHistory()

watch(
  () => store.pendingSearchKeyword,
  (val) => {
    if (val) {
      searchInput.value = val
      void startSearch(val, sortSelected.value)
      store.pendingSearchKeyword = ''
    }
  },
  { immediate: true },
)

let paneActive = true
let epochStaleWhileInactive = false

onActivated(() => {
  paneActive = true
  if (epochStaleWhileInactive) {
    epochStaleWhileInactive = false
    if (committedKeyword.value !== '') {
      void startSearch(committedKeyword.value, committedSort.value, searchPage.value)
    }
  }
})

onDeactivated(() => {
  paneActive = false
  historyOpen.value = false
  // 离开「发现」标签页（非进入漫画详情页）时视为退出搜索，清空搜索框并返回发现首页
  if (!store.chapterDetailShowing) {
    clearSearch()
  }
})

watch(
  () => store.searchResetNonce,
  () => {
    if (view.value === 'search' || searchInput.value !== '' || historyOpen.value) {
      historyOpen.value = false
      clearSearch()
    }
  },
)

useBackHandler(() => {
  if (!paneActive || store.currentTabName !== 'search' || store.chapterDetailShowing || store.activeReaderTarget) {
    return false
  }
  if (historyOpen.value) {
    historyOpen.value = false
    return true
  }
  if (view.value === 'search') {
    clearSearch()
    return true
  }
  return false
}, 15)

watch(
  () => store.sessionEpoch,
  () => {
    searchGeneration++
    searching.value = false
    if (!paneActive) {
      if (committedKeyword.value !== '') epochStaleWhileInactive = true
      return
    }
    if (committedKeyword.value !== '') {
      void startSearch(committedKeyword.value, committedSort.value, searchPage.value)
    }
  },
)

function toVariantPage(variant: SearchResultVariant | null, error: string | null): SearchVariantPage | null {
  if (error !== null) return { kind: 'error', message: error }
  if (variant === null) return null
  if ('SearchResult' in variant) {
    const page = variant.SearchResult
    if (page === undefined) return null
    return { kind: 'result', content: page.content, total: page.total, hasMore: page.hasMore }
  }
  return { kind: 'comic', comic: variant.Comic }
}

async function fetchDual(keyword: string, sort: SearchSort, request: DualSearchRequest): Promise<DualSearchResponse> {
  const result = await commands.searchDual(keyword, sort, request.originalPage, request.convertedPage)
  if (result.status === 'error') {
    throw new Error(`${result.error.err_title}：${result.error.err_message}`)
  }
  const data = result.data
  return {
    original: toVariantPage(data.original, data.originalError),
    converted: toVariantPage(data.converted, data.convertedError),
    convertedKeyword: data.convertedKeyword,
    warnings: data.warnings,
  }
}

/** 开始一次新的搜索：重建会话并加载第一页（或指定页） */
async function startSearch(keyword: string, sort: SearchSort, page = 1) {
  keyword = keyword.trim()
  if (keyword === '') {
    message.warning('请输入关键词或 JM 号')
    return
  }

  epochStaleWhileInactive = false
  saveHistory(keyword)
  const previousSnapshot = {
    view: view.value,
    committedKeyword: committedKeyword.value,
    committedSort: committedSort.value,
    sortSelected: sortSelected.value,
    searchPage: searchPage.value,
    languageFilter: languageFilter.value,
    contentTag: contentTag.value,
    activeSession,
    sessionLibraryResetEpoch: sessionLibraryResetEpoch.value,
    searchResult: store.searchResult,
    searchResultEpoch: store.searchResultEpoch,
  }
  view.value = 'search'
  historyOpen.value = false

  const generation = ++searchGeneration
  const epoch = store.sessionEpoch
  const observedRevision = store.favoriteRevision
  const keywordChanged = keyword !== committedKeyword.value
  if (keywordChanged) {
    languageFilter.value = preferredSearchLanguage()
    contentTag.value = null
  }

  committedKeyword.value = keyword
  committedSort.value = sort
  sortSelected.value = sort
  searchPage.value = page
  activeSession = new SearchSession({
    keyword,
    sort,
    // 排序和账号刷新沿用同一关键词的筛选。
    filter: languageFilter.value,
    contentTag: contentTag.value?.id,
    fetcher: (request) => fetchDual(keyword, sort, request),
  })
  sessionLibraryResetEpoch.value = store.downloadedLibraryResetEpoch
  sessionRevision.value++

  await loadPage(page, {
    generation,
    epoch,
    observedRevision,
    onRedirect: () => {
      view.value = previousSnapshot.view
      committedKeyword.value = previousSnapshot.committedKeyword
      committedSort.value = previousSnapshot.committedSort
      sortSelected.value = previousSnapshot.sortSelected
      searchPage.value = previousSnapshot.searchPage
      languageFilter.value = previousSnapshot.languageFilter
      contentTag.value = previousSnapshot.contentTag
      activeSession = previousSnapshot.activeSession
      sessionLibraryResetEpoch.value = previousSnapshot.sessionLibraryResetEpoch
      store.searchResult = previousSnapshot.searchResult
      store.searchResultEpoch = previousSnapshot.searchResultEpoch
      sessionRevision.value++
    },
  })
}

/** 加载指定逻辑页；已加载的结果不会重复请求 */
async function loadPage(
  page: number,
  context?: { generation: number; epoch: number; observedRevision: number; onRedirect?: () => void },
) {
  const session = activeSession
  if (session === null) return

  const generation = context?.generation ?? ++searchGeneration
  const epoch = context?.epoch ?? store.sessionEpoch
  const observedRevision = context?.observedRevision ?? store.favoriteRevision
  const isCurrent = () => generation === searchGeneration && epoch === store.sessionEpoch && session === activeSession

  searching.value = true
  try {
    await session.ensureVisible(page * SEARCH_PAGE_SIZE, isCurrent)
    if (!isCurrent()) return
    // 扫描预算内可能只补齐了当前页；继续展示已有匹配，直到真的存在下一页。
    page = Math.min(page, Math.max(1, Math.ceil(session.visibleCount / SEARCH_PAGE_SIZE)))
    searchPage.value = page

    if (session.redirect !== null) {
      const targetComic = session.redirect
      context?.onRedirect?.()
      searchInput.value = ''
      historyOpen.value = false
      store.showComic(targetComic, true)
      return
    }

    const items = session.pageItems(page)
    store.searchResult = {
      searchQuery: committedKeyword.value,
      total: session.exactTotal ?? session.visibleCount,
      content: items,
      hasMore: session.hasMoreAfter(page),
    }
    store.searchResultEpoch = epoch
    for (const comic of items) {
      store.recordFavorite(comic.id, comic.isFavorite, epoch, observedRevision)
    }
    if (session.fatalError !== null) message.error(session.fatalError)
  } catch (error) {
    if (isCurrent()) {
      console.error(error)
      message.error(`搜索失败：${getErrorMessage(error)}`)
    }
  } finally {
    if (session === activeSession && epoch === store.sessionEpoch) sessionRevision.value++
    if (generation === searchGeneration) searching.value = false
  }
}

function clearSearch() {
  searchGeneration++
  searching.value = false
  searchInput.value = ''
  store.searchResult = undefined
  committedKeyword.value = ''
  const nextSort = preferredSearchSort()
  sortSelected.value = nextSort
  committedSort.value = nextSort
  activeSession = null
  sessionLibraryResetEpoch.value = store.downloadedLibraryResetEpoch
  languageFilter.value = preferredSearchLanguage()
  contentTag.value = null
  sessionRevision.value++
  view.value = 'weekly'
}

function changeSort(sort: SearchSort) {
  if (sort === committedSort.value) return
  if (committedKeyword.value !== '') void startSearch(committedKeyword.value, sort)
}

function changeFilters(language: LanguageFilter, tag: SearchContentTag | null) {
  if (language === languageFilter.value && tag?.id === contentTag.value?.id) return
  languageFilter.value = language
  contentTag.value = tag
  activeSession?.setFilter(language, tag?.id)
  searchPage.value = 1
  sessionRevision.value++
  void loadPage(1)
}

function selectContentTag(id: string) {
  changeFilters(languageFilter.value, contentTagOptions.value.find((tag) => tag.id === id) ?? null)
}

const contentTagSelectOptions = computed(() => [
  { label: '全部标签', value: '' },
  ...contentTagOptions.value.map((tag) => ({ label: tag.label, value: tag.id })),
])

function clearFilter() {
  changeFilters('all', null)
}

function goToPage(page: number) {
  if (searching.value || page < 1) return
  if (page > searchPage.value && !hasNextPage.value) return
  void loadPage(page)
}

const hasRecoverableFailure = computed(() => {
  void sessionRevision.value
  return activeSession?.hasRecoverableFailure ?? false
})

function retryFailedStream() {
  if (searching.value || !activeSession) return
  if (!activeSession.retryFailedStreams()) return
  sessionRevision.value++
  const nextTargetPage = pageItems.value.length < SEARCH_PAGE_SIZE ? searchPage.value : searchPage.value + 1
  void loadPage(nextTargetPage)
}
</script>

<template>
  <div class="discover-page">
    <!-- 搜索区：常驻顶部，输入时浮出历史 -->
    <div class="search-zone">
      <div class="search-row">
        <button
          v-if="view === 'search'"
          type="button"
          class="search-exit-btn"
          aria-label="退出搜索"
          title="退出搜索"
          @click="clearSearch">
          <JmIcon name="arrow-left" :size="18" />
        </button>
        <div class="search-field">
          <JmIcon name="search" :size="16" class="search-lead-icon" aria-hidden="true" />
          <input
            v-model="searchInput"
            class="search-input"
            type="search"
            inputmode="search"
            enterkeyhint="search"
            placeholder="搜索漫画、作者、JM 号"
            aria-label="搜索漫画、作者、JM 号"
            @focus="historyOpen = true"
            @blur="historyOpen = false"
            @keydown.enter="!$event.isComposing && startSearch(searchInput, sortSelected)" />
          <button
            v-if="searchInput || currentSession"
            type="button"
            class="search-clear"
            aria-label="清空搜索"
            @click="clearSearch">
            <JmIcon name="close" :size="14" />
          </button>
        </div>
        <button
          type="button"
          class="search-submit-btn"
          :disabled="searching"
          @click="startSearch(searchInput, sortSelected)">
          搜索
        </button>
        <ThemeToggleButton v-if="isPhone && view === 'weekly'" />
      </div>

      <div v-if="historyOpen && matchingHistory.length > 0" class="history-panel">
        <div class="history-head">
          <div class="history-title-group">
            <span>最近搜索</span>
            <button
              type="button"
              class="history-toggle-chip"
              :aria-expanded="!historyCollapsed"
              @mousedown.prevent
              @click="historyCollapsed = !historyCollapsed">
              <span>{{ historyCollapsed ? '展开' : '收起' }}</span>
              <JmIcon
                name="chevron-down"
                :size="12"
                class="history-chevron"
                :class="{ 'is-expanded': !historyCollapsed }" />
            </button>
          </div>
          <button type="button" class="jm-link" @mousedown.prevent @click="clearHistory">清空</button>
        </div>
        <div v-if="!historyCollapsed" class="history-chips">
          <div v-for="hist in matchingHistory" :key="hist" class="history-chip-item">
            <button type="button" class="history-chip" @mousedown.prevent @click="handleHistoryClick(hist)">
              <span class="jm-truncate">{{ hist }}</span>
            </button>
            <button
              type="button"
              class="history-remove"
              :aria-label="`删除搜索记录 ${hist}`"
              @mousedown.stop.prevent
              @click.stop="removeHistoryItem(hist)">
              <JmIcon name="close" :size="13" aria-hidden="true" />
            </button>
          </div>
        </div>
      </div>
    </div>

    <div class="jm-scroll discover-scroll">
      <!-- 每周必看 -->
      <WeeklyPane v-if="view === 'weekly'" />

      <!-- 搜索结果 -->
      <template v-else>
        <div v-if="currentSession === null" class="jm-empty">
          <div class="jm-empty-icon"><JmIcon name="search" :size="26" variant="duotone" /></div>
          <strong>输入关键词或 JM 号</strong>
        </div>

        <template v-else>
          <div v-if="visibleCount > 0 || isFiltering || resultWarnings.length > 0" class="result-head">
            <div class="sort-bar">
              <div class="sort-row">
                <button
                  v-for="option in sortOptions"
                  :key="option.value"
                  type="button"
                  class="sort-chip"
                  :class="{ 'is-active': sortSelected === option.value }"
                  @click="changeSort(option.value)">
                  {{ option.label }}
                </button>
              </div>
              <span v-if="resultSummary" class="result-count" role="status">{{ resultSummary }}</span>
            </div>
            <div class="filter-row" role="group" aria-label="筛选条件">
              <button
                v-for="option in languageFilters"
                :key="option.value"
                type="button"
                class="sort-chip"
                :class="{ 'is-active': languageFilter === option.value }"
                :aria-pressed="languageFilter === option.value"
                @click="changeFilters(option.value, contentTag)">
                {{ option.label }}
              </button>
              <JmPopselect
                v-if="contentTagOptions.length > 0"
                :value="contentTag?.id ?? ''"
                :options="contentTagSelectOptions"
                trigger="click"
                size="small"
                scrollable
                title="选择内容标签"
                @update:value="selectContentTag">
                <button
                  type="button"
                  class="tag-select-pill"
                  :class="{ 'is-active': !!contentTag }"
                  aria-label="选择内容标签">
                  <span class="jm-truncate">{{ contentTag ? contentTag.label : '标签' }}</span>
                  <JmIcon name="chevron-down" :size="13" aria-hidden="true" />
                </button>
              </JmPopselect>
              <button v-if="isFiltering" type="button" class="jm-link" @click="clearFilter">重置</button>
            </div>
            <div v-if="resultWarnings.length > 0" class="result-warnings-wrap">
              <p v-for="warning in resultWarnings" :key="warning" class="result-warning">
                <span>{{ warning }}</span>
                <button
                  v-if="
                    hasRecoverableFailure &&
                    (warning.startsWith('原文加载失败') || warning.startsWith('转换写法加载失败'))
                  "
                  type="button"
                  class="jm-link retry-stream-link"
                  :disabled="searching"
                  @click="retryFailedStream">
                  重试加载
                </button>
              </p>
            </div>
          </div>

          <div v-if="fatalError !== null" class="jm-empty">
            <div class="jm-empty-icon is-muted"><JmIcon name="alert-circle" :size="28" variant="duotone" /></div>
            <strong>搜索失败</strong>
            <p>{{ fatalError }}</p>
            <div class="jm-empty-actions">
              <button type="button" class="jm-btn" @click="startSearch(committedKeyword, committedSort, searchPage)">
                重试
              </button>
            </div>
          </div>

          <template v-else>
            <div v-if="searching && pageItems.length === 0" class="cover-grid">
              <div v-for="n in 6" :key="n" class="skeleton-card">
                <div class="jm-skeleton skeleton-cover"></div>
                <div class="jm-skeleton skeleton-line"></div>
                <div class="jm-skeleton skeleton-line short"></div>
              </div>
            </div>

            <div v-else-if="pageItems.length > 0" class="cover-grid">
              <ComicCard
                v-for="comic in pageItems"
                :key="comic.id"
                :comic-id="comic.id"
                :comic-favorite="comic.isFavorite"
                :favorite-epoch="store.searchResultEpoch"
                :comic-title="comic.name"
                :comic-author="comic.author"
                :comic-category="comic.category"
                :comic-category-sub="comic.categorySub"
                :comic-downloaded="comic.isDownloaded"
                :downloaded-epoch="sessionLibraryResetEpoch" />
            </div>

            <div v-else-if="isFiltering" class="jm-empty">
              <div class="jm-empty-icon is-muted"><JmIcon name="filter" :size="28" variant="duotone" /></div>
              <strong v-if="isExhausted">无「{{ filterLabel }}」结果</strong>
              <strong v-else>本页无「{{ filterLabel }}」结果</strong>
              <div class="jm-empty-actions">
                <button v-if="!isExhausted" type="button" class="jm-btn is-primary" @click="goToPage(searchPage + 1)">
                  继续加载
                </button>
                <button type="button" class="jm-btn" @click="clearFilter">清除筛选</button>
              </div>
            </div>

            <div v-else class="jm-empty">
              <div class="jm-empty-icon is-muted"><JmIcon name="search" :size="28" variant="duotone" /></div>
              <strong>无匹配结果</strong>
            </div>

            <nav v-if="hasNextPage || searchPage > 1" class="jm-pager" aria-label="搜索结果分页">
              <button
                type="button"
                class="jm-pager-btn"
                :disabled="searchPage <= 1 || searching"
                aria-label="上一页"
                @click="goToPage(searchPage - 1)">
                <JmIcon name="arrow-left" :size="17" />
              </button>
              <span class="jm-pager-info">
                <template v-if="isExhausted">{{ searchPage }} / {{ pageCount }}</template>
                <template v-else>{{ searchPage }}</template>
              </span>
              <button
                type="button"
                class="jm-pager-btn"
                :disabled="!hasNextPage || searching"
                aria-label="下一页"
                @click="goToPage(searchPage + 1)">
                <JmIcon name="arrow-right" :size="17" />
              </button>
            </nav>
          </template>
        </template>
      </template>
    </div>
  </div>
</template>

<style scoped>
.discover-page {
  display: flex;
  height: 100%;
  min-height: 0;
  flex-direction: column;
  background: var(--jm-surface);
}

.search-zone {
  position: relative;
  z-index: 12;
  flex: 0 0 auto;
  padding: calc(10px + var(--safe-top)) var(--jm-gutter) 8px;
  background: var(--jm-surface);
}

.search-row {
  display: flex;
  align-items: center;
  gap: 8px;
}

.search-exit-btn {
  display: grid;
  width: var(--jm-icon-btn-size);
  height: var(--jm-control-h);
  flex: 0 0 auto;
  padding: 0;
  color: var(--jm-text-2);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-pill);
  background: var(--jm-sunken);
  place-items: center;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.search-exit-btn:hover {
  color: var(--jm-brand);
  border-color: var(--jm-brand-border);
  background: var(--jm-brand-soft);
}

.search-exit-btn:active {
  transform: scale(0.94);
}

.search-field {
  display: flex;
  height: var(--jm-control-h);
  min-width: 0;
  flex: 1;
  align-items: center;
  gap: 7px;
  padding: 0 10px 0 13px;
  border: 1px solid transparent;
  border-radius: var(--jm-r-pill);
  background: var(--jm-sunken);
  transition:
    background-color var(--jm-dur-base) var(--jm-ease-out),
    border-color var(--jm-dur-base) var(--jm-ease-out),
    box-shadow var(--jm-dur-base) var(--jm-ease-out);
}

.search-submit-btn {
  display: inline-flex;
  height: var(--jm-control-h);
  flex: 0 0 auto;
  align-items: center;
  justify-content: center;
  padding: 0 14px;
  color: #fff;
  border: 1px solid var(--jm-brand);
  border-radius: var(--jm-r-pill);
  background: var(--jm-brand);
  font-size: var(--jm-fs-sm);
  font-weight: 600;
  white-space: nowrap;
  cursor: pointer;
  transition:
    opacity var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.search-submit-btn:hover:not(:disabled) {
  opacity: 0.92;
}

.search-submit-btn:active:not(:disabled) {
  transform: scale(0.96);
}

.search-submit-btn:disabled {
  opacity: 0.55;
  cursor: wait;
}

.search-lead-icon {
  flex: 0 0 auto;
  color: var(--jm-text-3);
  transition: color var(--jm-dur-fast) var(--jm-ease-out);
}

.search-field:focus-within {
  border-color: var(--jm-brand);
  background: var(--jm-surface);
  box-shadow: 0 0 0 3px var(--jm-brand-tint);
}

.search-field:focus-within .search-lead-icon {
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
  width: 24px;
  height: 24px;
  flex: 0 0 auto;
  padding: 0;
  color: var(--jm-text-2);
  border: 0;
  border-radius: var(--jm-r-pill);
  background: var(--jm-line);
  place-items: center;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.search-clear:hover {
  color: var(--jm-brand);
  background: var(--jm-brand-soft);
}

.search-clear:active {
  transform: scale(0.9);
}

.history-panel {
  position: absolute;
  top: calc(100% - 2px);
  right: var(--jm-gutter);
  left: var(--jm-gutter);
  padding: 12px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-lg);
  background: var(--jm-elevated);
  box-shadow: var(--jm-shadow-2);
  animation: history-pop-in 180ms var(--jm-ease-out);
}

@keyframes history-pop-in {
  from {
    opacity: 0;
    transform: translateY(-6px);
  }
}

.history-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  color: var(--jm-text);
  font-size: var(--jm-fs-xs);
}

.history-title-group {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  font-weight: 700;
}

.history-toggle-chip {
  display: inline-flex;
  height: 24px;
  align-items: center;
  gap: 3px;
  padding: 0 8px;
  color: var(--jm-brand);
  border: 0;
  border-radius: var(--jm-r-pill);
  background: var(--jm-brand-soft);
  font-size: var(--jm-fs-2xs);
  font-weight: 600;
  cursor: pointer;
}

.history-chevron {
  transition: transform var(--jm-dur-fast) var(--jm-ease-out);
}

.history-chevron.is-expanded {
  transform: rotate(180deg);
}

.history-chips {
  display: flex;
  max-height: 168px;
  flex-wrap: wrap;
  gap: 7px;
  margin-top: 9px;
  overflow-y: auto;
}

.history-chip-item {
  display: inline-flex;
  max-width: 100%;
  min-height: 32px;
  align-items: center;
  border-radius: var(--jm-r-pill);
  background: var(--jm-sunken);
}

.history-chip {
  display: inline-flex;
  max-width: 100%;
  min-width: 0;
  height: 32px;
  align-items: center;
  padding: 0 4px 0 11px;
  color: var(--jm-text-2);
  border: 0;
  border-radius: var(--jm-r-pill) 0 0 var(--jm-r-pill);
  background: transparent;
  font-size: var(--jm-fs-sm);
  cursor: pointer;
}

.history-chip:active {
  background: var(--jm-brand-soft);
  color: var(--jm-brand);
}

.history-remove {
  display: grid;
  width: 30px;
  height: 32px;
  padding: 0;
  color: var(--jm-text-3);
  border: 0;
  border-radius: 0 var(--jm-r-pill) var(--jm-r-pill) 0;
  background: transparent;
  place-items: center;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out);
}

.history-remove:hover,
.history-remove:active {
  color: var(--jm-brand);
  background: var(--jm-brand-tint);
}

.discover-scroll {
  padding-bottom: 28px;
  background: var(--jm-bg);
}

.result-head {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 8px var(--jm-gutter) 10px;
  border-bottom: 1px solid var(--jm-line);
  background: var(--jm-surface);
}

.sort-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.result-count {
  flex: 0 0 auto;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}

.sort-row {
  display: flex;
  min-width: 0;
  gap: 6px;
  overflow-x: auto;
  scrollbar-width: none;
}

.sort-row::-webkit-scrollbar {
  display: none;
}

.sort-chip {
  height: 30px;
  flex: 0 0 auto;
  padding: 0 11px;
  color: var(--jm-text-2);
  border: 1px solid transparent;
  border-radius: var(--jm-r-pill);
  background: var(--jm-sunken);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.sort-chip:active {
  transform: scale(0.96);
}

.sort-chip.is-active {
  color: var(--jm-brand);
  border-color: var(--jm-brand-border);
  background: var(--jm-brand-soft);
}

.filter-row {
  display: flex;
  flex-wrap: nowrap;
  align-items: center;
  gap: 5px;
  overflow-x: auto;
  scrollbar-width: none;
}

.filter-row::-webkit-scrollbar {
  display: none;
}

.tag-select-pill {
  display: inline-flex;
  height: 30px;
  flex: 0 0 auto;
  max-width: min(46vw, 12rem);
  align-items: center;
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

.tag-select-pill:hover {
  color: var(--jm-brand);
  border-color: var(--jm-brand-border);
}

.tag-select-pill:active {
  transform: scale(0.96);
}

.tag-select-pill.is-active {
  color: var(--jm-brand);
  border-color: var(--jm-brand-border);
  background: var(--jm-brand-soft);
}

.sort-chip:focus-visible,
.tag-select-pill:focus-visible {
  outline: 2px solid var(--jm-brand);
  outline-offset: 2px;
}

.result-warnings-wrap {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.result-warning {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  margin: 0;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
  line-height: 1.5;
}

.retry-stream-link {
  font-size: var(--jm-fs-xs);
  font-weight: 600;
}

.cover-grid {
  padding: 14px var(--jm-gutter) 8px;
}
</style>
