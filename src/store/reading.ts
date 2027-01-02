import { computed, ref } from 'vue'
import { commands, type ChapterInfo, type Comic, type ReadingStatePayload } from '../bindings.ts'
import {
  bookmarkId,
  emptyReadingState,
  parseReadingStateBackup,
  readStoredReadingState,
  recordBookViewer,
  recordProgress,
  sanitizeReadingStateValue,
  toggleBookmark,
  READING_STORAGE_KEY,
  type BookViewer,
  type ReadingProgress,
  type ReadingState,
} from '../utils/readingState.ts'
import { isTauriRuntime } from '../utils/runtime.ts'

const READING_SAVE_DEBOUNCE_MS = 300
const defaultGetReadingState = commands.getReadingState
const defaultSaveReadingState = commands.saveReadingState
const defaultImportLegacyReadingState = commands.importLegacyReadingState

function hasReadingBackendIpc(): boolean {
  return (
    isTauriRuntime() ||
    commands.getReadingState !== defaultGetReadingState ||
    commands.saveReadingState !== defaultSaveReadingState ||
    commands.importLegacyReadingState !== defaultImportLegacyReadingState
  )
}

function normalizeLibraryRoot(root: string | undefined | null): string | null {
  const trimmed = root?.trim() ?? ''
  return trimmed === '' ? null : trimmed
}

type PreHydrationOp =
  | { kind: 'saveProgress'; progress: ReadingProgress }
  | { kind: 'upsertBookmark'; progress: ReadingProgress }
  | { kind: 'removeBookmark'; id: string }
  | { kind: 'setBookViewer'; comicId: number; mode: BookViewer | null }
  | { kind: 'forgetComic'; comicId: number }

function replayPreHydrationOps(
  base: ReadingState,
  ops: PreHydrationOp[],
): { state: ReadingState; forgotten: Set<string> } {
  let current = base
  const forgotten = new Set<string>()
  for (const op of ops) {
    switch (op.kind) {
      case 'saveProgress': {
        current = recordProgress(current, op.progress)
        forgotten.delete(String(op.progress.comicId))
        break
      }
      case 'upsertBookmark': {
        const id = bookmarkId(op.progress.comicId, op.progress.chapterId, op.progress.page)
        if (!current.bookmarks.some((item) => item.id === id)) {
          current = toggleBookmark(current, op.progress)
        }
        forgotten.delete(String(op.progress.comicId))
        break
      }
      case 'removeBookmark': {
        current = {
          ...current,
          bookmarks: current.bookmarks.filter((item) => item.id !== op.id),
        }
        break
      }
      case 'setBookViewer': {
        current = recordBookViewer(current, op.comicId, op.mode)
        if (op.mode !== null) {
          forgotten.delete(String(op.comicId))
        }
        break
      }
      case 'forgetComic': {
        const restProgress = { ...current.progress }
        delete restProgress[String(op.comicId)]
        const bookmarks = current.bookmarks.filter((item) => item.comicId !== op.comicId)
        current = recordBookViewer({ ...current, progress: restProgress, bookmarks }, op.comicId, null)
        forgotten.add(String(op.comicId))
        break
      }
    }
  }
  return { state: current, forgotten }
}

function toReadingStatePayload(state: ReadingState): ReadingStatePayload {
  const progress: Record<string, ReadingProgress> = {}
  for (const [key, item] of Object.entries(state.progress)) {
    progress[key] = { ...item }
  }
  return {
    version: state.version,
    progress,
    bookmarks: state.bookmarks.map((item) => ({ ...item })),
    ...(state.bookViewers && Object.keys(state.bookViewers).length > 0
      ? { bookViewers: { ...state.bookViewers } }
      : {}),
  }
}

