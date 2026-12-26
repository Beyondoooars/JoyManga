<script setup lang="ts">
import { computed, onBeforeUnmount, onDeactivated, ref } from 'vue'
import { commands } from '../bindings.ts'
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
  status.value = '正在读取收藏夹…'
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
        status.value = `正在检查 ${done}/${total} 部作品…`
      },
    )
    if (!current(token)) return
    saveBestEffort(next)
    invalidRecord.value = false
    status.value = previous ? '检查完成' : '已建立基准，下次检查将显示新增章节。'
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
            const result = await commands.createDownloadTask(comic, item.id, 'merge')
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
      status.value = `已加入 ${added} 话，已下载或在队列中 ${existing} 话。`
      failure.value = errors.join('；')
    }
  }
}
</script>

<template>
  <button type="button" class="jm-btn updates-entry" :disabled="disabled" @click="open">查看新话</button>
  <Teleport to="body">
    <div v-if="opened" class="updates-backdrop" @click.self="close" @keydown.esc.stop="close">
      <section class="updates-sheet" role="dialog" aria-modal="true" :aria-label="`${label}的新话`">
        <header>
          <h2>{{ label }} · 新话</h2>
          <button type="button" class="jm-btn" @click="close">关闭</button>
        </header>
        <p v-if="status" role="status">{{ status }}</p>
        <p v-if="failure" class="updates-error" role="alert">{{ failure }}</p>
        <div v-if="pendingBooks.length" class="updates-list">
          <section v-for="[id, book] in pendingBooks" :key="id">
            <strong>{{ book.title }}</strong>
            <label v-for="chapter in book.pending" :key="chapter.id">
              <input v-model="selected" type="checkbox" :value="favoriteChapterKey(id, chapter.id)" :disabled="busy" />
              {{ chapter.title }}
            </label>
          </section>
        </div>
        <p v-else-if="!busy && snapshot && !failure">暂无待下载的新话</p>
        <footer>
          <button type="button" class="jm-btn" :disabled="busy" @click="check">
            {{ invalidRecord ? '重新建立基准' : '重新检查' }}
          </button>
          <button
            v-if="pendingBooks.length"
            type="button"
            class="jm-btn is-primary"
            :disabled="busy || !selected.length"
            @click="enqueue">
            下载所选（{{ selected.length }}）
          </button>
        </footer>
      </section>
    </div>
  </Teleport>
</template>

<style scoped>
.updates-entry {
  flex-shrink: 0;
}
.updates-backdrop {
  position: fixed;
  top: 0;
  right: 0;
  bottom: 0;
  left: 0;
  z-index: 1700;
  background: #0006;
  display: flex;
  align-items: flex-end;
  justify-content: center;
}
.updates-sheet {
  width: min(100%, 600px);
  max-height: 82vh;
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding: 16px 16px calc(16px + var(--safe-bottom));
  background: var(--jm-surface);
  border-radius: 18px 18px 0 0;
  color: var(--jm-text);
}
.updates-sheet header,
.updates-sheet footer {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.updates-sheet h2 {
  font-size: 16px;
  margin: 0;
}
.updates-sheet p {
  margin: 0;
  font-size: var(--jm-fs-sm);
}
.updates-error {
  color: var(--jm-danger, #b42336);
  overflow-y: auto;
  max-height: 20vh;
}
.updates-list {
  overflow-y: auto;
}
.updates-list section {
  display: grid;
  padding: 8px 0;
  gap: 4px;
  border-bottom: 1px solid var(--jm-line);
}
.updates-list label {
  display: flex;
  align-items: center;
  gap: 8px;
  min-height: 38px;
}
</style>
