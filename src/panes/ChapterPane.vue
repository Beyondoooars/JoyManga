<script setup lang="ts">
import FavoriteButton from '../components/FavoriteButton.vue'
import { computed, nextTick, ref, useTemplateRef, watch, watchEffect } from 'vue'
import { ChapterInfo, commands, DownloadTaskState } from '../bindings.ts'
import { useStore } from '../store.ts'
import JmIcon from '../components/JmIcon.vue'
import { type JmVirtualListInst, useMessage } from '../ui/index.ts'
import { getErrorMessage, formatCommandError } from '../utils/errors.ts'
import { useOnlineComicCover } from '../composables/useOnlineImage.ts'
import { copyPathWithToast } from '../utils/clipboard.ts'
import { failureKindLabels } from '../utils/downloadProgress.ts'
import { useBackHandler } from '../composables/useAndroidBack.ts'
import { useLayoutTier } from '../composables/useLayoutTier.ts'

const emit = defineEmits<{ (e: 'back'): void }>()
const store = useStore()
const message = useMessage()
const { isPhone, isTablet, isTabletLandscape } = useLayoutTier()
// 整合失败只在本次会话内保留：成功或重新开始后由 store 清除
const archiveFailure = computed(() => (store.pickedComic ? store.archiveFailure(store.pickedComic.id) : undefined))

function handleBack() {
  store.closeComicDetail()
  emit('back')
}

useBackHandler(() => {
  handleBack()
  return true
}, 20)

/** 虚拟列表每行高度（卡片 42px + 行间距 8px） */
const CHAPTER_ROW_HEIGHT = 50

const chapterColumns = computed(() => (isTabletLandscape.value ? 4 : isTablet.value ? 3 : 2))

const chapterListRef = useTemplateRef<JmVirtualListInst>('chapterList')
const checkedIds = ref<number[]>([])
const downloadingSelected = ref(false)
const refreshing = ref(false)
const {
  src: detailCoverSrc,
  failed: detailCoverFailed,
  onError: handleDetailCoverError,
} = useOnlineComicCover({
  comicId: () => store.pickedComic?.id ?? 0,
  localCoverData: () => store.pickedComic?.localCoverData,
})
const localDownloadUnknown = computed(() => store.pickedComic?.isDownloaded == null)

const comicDownloaded = computed(() =>
  store.pickedComic
    ? store.isComicDownloaded(store.pickedComic.id, store.pickedComic.isDownloaded, store.pickedComicLibraryEpoch)
    : false,
)

const hasDownloadedChapter = computed(() => {
  return store.pickedComic?.chapterInfos.some((c) => c.isDownloaded) ?? false
})

const hasReadingProgress = computed(() => {
  const comic = store.pickedComic
  if (!comic) return false
  return !!store.readingState.progress[String(comic.id)]
})

function openFirstDownloadedChapterReader() {
  if (!store.pickedComic) return
  if (store.isArchiving(store.pickedComic.id)) {
    message.warning('正在整合 CBZ，完成后即可阅读')
    return
  }
  if (hasReadingProgress.value) {
    store.continueReading(store.pickedComic)
    return
  }
  const target = store.pickedComic.chapterInfos.find((c) => c.isDownloaded) || store.pickedComic.chapterInfos[0]
  if (target) {
    store.openReader(store.pickedComic.id, target.chapterId, store.pickedComic.name)
  }
}

function openChapterReader(chapterId: number) {
  if (!store.pickedComic) return
  if (store.isArchiving(store.pickedComic.id)) {
    message.warning('正在整合 CBZ，完成后即可阅读')
    return
  }
  store.openReader(store.pickedComic.id, chapterId, store.pickedComic.name)
}

type State = DownloadTaskState | 'Idle'
const chapterInfos = computed<(ChapterInfo & { state: State })[]>(() => {
  const pickedComic = store.pickedComic

  if (pickedComic === undefined) {
    return []
  }

  return pickedComic.chapterInfos.map((chapterInfo) => {
    const progressData = store.libraryProgresses.get(chapterInfo.chapterId)
    if (progressData === undefined) {
      return {
        ...chapterInfo,
        state: 'Idle',
      }
    }
    return {
      ...chapterInfo,
      state: progressData.state,
    }
  })
})

