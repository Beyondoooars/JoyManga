import { computed, ref, type Ref } from 'vue'
import {
  commands,
  type ArchiveStage,
  type Comic,
  type ComicArchiveEvent,
  type ComicArchiveSnapshot,
  type LibraryDiagnosis,
  type LibraryTag,
  type LibraryTagsSnapshot,
  type TaskFailure,
} from '../bindings.ts'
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
  const libraryTags = ref<LibraryTag[]>([])
  const comicTagsMap = ref<Record<string, string[]>>({})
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
  let tagRequest = 0
  let pendingTagWrite: Promise<LibraryTagsSnapshot> | undefined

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

  function applyLibraryTagsSnapshot(snapshot: LibraryTagsSnapshot) {
    libraryTags.value = snapshot.tags ?? []
    const tags = { ...snapshot.comicTags }
    for (const id of sessionRemovedComicIds.value) delete tags[String(id)]
    comicTagsMap.value = tags
  }

  function getComicTags(comicId: number): LibraryTag[] {
    const ids = comicTagsMap.value[String(comicId)]
    if (!ids?.length) return []
    const byId = new Map(libraryTags.value.map((tag) => [tag.id, tag]))
    return ids.map((id) => byId.get(id)).filter((tag): tag is LibraryTag => tag !== undefined)
  }

  async function refreshLibraryTags(expectedRoot = getLibraryRoot()) {
    if (typeof commands.getLibraryTags !== 'function' || expectedRoot !== getLibraryRoot()) return
    const request = ++tagRequest
    try {
      const result = await commands.getLibraryTags(expectedRoot ?? null)
      if (request !== tagRequest || expectedRoot !== getLibraryRoot()) return
      if (result.status === 'error') {
        console.error('加载自定义标签失败', result.error)
        return
      }
      applyLibraryTagsSnapshot(result.data)
    } catch (error) {
      console.error('加载自定义标签失败', error)
    }
  }

  // 同一书库串行提交。写入完成后，之前发出的查询即使较晚返回也不得覆盖新快照。
  async function mutateLibraryTags(operation: (root: string) => ReturnType<typeof commands.createLibraryTag>) {
    const root = getLibraryRoot()
    if (!root) throw new Error('书库目录尚未就绪')
    const epoch = downloadedLibraryResetEpoch.value
    const verify = () => {
      if (getLibraryRoot() !== root || downloadedLibraryResetEpoch.value !== epoch) {
        throw new Error('书库已切换，请在当前书库重新确认标签')
      }
    }
    const submit = async () => {
      verify()
      const result = await operation(root)
      verify()
      if (result.status === 'error') throw new Error(`${result.error.err_title}：${result.error.err_message}`)
      tagRequest++
      applyLibraryTagsSnapshot(result.data)
      return result.data
    }
    const write = pendingTagWrite ? pendingTagWrite.then(submit, submit) : submit()
    pendingTagWrite = write
    try {
      return await write
    } finally {
      if (pendingTagWrite === write) pendingTagWrite = undefined
    }
  }

  function createLibraryTag(name: string, color: string) {
    return mutateLibraryTags((root) => commands.createLibraryTag(name, color, root))
  }

  function updateLibraryTag(tagId: string, name: string, color: string) {
    return mutateLibraryTags((root) => commands.updateLibraryTag(tagId, name, color, root))
  }

  function deleteLibraryTag(tagId: string) {
    return mutateLibraryTags((root) => commands.deleteLibraryTag(tagId, root))
  }

  function setComicTags(comicIds: number[], addTagIds: string[], removeTagIds: string[]) {
    return mutateLibraryTags((root) => commands.setComicTags(comicIds, addTagIds, removeTagIds, root))
  }

  function markComicRemoved(comicId: number) {
    sessionDownloadedComicIds.value.delete(comicId)
    sessionRemovedComicIds.value.add(comicId)
    downloadedComics.value = downloadedComics.value.filter((comic) => comic.id !== comicId)
    const key = String(comicId)
    if (key in comicTagsMap.value) {
      const next = { ...comicTagsMap.value }
      delete next[key]
      comicTagsMap.value = next
    }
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
    return initialDownloaded ?? null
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
      tagRequest++
      pendingTagWrite = undefined
      sessionDownloadedComicIds.value.clear()
      sessionRemovedComicIds.value.clear()
      downloadedComics.value = []
      downloadedLibraryRoot.value = undefined
      downloadedComicsLoaded.value = false
      downloadedLibraryComplete.value = undefined
      libraryRefreshError.value = ''
      libraryDiagnosis.value = null
      libraryDiagnosisError.value = ''
      libraryTags.value = []
      comicTagsMap.value = {}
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

  const archiveStates = ref(new Map<string, ComicArchiveEvent>())
  const lastArchiveRevision = new Map<string, number>()
  let archiveSnapshotRevision = 0
  const archiveKey = (event: ComicArchiveEvent) => JSON.stringify([event.root, event.change.data.comicId])

  const archivingComics = computed(() => {
    const active = new Map<number, { runId: number; stage: ArchiveStage; current: number; total: number }>()
    for (const { root, change } of archiveStates.value.values()) {
      if (root !== getLibraryRoot()) continue
      if (change.event === 'Start' || change.event === 'Progress') {
        active.set(change.data.comicId, {
          runId: change.data.runId,
          total: change.data.total,
          stage: change.event === 'Start' ? 'collecting' : change.data.stage,
          current: change.event === 'Start' ? 0 : change.data.current,
        })
      }
    }
    return active
  })
  function isArchiving(comicId: number) {
    return archivingComics.value.has(comicId)
  }

  function archiveFailure(comicId: number): TaskFailure | undefined {
    const change = archiveStates.value.get(JSON.stringify([getLibraryRoot(), comicId]))?.change
    return change?.event === 'Error' ? change.data.failure : undefined
  }

  function handleArchiveSnapshot(snapshot: ComicArchiveSnapshot) {
    if (snapshot.revision < archiveSnapshotRevision) return
    archiveSnapshotRevision = snapshot.revision
    for (const [key, event] of archiveStates.value) {
      if (event.revision <= snapshot.revision) archiveStates.value.delete(key)
    }
    for (const [key, revision] of lastArchiveRevision) {
      if (revision <= snapshot.revision) {
        lastArchiveRevision.delete(key)
      }
    }
    for (const event of snapshot.events) {
      const key = archiveKey(event)
      if (!lastArchiveRevision.has(key)) archiveStates.value.set(key, event)
    }
  }

  function handleArchiveEvent(event: ComicArchiveEvent) {
    const key = archiveKey(event)
    if (event.revision <= Math.max(archiveSnapshotRevision, lastArchiveRevision.get(key) ?? 0)) return
    lastArchiveRevision.set(key, event.revision)
    const change = event.change
    if (change.event !== 'End') {
      archiveStates.value.set(key, event)
      return
    }
    archiveStates.value.delete(key)
    if (event.root !== getLibraryRoot()) return
    const { comicId, archivePath } = change.data
    markComicDownloaded(comicId)
    if (pickedComic.value?.id === comicId) {
      pickedComic.value.isDownloaded = true
      pickedComic.value.comicDownloadDir = archivePath
      for (const chapter of pickedComic.value.chapterInfos) {
        if (chapter.isDownloaded) chapter.chapterDownloadDir = archivePath
      }
    }
    invalidateDownloadedLibrary()
  }

  function applyCompletedDownload(progressData: ProgressData, libraryChanged = true) {
    const comicId = progressData.comic.id
    const comicDownloadDir = progressData.comic.comicDownloadDir
    const root = getLibraryRoot()
    if (!libraryChanged || (root !== undefined && root !== comicDownloadDir)) return

    if (pickedComic.value?.id === comicId) {
      pickedComic.value.isDownloaded = true
      if (comicDownloadDir != null) pickedComic.value.comicDownloadDir = comicDownloadDir
      const chapter = pickedComic.value.chapterInfos.find(
        ({ chapterId }) => chapterId === progressData.chapterInfo.chapterId,
      )
      if (chapter) Object.assign(chapter, progressData.chapterInfo, { isDownloaded: true })
    }

    markComicDownloaded(comicId)
    invalidateDownloadedLibrary()
  }

  return {
    downloadedComics,
    downloadedLibraryRoot,
    downloadedComicsLoaded,
    downloadedComicsStale,
    libraryRefreshError,
    libraryDiagnosis,
    libraryDiagnosisError,
    libraryTags,
    comicTagsMap,
    getComicTags,
    applyLibraryTagsSnapshot,
    refreshLibraryTags,
    createLibraryTag,
    updateLibraryTag,
    deleteLibraryTag,
    setComicTags,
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
    handleArchiveSnapshot,
    archiveFailure,
    handleArchiveEvent,
    handleImportsCommitted,
    applyCompletedDownload,
  }
}
