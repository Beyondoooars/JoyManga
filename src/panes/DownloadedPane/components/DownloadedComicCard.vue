<script setup lang="ts">
import { type ArchiveStage, type Comic, commands } from '../../../bindings.ts'
import { useStore } from '../../../store.ts'
import JmIcon from '../../../components/JmIcon.vue'
import { computed, onDeactivated, onUnmounted, ref, watch } from 'vue'
import { type ActionSheetOption, useMessage } from '../../../ui/index.ts'
import { isMergeableComic, localChapters } from '../../../utils/mergeableComics.ts'
import { formatCommandError, getErrorMessage } from '../../../utils/errors.ts'
import { useOnlineComicCover } from '../../../composables/useOnlineImage.ts'
import { libraryTagPillStyle } from '../../../utils/libraryTags.ts'
import { failureKindLabels } from '../../../utils/downloadProgress.ts'
import { copyPathWithToast } from '../../../utils/clipboard.ts'
import { useLongPress } from '../../../composables/useLongPress.ts'
import { registerBackHandler } from '../../../composables/useAndroidBack.ts'

const store = useStore()
const message = useMessage()
const progress = computed(() => store.readingState.progress[String(props.comic.id)])
const customTags = computed(() => store.getComicTags(props.comic.id))
const visibleTags = computed(() => customTags.value.slice(0, 2))
const overflowTagCount = computed(() => Math.max(0, customTags.value.length - 2))
const downloadedChapters = computed(() => localChapters(props.comic).length)
const percent = computed(() => {
  const value = progress.value
  if (!value || value.totalPages <= 0) return 0
  return Math.min(100, Math.max(1, Math.round((value.page / value.totalPages) * 100)))
})
const archivingInfo = computed(() => store.archivingComics.get(props.comic.id))
const archiving = computed(() => archivingInfo.value !== undefined)
const archiveFailure = computed(() => store.archiveFailure(props.comic.id))

const archiveStageLabels: Record<ArchiveStage, string> = {
  collecting: '收集章节',
  sorting: '排序',
  packing: '打包',
  finalizing: '收尾',
  cleaning: '清理原文件',
}

const archivingLabel = computed(() => {
  const info = archivingInfo.value
  if (!info) return ''
  if (info.total <= 0) return '整理中'
  return `整理 ${Math.min(100, Math.round((info.current / info.total) * 100))}%`
})

const archivingTitle = computed(() => {
  const info = archivingInfo.value
  if (!info) return ''
  const stage = archiveStageLabels[info.stage]
  return info.total > 0 ? `${stage} ${info.current}/${info.total}` : stage
})

const archiveFailureTitle = computed(() => {
  const failure = archiveFailure.value
  return failure ? `${failureKindLabels[failure.kind]}：${failure.message}` : ''
})

const props = defineProps<{
  comic: Comic
  libraryRoot: string | undefined
  checked: boolean
  selectionMode: boolean
  menuCloseNonce?: number
}>()

const {
  src: coverSrc,
  failed: coverFailed,
  onError: handleCoverError,
} = useOnlineComicCover({
  comicId: () => props.comic.id,
  localCoverData: () => props.comic.localCoverData,
})

const emit = defineEmits<{
  'toggle-check': [comic: Comic]
  'long-press': [comic: Comic]
  'edit-tags': [comic: Comic]
  delete: [comic: Comic]
}>()

function pickComic() {
  if (props.comic.id < 0) {
    openReader()
    return
  }
  store.showComic(props.comic)
  void store.probeComicFavorite(props.comic.id)
}

function openReader() {
  if (archiving.value) {
    message.warning('正在整合 CBZ，完成后即可阅读')
    return
  }
  store.continueReading(props.comic)
}

function onCoverClick() {
  if (props.selectionMode) {
    emit('toggle-check', props.comic)
    return
  }
  openReader()
}

// 长按进入选择：移动端没有右键，长按是进入批量操作的唯一入口。
const { startPress, movePress, endPress, consumeLongPressClick } = useLongPress({
  onLongPress: () => emit('long-press', props.comic),
})

// ── 更多菜单：封面墙省掉了原来的整行按钮，用右上角一个 ⋯ 把
//「复制目录 / 整理 / 选择」收进去。
const menuOpen = ref(false)
const menuX = ref(0)
const menuY = ref(0)
const merging = ref(false)
let mergeMenuTarget: { comicId: number; root: string; epoch: number } | undefined
let unregisterMenuBack: (() => void) | undefined
let detachMenuViewportListeners: (() => void) | undefined