const downloadedChapterCount = computed(() => chapterInfos.value.filter((c) => c.isDownloaded).length)

const checkedIdSet = computed(() => new Set(checkedIds.value))

const chapterRows = computed(() => {
  const cols = chapterColumns.value
  const list = chapterInfos.value
  const rows: Array<{ key: string; items: (ChapterInfo & { state: State })[] }> = []
  for (let i = 0; i < list.length; i += cols) {
    const slice = list.slice(i, i + cols)
    rows.push({
      key: slice.map((item) => item.chapterId).join('-'),
      items: slice,
    })
  }
  return rows
})

/** 可手动勾选章节：未下载、未在下载中（允许失败章节重新勾选下载） */
const selectableChapterIds = computed(() =>
  chapterInfos.value
    .filter((c) => !localDownloadUnknown.value && c.isDownloaded !== true && !isDownloading(c.state))
    .map((c) => c.chapterId),
)
const selectableChapterIdSet = computed(() => new Set(selectableChapterIds.value))

/** 一键全选未下载：排除正在下载与失败的章节，避免批量误选刚失败的章节 */
const undownloadedIds = computed(() =>
  chapterInfos.value
    .filter(
      (c) => !localDownloadUnknown.value && c.isDownloaded !== true && !isDownloading(c.state) && c.state !== 'Failed',
    )
    .map((c) => c.chapterId),
)

watch(
  // 只比较漫画 ID：刷新详情会整体替换 pickedComic 对象，引用变化不应清空用户已勾选的章节
  () => store.pickedComic?.id,
  () => {
    checkedIds.value = []
    void nextTick(() => {
      chapterListRef.value?.scrollTo({ top: 0 })
    })
  },
)

watchEffect(() => {
  if (store.pickedComic === undefined) {
    return
  }
  const selectable = selectableChapterIdSet.value
  checkedIds.value = checkedIds.value.filter((id) => selectable.has(id))
})

const targetUndownloadedIds = computed(() =>
  undownloadedIds.value.length > 0 ? undownloadedIds.value : selectableChapterIds.value,
)

const allUndownloadedSelected = computed(() => {
  const targetIds = targetUndownloadedIds.value
  if (targetIds.length === 0) return false
  const checked = new Set(checkedIds.value)
  return targetIds.every((id) => checked.has(id))
})

function toggleSelectAllUndownloaded() {
  const targetIds = targetUndownloadedIds.value
  if (allUndownloadedSelected.value) {
    checkedIds.value = []
  } else {
    checkedIds.value = [...targetIds]
  }
}

async function downloadChapters() {
  const comic = store.pickedComic
  if (comic === undefined || localDownloadUnknown.value || downloadingSelected.value) {
    return
  }
  // 下载勾选的章节（默认自动封包为 CBZ，无需弹窗询问）
  const checked = new Set(checkedIds.value)
  const chapterIdsToDownload = comic.chapterInfos
    .filter((c) => c.isDownloaded !== true && checked.has(c.chapterId))
    .map((c) => c.chapterId)
  if (chapterIdsToDownload.length === 0) {
    return
  }
  const expectedRoot = store.authoritativeConfig?.downloadDir
  if (!expectedRoot || store.pickedComicLibraryEpoch !== store.downloadedLibraryResetEpoch) {
    message.warning('书库已切换，请刷新章节后重试')
    return
  }
  downloadingSelected.value = true
  try {
    const result = await commands.createDownloadTasks(
      { ...comic, localCoverData: null },
      chapterIdsToDownload,
      expectedRoot,
    )
    if (result.status === 'error') {
      message.error(formatCommandError(result.error))
      return
    }
    const { created, skipped, failed } = result.data
    const summary = [`已加入 ${created} 话`, skipped ? `跳过 ${skipped} 话` : ''].filter(Boolean).join('，')
    if (failed.length > 0) message.warning(`${summary}，${failed.length} 话失败：${failed[0][1]}`)
    else message.success(summary)
  } catch (error) {
    message.error(`创建下载任务失败：${getErrorMessage(error)}`)
  } finally {
    downloadingSelected.value = false
  }
}