export function createReading(getLibraryRoot: () => string | undefined = () => undefined) {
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

  const readingPersistenceError = ref('')
  const readingState = ref<ReadingState>(emptyReadingState())
  const bookmarkedComicIds = computed(() => new Set(readingState.value.bookmarks.map((item) => item.comicId)))
  let blockedByLoadFailure = false
  let activeRoot: string | null = null
  let hydratedRoot: string | null | undefined
  let loadGeneration = 0
  let localMutationSeq = 0
  let saveTimer: ReturnType<typeof setTimeout> | undefined
  let saveQueue: Promise<void> = Promise.resolve()
  const preHydrationBuffers = new Map<string | null, { ops: PreHydrationOp[]; immediate: boolean }>()
  let inFlightHydration:
    | {
        root: string | null
        generation: number
        mutationSeq: number
        promise: Promise<void>
      }
    | undefined
  let pendingBackendSave:
    | {
        root: string | null
        state: ReadingStatePayload
        forgottenIds: Set<string>
      }
    | undefined

  function isRootHydrated(root: string | null): boolean {
    return hydratedRoot !== undefined && hydratedRoot === root
  }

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

  function clearSaveTimer() {
    if (saveTimer !== undefined) {
      clearTimeout(saveTimer)
      saveTimer = undefined
    }
  }

  function cancelPendingReadingStateSave() {
    clearSaveTimer()
    pendingBackendSave = undefined
    inFlightHydration = undefined
    preHydrationBuffers.clear()
    hydratedRoot = undefined
    loadGeneration++
    localMutationSeq++
  }

  function enqueueBackendSave(item: {
    root: string | null
    state: ReadingStatePayload
    forgotten: string[] | null
  }): Promise<void> {
    const observedMutationSeq = localMutationSeq
    saveQueue = saveQueue
      .catch(() => {})
      .then(async () => {
        try {
          const result = await commands.saveReadingState(item.root, item.state, item.forgotten)
          if (result.status === 'error') {
            readingPersistenceError.value = `${result.error.err_title}：${result.error.err_message}`
            return
          }
          readingPersistenceError.value = ''
          const currentRoot = normalizeLibraryRoot(getLibraryRoot()) ?? activeRoot
          if (
            observedMutationSeq === localMutationSeq &&
            currentRoot === item.root &&
            isRootHydrated(currentRoot) &&
            !preHydrationBuffers.has(currentRoot)
          ) {
            const sanitized = sanitizeReadingStateValue(result.data.state)
            if (sanitized) readingState.value = sanitized
          }
        } catch {
          readingPersistenceError.value = '阅读记录保存失败，请检查磁盘空间'
        }
      })
    return saveQueue
  }

  function enqueueOrphanPreHydrationFlush(root: string | null, ops: PreHydrationOp[]): Promise<void> {
    if (ops.length === 0) return saveQueue
    saveQueue = saveQueue
      .catch(() => {})
      .then(async () => {
        try {
          const res = await commands.getReadingState(root)
          if (res.status !== 'ok') {
            readingPersistenceError.value = `${res.error.err_title}：${res.error.err_message}`
            return
          }
          const base = sanitizeReadingStateValue(res.data.state) ?? emptyReadingState()
          const replayed = replayPreHydrationOps(base, ops)
          const forgotten = replayed.forgotten.size > 0 ? [...replayed.forgotten] : null
          const saveRes = await commands.saveReadingState(root, toReadingStatePayload(replayed.state), forgotten)
          if (saveRes.status === 'error') {
            readingPersistenceError.value = `${saveRes.error.err_title}：${saveRes.error.err_message}`
          }
        } catch {
          readingPersistenceError.value = '阅读记录保存失败，请检查磁盘空间'
        }
      })
    return saveQueue
  }

  function flushHydratedSave(): Promise<void> {
    clearSaveTimer()
    if (!hasReadingBackendIpc()) return Promise.resolve()
    const next = pendingBackendSave
    pendingBackendSave = undefined
    if (!next) return saveQueue
    const forgotten = next.forgottenIds.size > 0 ? [...next.forgottenIds] : null
    return enqueueBackendSave({
      root: next.root,
      state: next.state,
      forgotten,
    })
  }

  async function flushReadingStateSave(): Promise<void> {
    clearSaveTimer()
    if (!hasReadingBackendIpc()) return
    if (inFlightHydration) {
      await inFlightHydration.promise
    }
    const currentRoot = normalizeLibraryRoot(getLibraryRoot()) ?? activeRoot
    if (!isRootHydrated(currentRoot) && preHydrationBuffers.has(currentRoot)) {
      await hydrateReadingState(currentRoot ?? undefined)
    }
    await flushHydratedSave()
  }

  function stageHydratedBackendSave(
    root: string | null,
    next: ReadingState,
    options: {
      immediate?: boolean
      forgottenComicId?: number
      touchedComicId?: number
      forgottenIds?: Iterable<string>
    } = {},
  ) {
    if (pendingBackendSave && pendingBackendSave.root !== root) {
      const previous = pendingBackendSave
      pendingBackendSave = undefined
      void enqueueBackendSave({
        root: previous.root,
        state: previous.state,
        forgotten: previous.forgottenIds.size > 0 ? [...previous.forgottenIds] : null,
      })
    }
    const forgottenIds = pendingBackendSave?.forgottenIds ?? new Set<string>()
    for (const id of options.forgottenIds ?? []) {
      forgottenIds.add(id)
    }
    if (options.touchedComicId !== undefined) {
      forgottenIds.delete(String(options.touchedComicId))
    }
    if (options.forgottenComicId !== undefined) {
      forgottenIds.add(String(options.forgottenComicId))
    }
    pendingBackendSave = {
      root,
      state: toReadingStatePayload(next),
      forgottenIds,
    }
    if (options.immediate) {
      void flushHydratedSave()
      return
    }
    clearSaveTimer()
    saveTimer = setTimeout(() => {
      saveTimer = undefined
      void flushHydratedSave()
    }, READING_SAVE_DEBOUNCE_MS)
  }

  function scheduleBackendSave(
    next: ReadingState,
    options: {
      immediate?: boolean
      forgottenComicId?: number
      touchedComicId?: number
      preHydrationOp?: PreHydrationOp
    } = {},
  ) {
    const root = normalizeLibraryRoot(getLibraryRoot()) ?? activeRoot
    activeRoot = root
    if (!isRootHydrated(root)) {
      if (options.preHydrationOp) {
        const buffer = preHydrationBuffers.get(root) ?? { ops: [], immediate: false }
        buffer.ops.push(options.preHydrationOp)
        if (options.immediate) buffer.immediate = true
        preHydrationBuffers.set(root, buffer)
      }
      if (inFlightHydration?.root === root) {
        return
      }
      if (options.immediate) {
        void hydrateReadingState(root ?? undefined)
        return
      }
      clearSaveTimer()
      saveTimer = setTimeout(() => {
        saveTimer = undefined
        void flushReadingStateSave()
      }, READING_SAVE_DEBOUNCE_MS)
      return
    }
    stageHydratedBackendSave(root, next, options)
  }

  function persistReadingState(
    next: ReadingState,
    options: {
      immediate?: boolean
      forgottenComicId?: number
      touchedComicId?: number
      preHydrationOp?: PreHydrationOp
    } = {},
  ) {
    localMutationSeq++
    readingState.value = next
    if (hasReadingBackendIpc()) {
      scheduleBackendSave(next, options)
      return
    }
    if (blockedByLoadFailure) return
    try {
      if (typeof localStorage !== 'undefined') localStorage.setItem(READING_STORAGE_KEY, JSON.stringify(next))
      readingPersistenceError.value = ''
    } catch {
      readingPersistenceError.value = '阅读记录保存失败，请检查磁盘空间'
    }
  }

  function closeReader() {
    activeReaderTarget.value = null
    if (hasReadingBackendIpc()) {
      void flushReadingStateSave()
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

  /**
   * 从 Rust `reading-state.json` 加载指定书库根目录的阅读状态；
   * 首次升级尚未迁移时，一次性无损导入旧版 WebView `localStorage` 记录并清理旧键。
   */
  function hydrateReadingState(targetRoot = getLibraryRoot()): Promise<void> {
    if (!hasReadingBackendIpc()) return Promise.resolve()
    const normalizedTarget = normalizeLibraryRoot(targetRoot)
    const flushPromise = flushHydratedSave()
    if (
      inFlightHydration &&
      inFlightHydration.root === normalizedTarget &&
      (!isRootHydrated(normalizedTarget) || inFlightHydration.mutationSeq === localMutationSeq)
    ) {
      return inFlightHydration.promise
    }
    const generation = ++loadGeneration
    const observedMutationSeq = localMutationSeq
    const promise = (async () => {
      try {
        await flushPromise
        if (generation !== loadGeneration) return
        const res = await commands.getReadingState(normalizedTarget)
        if (generation !== loadGeneration) return
        if (res.status === 'error') {
          readingPersistenceError.value = `${res.error.err_title}：${res.error.err_message}`
          return
        }
        let snapshot = res.data
        if (!snapshot.localStorageMigrated) {
          let legacyState = emptyReadingState()
          let hadLegacyRaw = false
          let legacyWasCorrupt = false
          try {
            if (typeof localStorage !== 'undefined') {
              const raw = localStorage.getItem(READING_STORAGE_KEY)
              if (raw !== null) {
                hadLegacyRaw = true
                const parsed = readStoredReadingState(raw)
                legacyState = parsed.state
                legacyWasCorrupt = parsed.corrupt
              }
            }
          } catch {
            // localStorage 不可读时不阻断后端初始化，且保留原本地存储不动
          }
          const migRes = await commands.importLegacyReadingState(toReadingStatePayload(legacyState))
          if (generation !== loadGeneration) return
          if (migRes.status === 'ok') {
            snapshot = migRes.data
            if (normalizedTarget !== normalizeLibraryRoot(getLibraryRoot())) {
              const reloaded = await commands.getReadingState(normalizedTarget)
              if (generation !== loadGeneration) return
              if (reloaded.status === 'ok') snapshot = reloaded.data
            }
            if (hadLegacyRaw) {
              try {
                if (legacyWasCorrupt) preserveUnreadableRecord()
                localStorage.removeItem?.(READING_STORAGE_KEY)
              } catch {
                // ignore best-effort cleanup failure
              }
            }
            blockedByLoadFailure = false
          } else {
            readingPersistenceError.value = `${migRes.error.err_title}：${migRes.error.err_message}`
          }
        }
        if (generation !== loadGeneration) return
        activeRoot = normalizedTarget
        const baseState = sanitizeReadingStateValue(snapshot.state) ?? emptyReadingState()
        const buffered = preHydrationBuffers.get(normalizedTarget)
        if (buffered && buffered.ops.length > 0) {
          preHydrationBuffers.delete(normalizedTarget)
          const replayed = replayPreHydrationOps(baseState, buffered.ops)
          hydratedRoot = normalizedTarget
          readingState.value = replayed.state
          blockedByLoadFailure = false
          readingPersistenceError.value = ''
          stageHydratedBackendSave(normalizedTarget, replayed.state, {
            immediate: buffered.immediate,
            forgottenIds: replayed.forgotten,
          })
          if (buffered.immediate) {
            await flushHydratedSave()
          }
        } else {
          preHydrationBuffers.delete(normalizedTarget)
          const wasHydratedBefore = isRootHydrated(normalizedTarget)
          hydratedRoot = normalizedTarget
          if (!wasHydratedBefore || observedMutationSeq === localMutationSeq) {
            readingState.value = baseState
            blockedByLoadFailure = false
            readingPersistenceError.value = ''
          }
        }
      } catch (error) {
        if (generation !== loadGeneration) return
        console.error('加载阅读记录失败', error)
        readingPersistenceError.value = '无法读取阅读记录，新记录仅保存在本次会话。'
      } finally {
        if (inFlightHydration?.generation === generation) {
          inFlightHydration = undefined
        }
      }
    })()
    inFlightHydration = {
      root: normalizedTarget,
      generation,
      mutationSeq: observedMutationSeq,
      promise,
    }
    return promise
  }

  function switchReadingLibraryRoot(nextRoot = getLibraryRoot()): Promise<void> {
    if (!hasReadingBackendIpc()) return Promise.resolve()
    const normalizedNext = normalizeLibraryRoot(nextRoot)
    void flushHydratedSave()
    if (activeRoot !== normalizedNext) {
      const previousRoot = activeRoot
      const orphanBuffer = preHydrationBuffers.get(previousRoot)
      if (orphanBuffer && orphanBuffer.ops.length > 0) {
        preHydrationBuffers.delete(previousRoot)
        void enqueueOrphanPreHydrationFlush(previousRoot, orphanBuffer.ops)
      }
      activeRoot = normalizedNext
      hydratedRoot = undefined
      localMutationSeq++
      readingState.value = emptyReadingState()
    }
    return hydrateReadingState(normalizedNext ?? undefined)
  }

  /** 恢复备份时整批导入：Rust 事务已落盘时同步刷新内存态；纯前端单测回退校验并写入本地存储。 */
  function importReadingStateSnapshot(value: unknown): 'applied' | 'invalid' | 'write-failed' {
    const next = parseReadingStateBackup(value)
    if (!next) return 'invalid'
    if (hasReadingBackendIpc()) {
      cancelPendingReadingStateSave()
      activeRoot = normalizeLibraryRoot(getLibraryRoot())
      hydratedRoot = activeRoot
      try {
        if (blockedByLoadFailure && typeof localStorage !== 'undefined') {
          preserveUnreadableRecord()
        }
        localStorage?.removeItem?.(READING_STORAGE_KEY)
      } catch {
        // ignore best-effort legacy localStorage cleanup
      }
      readingState.value = next
      blockedByLoadFailure = false
      readingPersistenceError.value = ''
      return 'applied'
    }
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
    persistReadingState(recordProgress(readingState.value, progress), {
      immediate: false,
      touchedComicId: progress.comicId,
      preHydrationOp: { kind: 'saveProgress', progress: { ...progress } },
    })
  }

  function toggleReadingBookmark(progress: ReadingProgress) {
    const next = toggleBookmark(readingState.value, progress)
    const id = bookmarkId(progress.comicId, progress.chapterId, progress.page)
    const added = next.bookmarks.some((item) => item.id === id)
    persistReadingState(next, {
      immediate: true,
      touchedComicId: progress.comicId,
      preHydrationOp: added ? { kind: 'upsertBookmark', progress: { ...progress } } : { kind: 'removeBookmark', id },
    })
  }

  /// 删除库存后仅在当前书库根作用域内忘却该漫画的阅读进度与书签，绝不误删其他书库目录中的记录
  function forgetComicReadingState(comicId: number) {
    const restProgress = { ...readingState.value.progress }
    delete restProgress[String(comicId)]
    const bookmarks = readingState.value.bookmarks.filter((item) => item.comicId !== comicId)
    const nextWithViewerRemoved = recordBookViewer(
      { ...readingState.value, progress: restProgress, bookmarks },
      comicId,
      null,
    )
    persistReadingState(nextWithViewerRemoved, {
      immediate: true,
      forgottenComicId: comicId,
      preHydrationOp: { kind: 'forgetComic', comicId },
    })
  }

  function setBookViewer(comicId: number, mode: BookViewer | null) {
    persistReadingState(recordBookViewer(readingState.value, comicId, mode), {
      immediate: true,
      ...(mode !== null ? { touchedComicId: comicId } : {}),
      preHydrationOp: { kind: 'setBookViewer', comicId, mode },
    })
  }

  function removeReadingBookmark(id: string) {
    persistReadingState(
      {
        ...readingState.value,
        bookmarks: readingState.value.bookmarks.filter((item) => item.id !== id),
      },
      {
        immediate: true,
        preHydrationOp: { kind: 'removeBookmark', id },
      },
    )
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
    hydrateReadingState,
    switchReadingLibraryRoot,
    flushReadingStateSave,
    cancelPendingReadingStateSave,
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
