<script setup lang="ts">
import { computed, onBeforeUnmount, onDeactivated, ref } from 'vue'
import { commands } from '../bindings.ts'
import JmIcon from './JmIcon.vue'
import { useStore } from '../store.ts'
import { useBackHandler } from '../composables/useAndroidBack.ts'
import { formatCommandError, getErrorMessage } from '../utils/errors.ts'
import {
  checkFavoriteUpdates,
  favoriteChapterKey,
  favoriteUpdateKey,
  readFavoriteUpdates,
  type FavoriteUpdateSnapshot,
} from '../utils/favoriteUpdates.ts'

const props = defineProps<{ uid: string; folderId: number; label: string; epoch: number; disabled: boolean }>()
const store = useStore()
const opened = ref(false)
const busy = ref(false)
const invalidRecord = ref(false)
const status = ref('')
const failure = ref('')
const snapshot = ref<FavoriteUpdateSnapshot | null>(null)
const selected = ref<string[]>([])
const pendingBooks = computed(() =>
  Object.entries(snapshot.value?.books ?? {}).filter(([, book]) => book.pending.length > 0),
)
let generation = 0

function close() {
  generation++
  opened.value = false
  busy.value = false
  selected.value = []
}
useBackHandler(() => {
  if (!opened.value || store.currentTabName !== 'favorite') return false
  close()
  return true
}, 60)
onDeactivated(close)
onBeforeUnmount(close)

function current(token: number) {
  return (
    opened.value && token === generation && props.uid === store.userProfile?.uid && props.epoch === store.sessionEpoch
  )
}
function save(next: FavoriteUpdateSnapshot) {
  localStorage.setItem(favoriteUpdateKey(props.uid, props.folderId), JSON.stringify(next))
  snapshot.value = next
}

function saveBestEffort(next: FavoriteUpdateSnapshot) {
  try {
    save(next)
  } catch (e) {
    snapshot.value = next
    console.error('保存收藏新话记录失败', e)
  }
}

function open() {
  if (props.disabled) return
  opened.value = true
  failure.value = ''
  status.value = ''
  invalidRecord.value = false
  snapshot.value = null
  try {
    snapshot.value = readFavoriteUpdates(localStorage.getItem(favoriteUpdateKey(props.uid, props.folderId)))
  } catch (e) {
    invalidRecord.value = true
    failure.value = getErrorMessage(e)
    return
  }
  void check()
}

async function loadBook(id: number) {
  const result = await commands.getComic(id)
  if (result.status === 'error') throw new Error(formatCommandError(result.error))
  if (result.data.id !== id) throw new Error(`作品 ${id} 的详情不匹配。`)
  return result.data
}

async function check() {
  if (busy.value) return
  const token = ++generation
  const revision = store.favoriteRevision
  const previous = snapshot.value
  busy.value = true
  failure.value = ''
  selected.value = []
  status.value = '读取中…'
  try {
    const next = await checkFavoriteUpdates(
      previous,
      async (page) => {
        const result = await commands.getFavoriteFolder(props.folderId, page, 'FavoriteTime')
        if (result.status === 'error') throw new Error(formatCommandError(result.error))
        return result.data
      },
      loadBook,
      () => {
        if (!current(token) || store.favoriteRevision !== revision) throw new Error('收藏夹已变化，请重新检查。')
      },
      (done, total) => {
        status.value = `检查中 ${done} / ${total}`
      },
    )
    if (!current(token)) return
    saveBestEffort(next)
    invalidRecord.value = false
    status.value = previous ? '' : '已记录当前章节'
  } catch (e) {
    if (current(token)) {
      failure.value = getErrorMessage(e)
      status.value = ''
    }
  } finally {
    if (current(token)) busy.value = false
  }
}

