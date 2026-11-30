import { ref } from 'vue'
import type { ChapterInfo, Comic } from '../bindings.ts'
import {
  emptyReadingState,
  parseReadingState,
  recordProgress,
  sanitizeReadingStateValue,
  toggleBookmark,
  READING_STORAGE_KEY,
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
  try {
    if (typeof localStorage !== 'undefined') readingState.value = parseReadingState(localStorage.getItem(READING_STORAGE_KEY))
  } catch { readingPersistenceError.value = '无法读取阅读记录，当前记录仅保存在本次会话' }

  function persistReadingState(next: ReadingState) {
    readingState.value = next
    try {
      if (typeof localStorage !== 'undefined') localStorage.setItem(READING_STORAGE_KEY, JSON.stringify(next))
      readingPersistenceError.value = ''
    } catch { readingPersistenceError.value = '阅读记录保存失败，请检查磁盘空间' }
  }

  /** 恢复备份时整批导入：先成功写入本地存储，再替换内存状态，失败时保留原记录。 */
  function importReadingStateSnapshot(value: unknown): 'applied' | 'invalid' | 'write-failed' {
    const next = sanitizeReadingStateValue(value)
    if (!next) return 'invalid'
    try {
      if (typeof localStorage !== 'undefined') localStorage.setItem(READING_STORAGE_KEY, JSON.stringify(next))
      readingState.value = next
      readingPersistenceError.value = ''
      return 'applied'
    } catch {
      readingPersistenceError.value = '阅读记录保存失败，请检查磁盘空间'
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
    persistReadingState({ ...readingState.value, progress: restProgress, bookmarks })
  }

  function removeReadingBookmark(id: string) {
    persistReadingState({ ...readingState.value, bookmarks: readingState.value.bookmarks.filter((item) => item.id !== id) })
  }

  function continueReading(
    comic: Pick<Comic, 'id' | 'name'> & { chapterInfos: Pick<ChapterInfo, 'chapterId' | 'isDownloaded'>[] },
    readerToken?: string,
  ) {
    const progress = readingState.value.progress[String(comic.id)]
    const chapter = comic.chapterInfos.find((item) => item.chapterId === progress?.chapterId && item.isDownloaded)
      ?? comic.chapterInfos.find((item) => item.isDownloaded)
    if (!chapter) return
    openReader(comic.id, chapter.chapterId, comic.name, chapter.chapterId === progress?.chapterId ? progress.page : 1, readerToken)
  }

  return {
    readingState,
    readingPersistenceError,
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