async function refreshChapters() {
  if (store.pickedComic === undefined || refreshing.value) {
    return
  }

  refreshing.value = true
  try {
    const result = await store.refreshPickedComic()
    if (result.status === 'error') {
      console.error(result.error)
      message.error(formatCommandError(result.error))
    }
  } catch (error) {
    console.error(error)
    message.error(`刷新章节失败：${getErrorMessage(error)}`)
  } finally {
    refreshing.value = false
  }
  // TODO: 如果pickedComic已下载，则更新元数据
}

async function copyComicDownloadDir() {
  if (store.pickedComic === undefined) {
    return
  }

  const comicDownloadDir = store.pickedComic.comicDownloadDir
  if (comicDownloadDir === undefined || comicDownloadDir === null) {
    console.error('comicDownloadDir的值为undefined或null')
    return
  }

  await copyPathWithToast(comicDownloadDir, message, '已复制下载目录到剪贴板')
}

async function copyComicId() {
  if (!store.pickedComic) return
  await copyPathWithToast(`JM${store.pickedComic.id}`, message, '已复制 JM 号')
}

function isDownloading(state: State) {
  return state === 'Pending' || state === 'Downloading' || state === 'Paused'
}
</script>

<template>
  <div class="chapter-pane-container">
    <div v-if="store.pickedComic === undefined" class="jm-empty empty-chapter">
      <div class="jm-empty-icon is-muted"><JmIcon name="book-open" :size="28" variant="duotone" /></div>
      <strong>未选择漫画</strong>
      <div class="jm-empty-actions">
        <button type="button" class="jm-btn is-primary" @click="handleBack">返回</button>
      </div>
    </div>

    <template v-else>
      <!-- 独立紧凑顶栏：返回 + JM 编号；平板端在右侧集成收藏与刷新 -->
      <header class="chapter-topbar">
        <div class="topbar-left">
          <button type="button" class="chapter-back-btn" title="返回" aria-label="返回列表" @click="handleBack">
            <JmIcon name="arrow-left" :size="19" />
          </button>
          <button type="button" class="comic-id-pill" title="复制 JM 号" @click="copyComicId">
            JM{{ store.pickedComic.id }}
          </button>
        </div>
        <div v-if="isTablet" class="topbar-actions">
          <FavoriteButton
            variant="icon"
            :comic-id="store.pickedComic.id"
            :initial-state="store.pickedComic.is_favorite"
            :initial-epoch="store.pickedComicFavoriteEpoch" />
          <button
            type="button"
            class="jm-icon-btn"
            title="刷新章节"
            aria-label="刷新章节"
            :disabled="refreshing"
            @click="refreshChapters">
            <JmIcon name="refresh" :size="18" :class="{ 'jm-spin': refreshing }" />
          </button>
          <button
            v-if="comicDownloaded && store.pickedComic.comicDownloadDir"
            type="button"
            class="jm-icon-btn"
            title="复制下载目录"
            aria-label="复制下载目录"
            @click="copyComicDownloadDir">
            <JmIcon name="folder-open" :size="18" />
          </button>
        </div>
      </header>

      <!-- 作品信息卡（平板与手机均全宽铺满） -->
      <section class="comic-meta-card" :class="{ 'is-tablet': isTablet }">
        <img
          v-if="detailCoverSrc && !detailCoverFailed && (store.pickedComic.localCoverData || store.pickedComic.id > 0)"
          class="comic-meta-cover"
          :src="detailCoverSrc"
          alt=""
          referrerpolicy="no-referrer"
          @error="handleDetailCoverError" />
        <span v-else class="comic-meta-cover comic-meta-cover-fallback" aria-hidden="true">
          <JmIcon name="image-broken" :size="24" variant="duotone" />
        </span>
        <div class="comic-meta-info">
          <h2 class="comic-meta-name">{{ store.pickedComic.name }}</h2>

          <div class="meta-tags">
            <button
              v-for="a in Array.isArray(store.pickedComic.author)
                ? store.pickedComic.author
                : [store.pickedComic.author]"
              :key="a"
              type="button"
              class="tag-chip is-author"
              @click="store.searchKeyword(a)">
              {{ a }}
            </button>
            <button
              v-for="t in store.pickedComic.tags && store.pickedComic.tags.length > 0
                ? Array.isArray(store.pickedComic.tags)
                  ? store.pickedComic.tags
                  : [store.pickedComic.tags]
                : []"
              :key="t"
              type="button"
              class="tag-chip"
              @click="store.searchKeyword(t)">
              {{ t }}
            </button>
          </div>

          <div class="meta-footer-row">
            <div class="meta-stats-row">
              <span v-if="!localDownloadUnknown && downloadedChapterCount > 0" class="stats-item">
                共
                <strong>{{ chapterInfos.length }}</strong>
                话 · 已下载
                <strong>{{ downloadedChapterCount }}</strong>
                话
              </span>
              <span v-else class="stats-item">
                共
                <strong>{{ chapterInfos.length }}</strong>
                话
              </span>
              <JmTag
                v-if="store.isArchiving(store.pickedComic.id)"
                type="info"
                size="small"
                round
                class="archiving-tag">
                整理中…
              </JmTag>
              <JmTag
                v-else-if="archiveFailure"
                type="error"
                size="small"
                round
                class="archiving-tag"
                :title="archiveFailure.message">
                整理失败 · {{ failureKindLabels[archiveFailure.kind] }}
              </JmTag>
            </div>

            <!-- 平板端并排主操作按钮（48px 高度） -->
            <div v-if="isTablet" class="tablet-cta-row">
              <button
                v-if="hasDownloadedChapter"
                type="button"
                class="dock-cta-btn is-read"
                :disabled="store.isArchiving(store.pickedComic.id)"
                @click="openFirstDownloadedChapterReader">
                <JmIcon name="book-open" :size="18" />
                <span>{{ hasReadingProgress ? '继续阅读' : '开始阅读' }}</span>
              </button>
              <button
                v-if="checkedIds.length > 0"
                type="button"
                class="dock-cta-btn is-download"
                :disabled="downloadingSelected"
                @click="downloadChapters">
                <JmIcon name="download" :size="18" />
                <span>{{ downloadingSelected ? '加入中…' : `下载选中 (${checkedIds.length})` }}</span>
              </button>
              <button
                v-else-if="!localDownloadUnknown && selectableChapterIds.length > 0"
                type="button"
                class="dock-cta-btn is-download"
                @click="toggleSelectAllUndownloaded">
                <JmIcon name="download" :size="18" />
                <span>全选未下载</span>
              </button>
            </div>
          </div>
        </div>
      </section>

      <!-- 章节列表：按端自动分列（手机 2 列 / 平板竖屏 3 列 / 平板横屏 4 列）并保留虚拟滚动 -->
      <section class="chapters-section">
        <header class="chapters-head">
          <strong class="chapters-heading">章节列表</strong>
          <button
            v-if="!localDownloadUnknown && selectableChapterIds.length > 0"
            type="button"
            class="select-all-chip"
            @click="toggleSelectAllUndownloaded">
            {{ allUndownloadedSelected ? '取消全选' : '全选未下载' }}
          </button>
        </header>

        <div class="selection-container">
          <JmCheckboxGroup v-model:value="checkedIds" class="chapter-checkbox-group">
            <JmVirtualList
              ref="chapterList"
              class="chapter-list"
              :items="chapterRows"
              :item-size="CHAPTER_ROW_HEIGHT"
              key-field="key">
              <template #default="{ item: row }">
                <div class="chapter-grid-row" :style="{ '--chapter-cols': String(chapterColumns) }">
                  <template v-for="item in row.items" :key="item.chapterId">
                    <button
                      v-if="item.isDownloaded"
                      type="button"
                      class="chapter-item chapter-read-btn downloaded"
                      :disabled="store.isArchiving(store.pickedComic.id)"
                      @click="openChapterReader(item.chapterId)">
                      <span class="chapter-name">{{ item.chapterTitle }}</span>
                      <span class="chapter-state is-done" aria-label="已下载">
                        <JmIcon name="check" :size="13" />
                      </span>
                    </button>
                    <JmCheckbox
                      v-else
                      class="chapter-item"
                      :value="item.chapterId"
                      :disabled="localDownloadUnknown || isDownloading(item.state)"
                      :class="{
                        downloading: isDownloading(item.state),
                        'is-checked': checkedIdSet.has(item.chapterId),
                      }">
                      <span class="chapter-name">{{ item.chapterTitle }}</span>
                      <span v-if="isDownloading(item.state)" class="chapter-state is-active">
                        {{ item.state === 'Downloading' ? '下载中' : item.state === 'Paused' ? '暂停' : '排队' }}
                      </span>
                      <span v-else-if="item.state === 'Failed'" class="chapter-state is-failed">失败</span>
                    </JmCheckbox>
                  </template>
                </div>
              </template>
            </JmVirtualList>
          </JmCheckboxGroup>
        </div>
      </section>

      <!-- 手机端底部常驻悬浮操作坞：单手大拇指热区直达 -->
      <nav v-if="isPhone" class="chapter-bottom-dock">
        <div class="dock-left-actions">
          <FavoriteButton
            variant="icon"
            :comic-id="store.pickedComic.id"
            :initial-state="store.pickedComic.is_favorite"
            :initial-epoch="store.pickedComicFavoriteEpoch" />
          <button
            type="button"
            class="jm-icon-btn"
            title="刷新章节"
            aria-label="刷新章节"
            :disabled="refreshing"
            @click="refreshChapters">
            <JmIcon name="refresh" :size="18" :class="{ 'jm-spin': refreshing }" />
          </button>
          <button
            v-if="comicDownloaded && store.pickedComic.comicDownloadDir"
            type="button"
            class="jm-icon-btn"
            title="复制下载目录"
            aria-label="复制下载目录"
            @click="copyComicDownloadDir">
            <JmIcon name="folder-open" :size="18" />
          </button>
        </div>

        <div class="dock-cta-group">
          <button
            v-if="hasDownloadedChapter"
            type="button"
            class="dock-cta-btn is-read"
            :disabled="store.isArchiving(store.pickedComic.id)"
            @click="openFirstDownloadedChapterReader">
            <JmIcon name="book-open" :size="16" />
            <span>{{ hasReadingProgress ? '继续阅读' : '开始阅读' }}</span>
          </button>
          <button
            v-if="checkedIds.length > 0"
            type="button"
            class="dock-cta-btn is-download"
            :disabled="downloadingSelected"
            @click="downloadChapters">
            <JmIcon name="download" :size="16" />
            <span>{{ downloadingSelected ? '加入中…' : `下载 (${checkedIds.length})` }}</span>
          </button>
          <button
            v-else-if="!hasDownloadedChapter && !localDownloadUnknown"
            type="button"
            class="dock-cta-btn is-download"
            @click="toggleSelectAllUndownloaded">
            <JmIcon name="download" :size="16" />
            <span>全选下载</span>
          </button>
        </div>
      </nav>
    </template>
  </div>