function closeMenuOnViewportChange(event?: Event) {
  if (
    event?.target instanceof Node &&
    typeof Element !== 'undefined' &&
    event.target instanceof Element &&
    event.target.closest('.jm-ui-sheet, .jm-ui-popover')
  ) {
    return
  }
  if (menuOpen.value) menuOpen.value = false
}

function detachMenuListeners() {
  unregisterMenuBack?.()
  unregisterMenuBack = undefined
  detachMenuViewportListeners?.()
  detachMenuViewportListeners = undefined
}

watch(
  () => props.menuCloseNonce,
  () => {
    if (menuOpen.value) menuOpen.value = false
  },
)

watch(menuOpen, (open) => {
  detachMenuListeners()
  if (open) {
    unregisterMenuBack = registerBackHandler(() => {
      if (!menuOpen.value) return false
      menuOpen.value = false
      return true
    }, 30)
    if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
      window.addEventListener('scroll', closeMenuOnViewportChange, { capture: true, passive: true })
      window.addEventListener('resize', closeMenuOnViewportChange, { passive: true })
      detachMenuViewportListeners = () => {
        window.removeEventListener('scroll', closeMenuOnViewportChange, { capture: true })
        window.removeEventListener('resize', closeMenuOnViewportChange)
      }
    }
  }
})

onDeactivated(() => {
  menuOpen.value = false
  detachMenuListeners()
})
onUnmounted(detachMenuListeners)

const menuOptions = computed<ActionSheetOption[]>(() => [
  { label: '编辑标签', key: 'tags', icon: 'tag' },
  { label: '复制下载目录', key: 'dir', icon: 'folder-open' },
  ...(isMergeableComic(props.comic)
    ? [
        {
          label: archiving.value ? '正在整理…' : '整理为整本 CBZ',
          key: 'merge',
          disabled: archiving.value || merging.value,
          icon: 'archive' as const,
        },
      ]
    : []),
  { label: '选择', key: 'select', icon: 'check' },
  {
    label: '删除',
    key: 'delete',
    icon: 'trash',
    danger: true,
  },
])

function openMenu(event: MouseEvent) {
  event.stopPropagation()
  mergeMenuTarget =
    props.libraryRoot === undefined
      ? undefined
      : {
          comicId: props.comic.id,
          root: props.libraryRoot,
          epoch: store.downloadedLibraryResetEpoch,
        }
  // bottom-end：x 是菜单右边缘的锚点，贴着 ⋯ 按钮右侧展开
  const rect = (event.currentTarget as HTMLElement).getBoundingClientRect()
  menuX.value = rect.right + 4
  menuY.value = rect.bottom + 6
  menuOpen.value = true
}

async function handleMenu(key: string) {
  if (!menuOpen.value) return
  const target = mergeMenuTarget
  mergeMenuTarget = undefined
  menuOpen.value = false
  if (key === 'tags') {
    emit('edit-tags', props.comic)
    return
  }
  if (key === 'select') {
    emit('long-press', props.comic)
    return
  }
  if (key === 'delete') {
    emit('delete', props.comic)
    return
  }
  if (key === 'merge') {
    await handleMergeCbz(target)
    return
  }
  await copyComicDownloadDir()
}

async function copyComicDownloadDir() {
  const dir = props.comic.comicDownloadDir
  if (!dir) return
  await copyPathWithToast(dir, message)
}

async function handleMergeCbz(target: typeof mergeMenuTarget) {
  if (
    !target ||
    target.root !== props.libraryRoot ||
    target.comicId !== props.comic.id ||
    target.epoch !== store.downloadedLibraryResetEpoch
  ) {
    message.warning('书库位置已变化，请重新选择要整理的漫画')
    return
  }
  if (merging.value || !isMergeableComic(props.comic) || archiving.value) return
  merging.value = true
  try {
    const result = await commands.promoteComicArchive(target.comicId, 'merge', target.root)
    if (target.epoch !== store.downloadedLibraryResetEpoch || target.root !== props.libraryRoot) return
    if (result.status === 'error') message.error(`整理失败：${formatCommandError(result.error)}`)
    else message.success('已开始整理；完成后分话文件自动清理')
  } catch (error) {
    message.error(`整理失败：${getErrorMessage(error)}`)
  } finally {
    merging.value = false
  }
}
</script>