async function enqueue() {
  if (busy.value || !snapshot.value || !selected.value.length) return
  const token = ++generation
  const rootEpoch = store.downloadedLibraryResetEpoch
  const chosen = new Set(selected.value)
  let added = 0
  let existing = 0
  const errors: string[] = []
  busy.value = true
  failure.value = ''
  try {
    for (const [key, book] of pendingBooks.value) {
      const wanted = book.pending.filter((item) => chosen.has(favoriteChapterKey(key, item.id)))
      if (!wanted.length) continue
      let comic: Awaited<ReturnType<typeof loadBook>>
      try {
        comic = await loadBook(Number(key))
        if (!current(token)) return
        if (comic.isDownloaded == null) throw new Error('书库状态未知，请重新检查书库。')
      } catch (e) {
        if (!current(token)) return
        errors.push(`${book.title}：${getErrorMessage(e)}`)
        continue
      }
      if (rootEpoch !== store.downloadedLibraryResetEpoch) throw new Error('书库位置已变化，请重新检查书库。')
      for (const item of wanted) {
        if (!current(token)) return
        if (rootEpoch !== store.downloadedLibraryResetEpoch) throw new Error('书库位置已变化，请重新检查书库。')
        const chapter = comic.chapterInfos.find((part) => part.chapterId === item.id)
        if (!chapter) {
          errors.push(`${book.title} · ${item.title} 已从目录移除，请重新检查。`)
          continue
        }
        const task = store.progresses.get(item.id)
        const currentRoot = store.authoritativeConfig?.downloadDir
        const queued =
          currentRoot !== undefined &&
          task?.comic.comicDownloadDir === currentRoot &&
          (task.state === 'Pending' || task.state === 'Downloading' || task.state === 'Paused')
        if (!chapter.isDownloaded && queued && task.comic.id !== comic.id) {
          errors.push(`${book.title} · ${item.title} 的章节编号正在另一部作品的队列中，请稍后重试。`)
          continue
        }
        if (chapter.isDownloaded || queued) {
          existing++
        } else {
          try {
            const result = await commands.createDownloadTask(comic, item.id, 'merge', currentRoot ?? '')
            if (result.status === 'error') throw new Error(formatCommandError(result.error))
            added++
          } catch (e) {
            errors.push(`${book.title} · ${item.title}：${getErrorMessage(e)}`)
            continue
          }
        }
        if (!current(token)) return
        const old = snapshot.value!
        const updated = { ...old.books[key], pending: old.books[key].pending.filter((part) => part.id !== item.id) }
        saveBestEffort({ ...old, books: { ...old.books, [key]: updated } })
        selected.value = selected.value.filter((id) => id !== favoriteChapterKey(key, item.id))
      }
    }
  } catch (e) {
    errors.push(getErrorMessage(e))
  } finally {
    if (current(token)) {
      busy.value = false
      status.value = existing > 0 ? `已加入 ${added} 话 · 跳过 ${existing} 话` : `已加入 ${added} 话`
      failure.value = errors.join('；')
    }
  }
}
</script>

<template>
  <button type="button" class="updates-entry" :disabled="disabled" @click="open">
    <JmIcon name="sparkle" :size="15" variant="duotone" aria-hidden="true" />
    <span>查看新话</span>
  </button>
  <Teleport to="body">
    <div v-if="opened" class="updates-backdrop" @click.self="close" @keydown.esc.stop="close">
      <section class="updates-sheet" role="dialog" aria-modal="true" :aria-label="`${label}的新话`">
        <header class="updates-header">
          <div class="updates-heading">
            <JmIcon name="sparkle" :size="18" variant="duotone" class="updates-heading-icon" />
            <h2>{{ label }} · 新话</h2>
          </div>
          <button type="button" class="updates-close" aria-label="关闭" @click="close">
            <JmIcon name="close" :size="18" aria-hidden="true" />
          </button>
        </header>

        <p v-if="status" class="updates-status" role="status">
          <JmIcon v-if="busy" name="refresh" :size="14" class="jm-spin" />
          <span>{{ status }}</span>
        </p>
        <p v-if="failure" class="updates-error" role="alert">{{ failure }}</p>

        <div v-if="pendingBooks.length" class="updates-list jm-scroll">
          <section v-for="[id, book] in pendingBooks" :key="id" class="updates-book">
            <strong class="updates-book-title">{{ book.title }}</strong>
            <label
              v-for="chapter in book.pending"
              :key="chapter.id"
              class="updates-chapter"
              :class="{ 'is-checked': selected.includes(favoriteChapterKey(id, chapter.id)) }">
              <input
                v-model="selected"
                type="checkbox"
                class="updates-check-input"
                :value="favoriteChapterKey(id, chapter.id)"
                :disabled="busy" />
              <span class="updates-check-box" aria-hidden="true">
                <JmIcon v-if="selected.includes(favoriteChapterKey(id, chapter.id))" name="check" :size="13" />
              </span>
              <span class="updates-chapter-title">{{ chapter.title }}</span>
            </label>
          </section>
        </div>
        <div v-else-if="!busy && snapshot && !failure" class="updates-empty">
          <JmIcon name="circle-check" :size="22" variant="duotone" />
          <span>暂无新话</span>
        </div>

        <footer class="updates-footer">
          <button type="button" class="jm-btn" :disabled="busy" @click="check">
            <JmIcon name="refresh" :size="16" :class="{ 'jm-spin': busy }" />
            {{ invalidRecord ? '重置记录' : '刷新' }}
          </button>
          <button
            v-if="pendingBooks.length"
            type="button"
            class="jm-btn is-primary"
            :disabled="busy || !selected.length"
            @click="enqueue">
            <JmIcon name="download" :size="16" />
            下载所选 ({{ selected.length }})
          </button>
        </footer>
      </section>
    </div>
  </Teleport>
</template>

<style scoped>
.updates-entry {
  display: inline-flex;
  height: 32px;
  flex-shrink: 0;
  align-items: center;
  gap: 4px;
  padding: 0 11px;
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
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.updates-entry:hover:not(:disabled) {
  background: var(--jm-brand-tint);
}

.updates-entry:active:not(:disabled) {
  transform: scale(0.96);
}

.updates-entry:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}