</template>

<style scoped>
.chapter-pane-container {
  display: flex;
  height: 100%;
  flex-direction: column;
  overflow: hidden;
  background: var(--jm-bg);
}

.empty-chapter {
  height: 100%;
  background: var(--jm-surface);
}

/* 独立紧凑顶栏：不遮挡下方封面卡片 */
.chapter-topbar {
  display: flex;
  min-height: 50px;
  flex: 0 0 auto;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: calc(6px + var(--safe-top)) var(--jm-gutter) 6px;
  border-bottom: 1px solid var(--jm-line);
  background: var(--jm-surface);
}

.topbar-left,
.topbar-actions {
  display: flex;
  align-items: center;
  gap: 8px;
}

.chapter-back-btn {
  display: grid;
  width: var(--jm-icon-btn-size);
  height: var(--jm-icon-btn-size);
  flex: 0 0 auto;
  place-items: center;
  padding: 0;
  color: var(--jm-text);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-pill);
  background: var(--jm-sunken);
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.chapter-back-btn:hover {
  color: var(--jm-brand);
  border-color: var(--jm-brand-border);
  background: var(--jm-brand-soft);
}

.chapter-back-btn:active {
  transform: scale(0.93);
}

.comic-id-pill {
  flex: 0 0 auto;
  padding: 4px 10px;
  color: var(--jm-brand-text-deep);
  border: 1px solid var(--jm-brand-tint);
  border-radius: var(--jm-r-pill);
  background: var(--jm-brand-soft);
  font-size: var(--jm-fs-xs);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
  cursor: pointer;
  transition:
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.comic-id-pill:active {
  background: var(--jm-brand-tint);
  transform: scale(0.95);
}

/* 底部常驻悬浮下载/阅读操作坞 */
.chapter-bottom-dock {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 10px var(--jm-gutter) max(var(--safe-bottom), 10px);
  background: var(--jm-surface);
  border-top: 1px solid var(--jm-line);
  box-shadow: var(--jm-shadow-dock);
  z-index: 30;
}

.dock-left-actions {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  gap: 6px;
}

.dock-cta-group {
  display: flex;
  min-width: 0;
  flex: 1 1 auto;
  align-items: center;
  gap: 8px;
}

.tablet-cta-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 10px;
  margin-left: auto;
}

