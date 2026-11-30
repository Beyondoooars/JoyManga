import { computed, ref, type Ref } from 'vue'
import { commands, type ArchiveStage, type Comic, type ComicArchiveEvent, type LibraryDiagnosis, type TaskFailure } from '../bindings.ts'
import type { ProgressData } from '../types.ts'
import { getErrorMessage } from '../utils/errors.ts'

export function createLibrary(pickedComic: Ref<Comic | undefined>, getLibraryRoot: () => string | undefined) {
  const downloadedComics = ref<Comic[]>([])
  const downloadedLibraryRoot = ref<string>()
  const downloadedComicsLoaded = ref(false)
  const downloadedLibraryComplete = ref<boolean>()
  // 磁盘书库已变化（下载完成/删除/整合结束），列表需要重新扫描才能反映。
  // 不在事件里直接扫描：下载可能连续完成多个章节，攒到用户真正打开书库页时再拉一次。
  const downloadedComicsStale = ref(false)
  const libraryRefreshError = ref('')
  const libraryDiagnosis = ref<LibraryDiagnosis | null>(null)
  const libraryDiagnosisError = ref('')
  const downloadedLibraryEpoch = ref(0)
  // 仅在切换下载目录/清空缓存时递增，使更早拉取到的发现/收藏/详情快照失效。
  const downloadedLibraryResetEpoch = ref(0)
  const sessionDownloadedComicIds = ref(new Set<number>())
  const sessionRemovedComicIds = ref(new Set<number>())
  const downloadedComicIds = computed(() => {
    const ids = new Set<number>()
    for (const comic of downloadedComics.value) {
      if (!sessionRemovedComicIds.value.has(comic.id)) ids.add(comic.id)
    }
    for (const id of sessionDownloadedComicIds.value) ids.add(id)
    return ids
  })
  let libraryRefresh: { epoch: number; promise: Promise<boolean> } | undefined
  let observedImportRevision = 0
  let diagnosisRequest = 0

  function clearComicDownloadMarkers(comic: Comic) {
    comic.isDownloaded = false
    comic.comicDownloadDir = null
    for (const chapter of comic.chapterInfos) {
      chapter.isDownloaded = false
      chapter.chapterDownloadDir = null
    }
  }

  function markComicDownloaded(comicId: number) {
    sessionRemovedComicIds.value.delete(comicId)
    sessionDownloadedComicIds.value.add(comicId)
  }

  function markComicRemoved(comicId: number) {
    sessionDownloadedComicIds.value.delete(comicId)
    sessionRemovedComicIds.value.add(comicId)
    downloadedComics.value = downloadedComics.value.filter((comic) => comic.id !== comicId)
    if (pickedComic.value?.id === comicId) {
      clearComicDownloadMarkers(pickedComic.value)
    }
  }

  function isComicDownloaded(
    comicId: number,
    initialDownloaded?: boolean | null,
    initialResetEpoch?: number,
  ): boolean | null {
    if (sessionRemovedComicIds.value.has(comicId)) return false
    if (sessionDownloadedComicIds.value.has(comicId)) return true
    if (downloadedComicsLoaded.value && downloadedComicIds.value.has(comicId)) return true
    if (downloadedLibraryComplete.value === false) return null
    if (downloadedComicsLoaded.value) return false
    if (initialResetEpoch !== undefined && initialResetEpoch !== downloadedLibraryResetEpoch.value) {
      return false
    }
    return initialDownloaded === true
  }

  function refreshDownloadedComics(): Promise<boolean> {
    const epoch = downloadedLibraryEpoch.value
    if (libraryRefresh?.epoch === epoch) return libraryRefresh.promise
    const promise = (async () => {
      try {
        const result = await commands.getDownloadedComics()
        if (epoch !== downloadedLibraryEpoch.value) return false
        if (result.status === 'error') {
          if (result.error.kind === 'Storage') downloadedLibraryComplete.value = false
          throw result.error
        }
        // 后端可能先切根，配置事件仍在传递。等配置更新后由页面重新扫描。
        const currentRoot = getLibraryRoot()
        if (currentRoot !== undefined && result.data.root !== currentRoot) return false
        downloadedLibraryComplete.value = result.data.complete
        downloadedLibraryRoot.value = result.data.root
        downloadedComics.value = result.data.comics
        if (result.data.complete) {
          observedImportRevision = Math.max(observedImportRevision, result.data.revision)
        }
        downloadedComicsLoaded.value = true
        downloadedComicsStale.value = false
        libraryRefreshError.value = ''
        sessionDownloadedComicIds.value.clear()
        sessionRemovedComicIds.value.clear()
        return true
      } catch (error) {
        if (epoch !== downloadedLibraryEpoch.value) return false
        downloadedComicsStale.value = true
        libraryRefreshError.value = getErrorMessage(error)
        throw error
      }
    })().finally(() => {
      if (libraryRefresh?.promise === promise) libraryRefresh = undefined
    })
    libraryRefresh = { epoch, promise }
    return promise
  }

  async function refreshLibraryDiagnosis() {
    const epoch = downloadedLibraryEpoch.value
    const request = ++diagnosisRequest
    const isCurrent = () => epoch === downloadedLibraryEpoch.value && request === diagnosisRequest
    try {
      const result = await commands.diagnoseLibrary()
      if (!isCurrent()) return
      if (result.status === 'error') throw result.error
      libraryDiagnosis.value = result.data
      libraryDiagnosisError.value = ''
    } catch (error) {
      if (!isCurrent()) return
      libraryDiagnosisError.value = getErrorMessage(error)
    }
  }

  function invalidateDownloadedLibrary({ clear = false } = {}) {
    downloadedLibraryEpoch.value++
    downloadedComicsStale.value = true
    if (clear) {
      observedImportRevision = 0
      downloadedLibraryResetEpoch.value++
      sessionDownloadedComicIds.value.clear()
      sessionRemovedComicIds.value.clear()
      downloadedComics.value = []
      downloadedLibraryRoot.value = undefined
      downloadedComicsLoaded.value = false
      downloadedLibraryComplete.value = undefined
      libraryRefreshError.value = ''
      libraryDiagnosis.value = null
      libraryDiagnosisError.value = ''
      if (pickedComic.value) {
        clearComicDownloadMarkers(pickedComic.value)
      }
    }
  }

  function handleImportsCommitted(revision: number) {
    // 事件可能晚于已包含该次提交的扫描回执，也可能在旧扫描进行中到达。
    if (revision <= observedImportRevision) return
    observedImportRevision = revision
    invalidateDownloadedLibrary()
  }

  // 正在执行 CBZ 自动整合（合并/命名整理）的漫画：下载完成前不可阅读打开的窗口期。
  // runId 用来隔离重试：旧运行迟到的进度/结束事件不能覆盖新运行。
  const archivingComics = ref(
    new Map<number, { runId: number; stage: ArchiveStage; current: number; total: number }>(),
  )
  // 最近一次整合失败按漫画保留，成功或下一次开始后清除；只在本次会话内有效。
  const archiveFailures = ref(new Map<number, TaskFailure>())

  function isArchiving(comicId: number) {
    return archivingComics.value.has(comicId)
  }

  function archiveFailure(comicId: number) {
    return archiveFailures.value.get(comicId)
  }

  function handleArchiveEvent(payload: ComicArchiveEvent) {
    const { comicId } = payload.data
    switch (payload.event) {
      case 'Start':
        archiveFailures.value.delete(comicId)
        archivingComics.value.set(comicId, {
          runId: payload.data.runId,
          stage: 'collecting',
          current: 0,
          total: payload.data.total,
        })
        break
      case 'Progress': {
        const state = archivingComics.value.get(comicId)
        if (!state || state.runId !== payload.data.runId) break
        state.stage = payload.data.stage
        state.current = payload.data.current
        state.total = payload.data.total
        break
      }
      case 'End': {
        const state = archivingComics.value.get(comicId)
        if (state && state.runId !== payload.data.runId) break
        archivingComics.value.delete(comicId)
        archiveFailures.value.delete(comicId)
        markComicDownloaded(comicId)
        if (pickedComic.value?.id === comicId && payload.data.archivePath) {
          pickedComic.value.isDownloaded = true
          pickedComic.value.comicDownloadDir = payload.data.archivePath
          for (const chapter of pickedComic.value.chapterInfos) {
            if (chapter.isDownloaded) chapter.chapterDownloadDir = payload.data.archivePath
          }
        }
        // 整合会重写书库文件（合并成整本 CBZ 或改名），列表必须重新扫描；
        // 不在书库页时只做陈旧标记，由可见页的单一调度入口扫描。
        invalidateDownloadedLibrary()
        break
      }
      case 'Error': {
        const state = archivingComics.value.get(comicId)
        if (state && state.runId !== payload.data.runId) break
        archivingComics.value.delete(comicId)
        archiveFailures.value.set(comicId, payload.data.failure)
        console.error('整合失败', payload.data.message, payload.data.failure)
        break
      }
    }
  }

  function applyCompletedDownload(progressData: ProgressData, libraryChanged = true) {
    const comicId = progressData.comic.id
    const comicDownloadDir = progressData.comic.comicDownloadDir

    if (pickedComic.value?.id === comicId) {
      if (libraryChanged) {
        pickedComic.value.isDownloaded = true
      }
      if (comicDownloadDir !== undefined && comicDownloadDir !== null) {
        pickedComic.value.comicDownloadDir = comicDownloadDir
      }
      const chapter = pickedComic.value.chapterInfos.find(
        ({ chapterId }) => chapterId === progressData.chapterInfo.chapterId,
      )
      if (chapter !== undefined) {
        Object.assign(chapter, progressData.chapterInfo, { isDownloaded: true })
      }
    }

    // 只在实时完成时更新会话入库标记与刷新标脏；冷启动历史队列还原不代表文件仍在磁盘上。
    if (libraryChanged) {
      markComicDownloaded(comicId)
      invalidateDownloadedLibrary()
    }
  }

  return {
    downloadedComics,
    downloadedLibraryRoot,
    downloadedComicsLoaded,
    downloadedComicsStale,
    libraryRefreshError,
    libraryDiagnosis,
    libraryDiagnosisError,
    downloadedLibraryEpoch,
    downloadedLibraryResetEpoch,
    downloadedComicIds,
    markComicDownloaded,
    markComicRemoved,
    isComicDownloaded,
    invalidateDownloadedLibrary,
    refreshDownloadedComics,
    refreshLibraryDiagnosis,
    archivingComics,
    isArchiving,
    archiveFailures,
    archiveFailure,
    handleArchiveEvent,
    handleImportsCommitted,
    applyCompletedDownload,
  }
}