<template>
  <article class="library-tile" :class="{ 'is-selected': checked }">
    <button
      type="button"
      class="tile-cover"
      :aria-label="
        selectionMode
          ? `选择《${comic.name}》`
          : archiving
            ? `《${comic.name}》正在整合`
            : archiveFailure
              ? `《${comic.name}》整合失败`
              : `阅读《${comic.name}》`
      "
      @click.capture="consumeLongPressClick"
      @click="onCoverClick"
      @pointerdown="startPress"
      @pointermove="movePress"
      @pointerup="endPress"
      @pointerleave="endPress"
      @pointercancel="endPress">
      <img
        v-if="!coverFailed && (comic.localCoverData || comic.id > 0)"
        class="tile-img"
        :src="coverSrc"
        :alt="comic.name"
        :draggable="false"
        loading="lazy"
        referrerpolicy="no-referrer"
        @error="handleCoverError" />
      <span v-else class="tile-placeholder">
        <JmIcon name="image" :size="24" variant="duotone" />
      </span>

      <span v-if="selectionMode" class="tile-check" :class="{ 'is-on': checked }" aria-hidden="true"></span>

      <span v-if="comic.id < 0" class="tile-origin">导入</span>
      <span v-if="archiving" class="tile-archiving" :title="archivingTitle">{{ archivingLabel }}</span>
      <span v-else-if="archiveFailure" class="tile-archiving is-failed" :title="archiveFailureTitle">整理失败</span>

      <span v-if="progress" class="tile-progress" aria-hidden="true">
        <span :style="{ width: `${percent}%` }"></span>
      </span>
    </button>

    <div class="tile-foot">
      <div class="tile-copy">
        <button type="button" class="tile-title" :title="comic.name" @click="pickComic">{{ comic.name }}</button>
        <div class="tile-meta">
          <span>{{ downloadedChapters }} 话</span>
          <span v-if="progress" class="tile-read">· {{ percent }}%</span>
        </div>
        <div v-if="visibleTags.length > 0" class="tile-tags" aria-label="自定义标签">
          <span
            v-for="tag in visibleTags"
            :key="tag.id"
            class="tile-tag-pill"
            :style="libraryTagPillStyle(tag.color)"
            :title="tag.name">
            <i class="tile-tag-dot" aria-hidden="true"></i>
            <span class="jm-truncate">{{ tag.name }}</span>
          </span>
          <span v-if="overflowTagCount > 0" class="tile-tag-more">+{{ overflowTagCount }}</span>
        </div>
      </div>
      <button
        v-if="!selectionMode"
        type="button"
        class="tile-more"
        aria-label="更多操作"
        title="更多操作"
        @click="openMenu">
        <JmIcon name="more" :size="17" />
      </button>
    </div>

    <JmActionSheet
      v-model:show="menuOpen"
      :title="comic.name"
      :options="menuOptions"
      placement="bottom-end"
      :x="menuX"
      :y="menuY"
      @select="handleMenu"
      @clickoutside="menuOpen = false" />
  </article>
</template>

<style scoped>
.library-tile {
  display: flex;
  min-width: 0;
  flex-direction: column;
  gap: 7px;
}

.tile-cover {
  position: relative;
  display: block;
  width: 100%;
  padding: 0;
  overflow: hidden;
  aspect-ratio: 3 / 4;
  border: 1.5px solid transparent;
  border-radius: var(--jm-r-md);
  background: var(--jm-sunken);
  box-shadow: var(--jm-shadow-1);
  cursor: pointer;
  transition:
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out),
    box-shadow var(--jm-dur-fast) var(--jm-ease-out);
  -webkit-tap-highlight-color: transparent;
  touch-action: pan-y;
}

.tile-cover:active {
  transform: scale(0.985);
}

.library-tile.is-selected .tile-cover {
  border-color: var(--jm-brand);
  box-shadow: 0 0 0 2px var(--jm-brand-tint);
}

.tile-img {
  display: block;
  width: 100%;
  height: 100%;
  object-fit: cover;
  user-select: none;
  transition: transform var(--jm-dur-slow) var(--jm-ease-out);
}

@media (hover: hover) {
  .library-tile:hover .tile-img {
    transform: scale(1.04);
  }
}

.tile-placeholder {
  display: grid;
  width: 100%;
  height: 100%;
  color: var(--jm-text-4);
  place-items: center;
  background: var(--jm-sunken);
}