.dock-cta-btn {
  flex: 1;
  height: 40px;
  padding: 0 16px;
  border-radius: var(--jm-r-pill);
  border: 0;
  font-size: var(--jm-fs-sm);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  cursor: pointer;
  transition:
    opacity var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out),
    box-shadow var(--jm-dur-fast) var(--jm-ease-out);
}

.tablet-cta-row .dock-cta-btn {
  flex: 0 0 auto;
  min-width: 152px;
  height: 46px;
  padding: 0 20px;
  font-size: var(--jm-fs-body);
}

.dock-cta-btn:active:not(:disabled) {
  transform: scale(0.97);
}

.dock-cta-btn.is-read {
  background: var(--jm-brand);
  color: #fff;
  box-shadow: var(--jm-shadow-brand);
}

.dock-cta-btn.is-download {
  background: var(--jm-accent);
  color: #fff;
  box-shadow: var(--jm-accent-shadow);
}

.dock-cta-btn:disabled {
  opacity: 0.55;
  cursor: not-allowed;
  box-shadow: none;
}

/* 作品信息卡 */
.comic-meta-card {
  display: flex;
  flex: 0 0 auto;
  gap: 14px;
  margin: 10px var(--jm-gutter) 0;
  padding: 14px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-lg);
  background: var(--jm-surface);
  box-shadow: var(--jm-shadow-1);
}