.updates-backdrop {
  position: fixed;
  top: 0;
  right: 0;
  bottom: 0;
  left: 0;
  z-index: 1700;
  background: var(--jm-backdrop);
  display: flex;
  align-items: flex-end;
  justify-content: center;
  animation: updates-fade-in var(--jm-dur-base) var(--jm-ease-out);
}

.updates-sheet {
  width: min(100%, 600px);
  max-height: 82vh;
  max-height: 82dvh;
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding: 14px 16px calc(16px + var(--safe-bottom));
  background: var(--jm-surface);
  border: 1px solid var(--jm-line);
  border-bottom: 0;
  border-radius: var(--jm-r-xl) var(--jm-r-xl) 0 0;
  box-shadow: var(--jm-shadow-modal);
  color: var(--jm-text);
  animation: updates-sheet-in var(--jm-dur-slow) var(--jm-ease-out);
}

@keyframes updates-fade-in {
  from {
    opacity: 0;
  }
}

@keyframes updates-sheet-in {
  from {
    opacity: 0;
    transform: translateY(24px);
  }
}

.updates-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding-bottom: 10px;
  border-bottom: 1px solid var(--jm-line);
}

.updates-heading {
  display: flex;
  min-width: 0;
  align-items: center;
  gap: 8px;
}

.updates-heading-icon {
  flex: 0 0 auto;
  color: var(--jm-brand);
}

.updates-header h2 {
  margin: 0;
  overflow: hidden;
  font-size: var(--jm-fs-title);
  font-weight: 700;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.updates-close {
  display: grid;
  width: 36px;
  height: 36px;
  flex: 0 0 auto;
  padding: 0;
  place-items: center;
  color: var(--jm-text-2);
  border: 0;
  border-radius: var(--jm-r-sm);
  background: transparent;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.updates-close:hover {
  color: var(--jm-brand);
  background: var(--jm-brand-soft);
}

.updates-close:active {
  transform: scale(0.93);
}

.updates-status {
  display: flex;
  align-items: center;
  gap: 6px;
  margin: 0;
  padding: 8px 12px;
  color: var(--jm-text-2);
  border-radius: var(--jm-r-sm);
  background: var(--jm-sunken);
  font-size: var(--jm-fs-sm);
  font-variant-numeric: tabular-nums;
}

.updates-error {
  margin: 0;
  padding: 8px 12px;
  color: var(--jm-danger);
  border: 1px solid var(--jm-danger-border);
  border-radius: var(--jm-r-sm);
  background: var(--jm-danger-soft);
  font-size: var(--jm-fs-sm);
  overflow-y: auto;
  max-height: 20vh;
}

.updates-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 2px 0;
}

.updates-book {
  display: grid;
  padding: 10px 12px;
  gap: 4px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-md);
  background: var(--jm-bg);
}

.updates-book-title {
  padding-bottom: 4px;
  color: var(--jm-text);
  font-size: var(--jm-fs-body);
  font-weight: 700;
}

.updates-chapter {
  position: relative;
  display: flex;
  align-items: center;
  gap: 10px;
  min-height: 40px;
  padding: 4px 8px;
  border-radius: var(--jm-r-sm);
  cursor: pointer;
  transition: background-color var(--jm-dur-fast) var(--jm-ease-out);
}

.updates-chapter:hover {
  background: var(--jm-surface);
}

.updates-chapter.is-checked {
  background: var(--jm-brand-soft);
}

.updates-check-input {
  position: absolute;
  width: 1px;
  height: 1px;
  margin: 0;
  opacity: 0;
  pointer-events: none;
}

.updates-check-box {
  display: grid;
  width: 20px;
  height: 20px;
  flex: 0 0 auto;
  place-items: center;
  color: #fff;
  border: 1.5px solid var(--jm-line-strong);
  border-radius: var(--jm-r-xs);
  background: var(--jm-surface);
  transition:
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out);
}

.updates-chapter.is-checked .updates-check-box {
  border-color: var(--jm-brand);
  background: var(--jm-brand);
}

.updates-check-input:focus-visible + .updates-check-box {
  box-shadow: 0 0 0 3px var(--jm-brand-tint);
}

.updates-chapter-title {
  min-width: 0;
  color: var(--jm-text);
  font-size: var(--jm-fs-body);
  font-weight: 500;
}

.updates-empty {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 8px;
  padding: 28px 16px;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-body);
}

.updates-empty svg {
  color: var(--jm-success);
}

.updates-footer {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding-top: 10px;
  border-top: 1px solid var(--jm-line);
}

.updates-footer .jm-btn {
  flex: 1 1 0;
}

@media (pointer: coarse) {
  .updates-close {
    width: 42px;
    height: 42px;
  }
}
</style>