@supports not (aspect-ratio: 3 / 4) {
  .tile-cover::before {
    content: '';
    display: block;
    padding-top: 133.3333%;
  }

  .tile-img,
  .tile-placeholder {
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    left: 0;
  }
}

.tile-check {
  position: absolute;
  top: 7px;
  left: 7px;
  display: grid;
  width: 22px;
  height: 22px;
  color: transparent;
  place-items: center;
  border: 1.5px solid rgba(255, 255, 255, 0.92);
  border-radius: var(--jm-r-pill);
  background: rgba(23, 24, 28, 0.32);
  backdrop-filter: blur(4px);
}

.tile-check.is-on {
  border-color: var(--jm-brand);
  background: var(--jm-brand);
}

.tile-check.is-on::after {
  content: '';
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: #fff;
}

.tile-origin,
.tile-archiving {
  position: absolute;
  top: 7px;
  right: 7px;
  padding: 2px 7px;
  color: #fff;
  border-radius: var(--jm-r-pill);
  font-size: var(--jm-fs-2xs);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
  backdrop-filter: blur(4px);
}

.tile-origin {
  background: rgba(0, 174, 236, 0.86);
}

.tile-archiving {
  background: rgba(217, 131, 0, 0.9);
}

.tile-archiving.is-failed {
  background: rgba(222, 59, 59, 0.9);
}

/* 阅读进度：贴着封面底边，粉色只在有进度时出现 */
.tile-progress {
  position: absolute;
  right: 0;
  bottom: 0;
  left: 0;
  height: 3px;
  background: rgba(23, 24, 28, 0.28);
}

.tile-progress span {
  display: block;
  height: 100%;
  border-radius: 0 2px 2px 0;
  background: var(--jm-brand);
  transition: width var(--jm-dur-slow) var(--jm-ease-out);
}

.tile-foot {
  display: flex;
  min-width: 0;
  align-items: flex-start;
  gap: 2px;
}

.tile-copy {
  display: flex;
  min-width: 0;
  flex: 1;
  flex-direction: column;
  gap: 3px;
}

/* 更多操作：28px 视觉、触屏 38px 热区 */
.tile-more {
  display: grid;
  width: 28px;
  height: 28px;
  flex: 0 0 auto;
  margin: -1px -5px 0 0;
  place-items: center;
  color: var(--jm-text-3);
  border: 0;
  border-radius: var(--jm-r-sm);
  background: transparent;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.tile-more:hover {
  color: var(--jm-brand);
  background: var(--jm-brand-soft);
}

.tile-more:active {
  transform: scale(0.92);
}

.tile-more:focus-visible {
  outline: 2px solid var(--jm-brand);
  outline-offset: -2px;
}

.tile-title {
  display: -webkit-box;
  padding: 0 1px;
  overflow: hidden;
  color: var(--jm-text);
  border: 0;
  background: none;
  font-size: 13px;
  font-weight: 600;
  line-height: 1.36;
  letter-spacing: -0.005em;
  text-align: left;
  cursor: pointer;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 2;
  min-height: 2.72em;
}

.tile-title:active,
.library-tile.is-selected .tile-title {
  color: var(--jm-brand);
}

.tile-meta {
  display: flex;
  align-items: center;
  gap: 3px;
  padding: 0 1px;
  overflow: hidden;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}

.tile-read {
  color: var(--jm-brand);
  font-variant-numeric: tabular-nums;
  font-weight: 600;
}

.tile-tags {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 4px;
  margin-top: 2px;
}

.tile-tag-pill {
  display: inline-flex;
  max-width: 100%;
  align-items: center;
  gap: 3px;
  padding: 1px 6px;
  color: var(--tag-text);
  border: 1px solid var(--tag-border);
  border-radius: var(--jm-r-pill);
  background: var(--tag-bg);
  font-size: 10px;
  font-weight: 600;
  line-height: 1.45;
}

.tile-tag-dot {
  width: 5px;
  height: 5px;
  flex: 0 0 auto;
  border-radius: 50%;
  background: var(--tag-dot);
}

.tile-tag-more {
  padding: 1px 5px;
  color: var(--jm-text-3);
  border-radius: var(--jm-r-pill);
  background: var(--jm-sunken);
  font-size: 10px;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}

@media (pointer: coarse) {
  .tile-check {
    width: 24px;
    height: 24px;
  }

  .tile-more {
    width: 38px;
    height: 38px;
    margin: -5px -7px -5px 0;
  }
}
</style>