.comic-meta-card.is-tablet {
  margin-top: 16px;
  padding: 20px 22px;
  gap: 20px;
}

.comic-meta-cover {
  width: 88px;
  flex: 0 0 auto;
  aspect-ratio: 3 / 4;
  border-radius: var(--jm-r-md);
  box-shadow: var(--jm-shadow-2);
  object-fit: cover;
}

.comic-meta-card.is-tablet .comic-meta-cover {
  width: 118px;
}

.comic-meta-cover-fallback {
  display: grid;
  color: var(--jm-text-4);
  place-items: center;
  background: var(--jm-sunken);
}

.meta-footer-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  margin-top: auto;
}

@supports not (aspect-ratio: 3 / 4) {
  .comic-meta-cover {
    height: 109px;
  }

  .comic-meta-card.is-tablet .comic-meta-cover {
    height: 157px;
  }
}

.comic-meta-info {
  display: flex;
  min-width: 0;
  flex: 1;
  flex-direction: column;
  gap: 8px;
}

.comic-meta-name {
  display: -webkit-box;
  margin: 0;
  overflow: hidden;
  color: var(--jm-text);
  font-size: var(--jm-fs-md);
  font-weight: 700;
  letter-spacing: -0.015em;
  line-height: 1.35;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 2;
}

.meta-tags {
  display: flex;
  max-height: 54px;
  flex-wrap: wrap;
  gap: 5px;
  overflow: hidden;
}

.tag-chip {
  height: 24px;
  padding: 0 9px;
  color: var(--jm-text-2);
  border: 0;
  border-radius: var(--jm-r-pill);
  background: var(--jm-sunken);
  font-size: var(--jm-fs-xs);
  font-weight: 500;
  white-space: nowrap;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.tag-chip:active {
  transform: scale(0.95);
}

.tag-chip.is-author {
  color: var(--jm-brand-text-deep);
  background: var(--jm-brand-soft);
}

.meta-stats-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 5px;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
}

