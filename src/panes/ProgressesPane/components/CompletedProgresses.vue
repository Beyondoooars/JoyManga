<script setup lang="ts">
import { groupTransfers } from '../../../utils/transferGroups.ts'
import TransferGroupRow from './TransferGroupRow.vue'
import { computed } from 'vue'
import { useStore } from '../../../store.ts'
import { type TransferComic } from '../../../bindings.ts'
import { copyPathWithToast } from '../../../utils/clipboard.ts'
import JmIcon from '../../../components/JmIcon.vue'
import { useMessage } from '../../../ui/index.ts'

const store = useStore()
const message = useMessage()

const groups = computed(() => groupTransfers(store.libraryProgresses, 'completed'))
const chapterCount = computed(() => groups.value.reduce((sum, group) => sum + group.completed, 0))

function clearCompleted() {
  store.clearCompletedProgresses()
}

function normalizeDirPrefix(dir: string | undefined | null): string {
  return (dir ?? '').trim().replace(/\\/g, '/').replace(/\/+$/, '')
}

function isInCurrentLibrary(comic: TransferComic): boolean {
  const currentRoot = normalizeDirPrefix(store.authoritativeConfig?.downloadDir ?? store.config?.downloadDir)
  const comicDir = normalizeDirPrefix(comic.comicDownloadDir)
  if (!currentRoot || !comicDir) return true
  return comicDir === currentRoot
}

function openReader(comic: TransferComic, chapterId: number) {
  if (!isInCurrentLibrary(comic)) {
    message.warning('该漫画保存在其他书库目录，请切回对应目录后再打开阅读')
    return
  }
  if (store.isArchiving(comic.id)) {
    message.warning('正在整合 CBZ，完成后即可阅读')
    return
  }
  store.openReader(comic.id, chapterId, comic.name)
}

async function showComicDir(comic: TransferComic) {
  const dir = comic.comicDownloadDir
  if (!dir) return
  await copyPathWithToast(dir, message, '已复制下载目录到剪贴板')
}
</script>

<template>
  <div class="completed-pane">
    <div v-if="chapterCount === 0" class="jm-empty transfer-empty">
      <div class="jm-empty-icon is-muted"><JmIcon name="circle-check" :size="28" variant="duotone" /></div>
      <strong>暂无完成记录</strong>
    </div>

    <template v-else>
      <div class="completed-head">
        <span>{{ chapterCount }} 话</span>
        <button type="button" class="clear-btn" @click="clearCompleted">
          <JmIcon name="trash" :size="13" />
          清空
        </button>
      </div>

      <div class="completed-list">
        <TransferGroupRow v-for="group in groups" :key="group.comicId" :group="group" completed-tab>
          <template #default="{ entries }">
            <div v-for="[chapterId, { comic, chapterInfo }] in entries" :key="chapterId" class="completed-card">
              <div class="completed-copy">
                <strong :title="chapterInfo.chapterTitle">{{ chapterInfo.chapterTitle }}</strong>
              </div>
              <div class="completed-actions">
                <button
                  type="button"
                  class="row-action is-brand"
                  :disabled="!isInCurrentLibrary(comic)"
                  :title="isInCurrentLibrary(comic) ? undefined : '该漫画保存在其他书库目录'"
                  :aria-label="`阅读 ${comic.name} ${chapterInfo.chapterTitle}`"
                  @click="openReader(comic, chapterInfo.chapterId)">
                  <JmIcon name="book-open" :size="17" />
                </button>
                <button
                  v-if="comic.comicDownloadDir"
                  type="button"
                  class="row-action"
                  aria-label="复制下载目录"
                  title="复制下载目录"
                  @click="showComicDir(comic)">
                  <JmIcon name="folder-open" :size="17" />
                </button>
              </div>
            </div>
          </template>
        </TransferGroupRow>
      </div>
    </template>
  </div>
</template>

<style scoped>
.completed-pane {
  height: 100%;
  overflow-y: auto;
  padding: 12px var(--jm-gutter) calc(24px + var(--safe-bottom));
}

.transfer-empty {
  min-height: 260px;
}

.completed-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding-bottom: 10px;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
  font-variant-numeric: tabular-nums;
}

.clear-btn {
  display: inline-flex;
  height: 32px;
  align-items: center;
  gap: 4px;
  padding: 0 12px;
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

.clear-btn:hover {
  color: var(--jm-danger);
  border-color: var(--jm-danger-border);
  background: var(--jm-danger-soft);
}

.clear-btn:active {
  transform: scale(0.95);
}

.completed-list {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: 10px;
  align-items: start;
}

@media (min-width: 1024px) and (min-height: 500px) {
  .completed-list {
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 14px;
  }
}

.completed-card {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 10px 12px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-md);
  background: var(--jm-surface);
}

.completed-copy {
  display: flex;
  min-width: 0;
  flex: 1;
  flex-direction: column;
  gap: 2px;
}

.completed-copy strong {
  overflow: hidden;
  color: var(--jm-text);
  font-size: var(--jm-fs-sm);
  font-weight: 600;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.completed-actions {
  display: flex;
  flex: 0 0 auto;
  gap: 4px;
}

.row-action {
  display: grid;
  width: 34px;
  height: 34px;
  place-items: center;
  padding: 0;
  color: var(--jm-text-2);
  border: 0;
  border-radius: var(--jm-r-sm);
  background: var(--jm-sunken);
  cursor: pointer;
  transition:
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.row-action:active {
  transform: scale(0.92);
}

.row-action.is-brand {
  color: var(--jm-brand);
  background: var(--jm-brand-soft);
}

@media (pointer: coarse) {
  .row-action {
    width: 40px;
    height: 40px;
  }
}
</style>
