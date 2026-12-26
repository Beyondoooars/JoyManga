import { computed, ref } from 'vue'
import type { ChapterInfo, Comic } from '../bindings.ts'
import {
  emptyReadingState,
  parseReadingStateBackup,
  readStoredReadingState,
  recordProgress,
  toggleBookmark,
  READING_STORAGE_KEY,
  type BookViewer,
  type ReadingProgress,
  type ReadingState,
} from '../utils/readingState.ts'

export function createReading() {
  const activeReaderTarget = ref<{
    comicId: number
    chapterId: number
    comicTitle?: string
    page?: number
    readerToken?: string
  } | null>(null)

  function openReader(comicId: number, chapterId: number, comicTitle?: string, page?: number, readerToken?: string) {
    activeReaderTarget.value = { comicId, chapterId, comicTitle, page, ...(readerToken && { readerToken }) }
  }

  function closeReader() {
    activeReaderTarget.value = null
  }

  const readingPersistenceError = ref('')
  const readingState = ref<ReadingState>(emptyReadingState())
  const bookmarkedComicIds = computed(() => new Set(readingState.value.bookmarks.map((item) => item.comicId)))
  let blockedByLoadFailure = false
  try {
    if (typeof localStorage !== 'undefined') {
      const { state, corrupt } = readStoredReadingState(localStorage.getItem(READING_STORAGE_KEY))
      readingState.value = state
      if (corrupt) {
        blockedByLoadFailure = true
        readingPersistenceError.value = '阅读记录已损坏，原记录已保留。新记录仅保存在本次会话，可通过备份恢复。'
      }
    }
  } catch {
    blockedByLoadFailure = true
    readingPersistenceError.value = '无法读取阅读记录，新记录仅保存在本次会话。'
  }

  function persistReadingState(next: ReadingState) {
    readingState.value = next
    if (blockedByLoadFailure) return
    try {
      if (typeof localStorage !== 'undefined') localStorage.setItem(READING_STORAGE_KEY, JSON.stringify(next))
      readingPersistenceError.value = ''
    } catch {
      readingPersistenceError.value = '阅读记录保存失败，请检查磁盘空间'
    }
  }

  function preserveUnreadableRecord() {
    const raw = localStorage.getItem(READING_STORAGE_KEY)
    if (raw === null) return
    const recoveryPrefix = `${READING_STORAGE_KEY}.recovery-`
    const existingKeys: string[] = []
    for (let i = 0; i < localStorage.length; i++) {
      const k = localStorage.key(i)
      if (k && k.startsWith(recoveryPrefix)) {
        if (localStorage.getItem(k) === raw) return
        existingKeys.push(k)
      }
    }
    const key = `${recoveryPrefix}${Date.now()}-0`
    try {
      localStorage.setItem(key, raw)
      for (const oldKey of existingKeys) localStorage.removeItem(oldKey)
    } catch {
      // 配额接近上限时先清理旧恢复快照再尝试一次；仍不足时不阻断用户导入合法备份自救
      for (const oldKey of existingKeys) {
        try {
          localStorage.removeItem(oldKey)
        } catch {
          // ignore
        }
      }
      try {
        localStorage.setItem(key, raw)
      } catch {
        // ignore best-effort preservation failure so valid restore can proceed
      }
    }
  }

  /** 恢复备份时整批导入：先成功写入本地存储，再替换内存状态，失败时保留原记录。 */
  function importReadingStateSnapshot(value: unknown): 'applied' | 'invalid' | 'write-failed' {
    const next = parseReadingStateBackup(value)
    if (!next) return 'invalid'
    try {
      if (blockedByLoadFailure) preserveUnreadableRecord()
      localStorage.setItem(READING_STORAGE_KEY, JSON.stringify(next))
      readingState.value = next
      blockedByLoadFailure = false
      readingPersistenceError.value = ''
      return 'applied'
    } catch {
      readingPersistenceError.value = '阅读记录保存失败，已保留原记录，请检查存储后重试。'
      return 'write-failed'
    }
  }

  function saveReadingProgress(progress: ReadingProgress) {
    persistReadingState(recordProgress(readingState.value, progress))
  }

  function toggleReadingBookmark(progress: ReadingProgress) {
    persistReadingState(toggleBookmark(readingState.value, progress))
  }

  /// 删除库存后同步清理该漫画的阅读进度与书签（否则书签列表仍能点到已删除的漫画）
  function forgetComicReadingState(comicId: number) {
    const restProgress = { ...readingState.value.progress }
    delete restProgress[String(comicId)]
    const bookmarks = readingState.value.bookmarks.filter((item) => item.comicId !== comicId)
    const bookViewers = { ...readingState.value.bookViewers }
    delete bookViewers[String(comicId)]
    persistReadingState({ ...readingState.value, progress: restProgress, bookmarks, bookViewers })
  }

  function setBookViewer(comicId: number, mode: BookViewer | null) {
    const bookViewers = { ...readingState.value.bookViewers }
    if (mode) bookViewers[String(comicId)] = mode
    else delete bookViewers[String(comicId)]
    persistReadingState({ ...readingState.value, bookViewers })
  }

  function removeReadingBookmark(id: string) {
    persistReadingState({
      ...readingState.value,
      bookmarks: readingState.value.bookmarks.filter((item) => item.id !== id),
    })
  }

  function continueReading(
    comic: Pick<Comic, 'id' | 'name'> & { chapterInfos: Pick<ChapterInfo, 'chapterId' | 'isDownloaded'>[] },
    readerToken?: string,
  ) {
    const progress = readingState.value.progress[String(comic.id)]
    const chapter =
      comic.chapterInfos.find((item) => item.chapterId === progress?.chapterId && item.isDownloaded) ??
      comic.chapterInfos.find((item) => item.isDownloaded)
    if (!chapter) return
    openReader(
      comic.id,
      chapter.chapterId,
      comic.name,
      chapter.chapterId === progress?.chapterId ? progress.page : 1,
      readerToken,
    )
  }

  return {
    readingState,
    bookmarkedComicIds,
    readingPersistenceError,
    setBookViewer,
    saveReadingProgress,
    importReadingStateSnapshot,
    toggleReadingBookmark,
    removeReadingBookmark,
    forgetComicReadingState,
    continueReading,
    activeReaderTarget,
    openReader,
    closeReader,
  }
}