.stats-item strong {
  color: var(--jm-text);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.archiving-tag {
  margin-left: 2px;
}

/* 章节列表 */
.chapters-section {
  display: flex;
  min-height: 0;
  flex: 1;
  flex-direction: column;
  margin: 10px var(--jm-gutter) 0;
  padding: 12px 10px 4px;
  border: 1px solid var(--jm-line);
  border-bottom: 0;
  border-radius: var(--jm-r-lg) var(--jm-r-lg) 0 0;
  background: var(--jm-surface);
}

.chapters-head {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 0 4px 10px;
}

.chapters-heading {
  color: var(--jm-text);
  font-size: var(--jm-fs-body);
  font-weight: 700;
}

.select-all-chip {
  height: 30px;
  padding: 0 12px;
  color: var(--jm-brand-text-deep);
  border: 1px solid var(--jm-brand-border);
  border-radius: var(--jm-r-pill);
  background: var(--jm-brand-soft);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
  white-space: nowrap;
  cursor: pointer;
  transition:
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.select-all-chip:active {
  transform: scale(0.96);
}

.selection-container {
  min-height: 0;
  flex: 1;
  overflow: hidden;
  user-select: none;
}

.chapter-list {
  height: 100%;
  padding-bottom: var(--safe-bottom);
}

.chapter-checkbox-group {
  display: block;
  height: 100%;
}

.chapter-grid-row {
  display: grid;
  grid-template-columns: repeat(var(--chapter-cols, 2), minmax(0, 1fr));
  gap: 8px;
  padding: 0 4px 8px;
  height: 50px;
  align-items: stretch;
}

/* 章节卡片：42px 高 + 8px 底部间距 = 50px 行高，与 CHAPTER_ROW_HEIGHT 对齐 */
.chapter-item {
  display: flex;
  width: 100%;
  min-width: 0;
  height: 42px;
  align-items: center;
  gap: 8px;
  padding: 0 11px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-sm);
  background: var(--jm-surface);
  transition:
    background-color 140ms ease,
    border-color 140ms ease;
}

.chapter-item:hover {
  border-color: var(--jm-line-strong);
  background: var(--jm-sunken) !important;
}

.chapter-item.is-checked {
  border-color: var(--jm-brand);
  background: var(--jm-brand-soft) !important;
}

/* 已下载用晴蓝（#00AEEC），避免与「选中」的樱粉（#FB7299）混淆 */
.chapter-read-btn {
  width: 100%;
  background: transparent;
  text-align: left;
  font: inherit;
}

.chapter-read-btn:disabled {
  opacity: 0.6;
  cursor: not-allowed;
}

.selection-container .downloaded {
  border-color: var(--jm-accent-border);
  background-color: var(--jm-accent-soft) !important;
  cursor: pointer;
}

.selection-container .downloaded .chapter-name {
  color: var(--jm-accent);
  font-weight: 600;
}

.selection-container .downloading {
  border-color: var(--jm-accent-border);
  background-color: var(--jm-accent-soft) !important;
}

.selection-container .downloading.is-disabled {
  opacity: 0.86;
}

.chapter-name {
  min-width: 0;
  flex: 1;
  overflow: hidden;
  color: var(--jm-text);
  font-size: 12.5px;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.chapter-state {
  flex: 0 0 auto;
  padding: 1px 7px;
  border-radius: var(--jm-r-pill);
  font-size: var(--jm-fs-2xs);
  font-weight: 700;
  white-space: nowrap;
}

.chapter-state.is-done {
  display: grid;
  width: 22px;
  height: 22px;
  padding: 0;
  place-items: center;
  color: var(--jm-accent-deep);
  background: transparent;
}

.chapter-state.is-active {
  color: var(--jm-brand-text-deep);
  background: var(--jm-brand-soft);
}

.chapter-state.is-failed {
  color: var(--jm-danger);
  background: var(--jm-danger-soft);
}

:deep(.jm-ui-checkbox__box) {
  width: 17px;
  height: 17px;
  flex: 0 0 auto;
  border-radius: 5px;
}

:deep(.jm-ui-checkbox__label) {
  display: flex;
  min-width: 0;
  flex: 1;
  align-items: center;
  gap: 8px;
}

@media (max-width: 640px) {
  .comic-meta-card {
    padding: 12px;
    gap: 12px;
  }

  .comic-meta-cover {
    width: 70px;
  }

  @supports not (aspect-ratio: 3 / 4) {
    .comic-meta-cover {
      height: 93px;
    }
  }

  .comic-meta-name {
    font-size: 14.5px;
  }

  .chapters-section {
    margin-top: 10px;
  }
}
</style>
