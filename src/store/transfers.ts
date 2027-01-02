import { computed, ref } from 'vue'
import { commands, events, type DownloadTaskEvent } from '../bindings.ts'
import type { ProgressData, ProgressesPaneTabName } from '../types.ts'
import { applyDownloadEvent } from '../utils/downloadProgress.ts'

export function createTransfers(
  applyCompletedDownload: (progress: ProgressData, libraryChanged: boolean) => void,
  getRoot: () => string | undefined = () => undefined,
) {
  const progresses = ref<Map<number, ProgressData>>(new Map())
  // 保留其他书库快照以便切回，但所有界面操作只针对当前根目录。
  const libraryProgresses = computed(() => {
    const root = getRoot()
    if (!root) return progresses.value
    return new Map([...progresses.value].filter(([, task]) => task.comic.comicDownloadDir === root))
  })
  const otherLibraryTaskCount = computed(() => {
    let count = 0
    for (const [chapterId, task] of progresses.value) {
      if (!libraryProgresses.value.has(chapterId) && task.state !== 'Completed' && task.state !== 'Cancelled') count++
    }
    return count
  })
  const progressesPaneTabName = ref<ProgressesPaneTabName>('uncompleted')

  const downloadSpeed = ref<string>('')
  /** 当前正在下载的章节页进度（供 Android 通知进度条使用，优先展示已开始拉取页面图片的活跃章节） */
  const activeDownloadPages = computed(() => {
    let fallback: { current: number; total: number } | undefined
    for (const progress of libraryProgresses.value.values()) {
      if (progress.state !== 'Downloading') continue
      const total = progress.totalImgCount ?? 0
      const current = progress.downloadedImgCount ?? 0
      if (total > 0) return { current, total }
      if (!fallback) fallback = { current, total }
    }
    return fallback ?? { current: 0, total: 0 }
  })
  let speedUnlisten: (() => void) | undefined
  let speedListenerPromise: Promise<void> | undefined
  let speedListenerEpoch = 0

  const activeDownloadCount = computed(() => {
    let count = 0
    for (const progress of libraryProgresses.value.values()) {
      if (progress.state === 'Downloading' || progress.state === 'Pending') {
        count++
      }
    }
    return count
  })

  /**
   * 取消当前活跃的第一章（Android 通知栏"取消当前"按钮触发）。
   * 优先取消正在下载（Downloading）的章节，若均在排队（Pending）则取消第一个排队章节，
   * 与通知栏活跃计数口径严格一致。
   */
  async function cancelCurrentDownload(onAccepted?: () => void): Promise<string | null> {
    let target: [number, ProgressData] | undefined
    for (const entry of libraryProgresses.value.entries()) {
      if (entry[1].state === 'Downloading') {
        target = entry
        break
      }
      if (!target && entry[1].state === 'Pending') {
        target = entry
      }
    }
    if (!target) return null
    const [chapterId, progress] = target
    onAccepted?.()
    const result = await commands.cancelDownloadTask(chapterId, progress.taskId)
    if (result.status === 'error') {
      throw new Error(`${result.error.err_title}：${result.error.err_message}`)
    }
    return progress.chapterInfo.chapterTitle
  }

  function initSpeedListener(): Promise<void> {
    if (speedUnlisten) return Promise.resolve()
    if (speedListenerPromise) return speedListenerPromise
    const epoch = ++speedListenerEpoch
    const promise = (async () => {
      const unlisten = await events.downloadSpeedEvent.listen(({ payload: { speed } }) => {
        if (epoch === speedListenerEpoch) downloadSpeed.value = speed
      })
      if (epoch !== speedListenerEpoch) {
        unlisten()
        return
      }
      speedUnlisten = unlisten
    })().catch((error) => {
      if (epoch === speedListenerEpoch) {
        speedListenerPromise = undefined
      }
      throw error
    })
    speedListenerPromise = promise
    return promise
  }

  const taskLoadError = ref('')
  const loadingTasks = ref(false)
  let taskUnlisten: (() => void) | undefined
  let tasksHydrating = true
  let taskListenerPromise: Promise<void> | undefined
  let taskListenerEpoch = 0
  let reloadTasksPromise: Promise<void> | undefined
  let reloadEpoch = 0
  const bufferedTasks: DownloadTaskEvent[] = []
  const dismissedCompleted = new Map<string, number>()
  const lastDownloadBatchOutcome = ref<'idle' | 'completed' | 'interrupted'>('idle')
  let batchHadCompleted = false
  let batchHadNonCompletedEnd = false

  function isActiveTaskState(state: ProgressData['state'] | undefined) {
    return state === 'Downloading' || state === 'Pending'
  }

  function dismissedCompletedKey(chapterId: number, taskId: string) {
    return `${chapterId}:${taskId}`
  }

  function resetProgressHistory() {
    reloadEpoch++
    reloadTasksPromise = undefined
    tasksHydrating = false
    loadingTasks.value = false
    taskLoadError.value = ''
    bufferedTasks.length = 0
    progresses.value.clear()
    dismissedCompleted.clear()
    batchHadCompleted = false
    batchHadNonCompletedEnd = false
    lastDownloadBatchOutcome.value = 'idle'
  }

  function dismissCompletedComicProgresses(comicId?: number) {
    for (const [chapterId, progress] of libraryProgresses.value.entries()) {
      if (progress.state !== 'Completed') continue
      if (comicId !== undefined && progress.comic.id !== comicId) continue
      dismissedCompleted.set(dismissedCompletedKey(chapterId, progress.taskId), progress.revision)
      progresses.value.delete(chapterId)
    }
  }

  function clearCompletedProgresses() {
    dismissCompletedComicProgresses()
  }

  function handleTaskEvent(event: DownloadTaskEvent) {
    const chapterId = event.event === 'Create' ? event.data.chapterInfo.chapterId : event.data.chapterId
    if (event.event === 'Create' && event.data.state === 'Completed') {
      const dismissedRevision = dismissedCompleted.get(dismissedCompletedKey(chapterId, event.data.taskId))
      if (dismissedRevision !== undefined && event.data.revision <= dismissedRevision) return
    } else if (event.event === 'Create') {
      dismissedCompleted.delete(dismissedCompletedKey(chapterId, event.data.taskId))
    }
    const prevActiveCount = tasksHydrating ? 0 : activeDownloadCount.value
    const previous = progresses.value.get(chapterId)?.state
    const progress = applyDownloadEvent(progresses.value, event)
    if (!tasksHydrating && progress) {
      const nextActiveCount = activeDownloadCount.value
      const wasActive = isActiveTaskState(previous)
      const isNowActive = isActiveTaskState(progress.state)
      if (prevActiveCount === 0 && nextActiveCount > 0) {
        batchHadCompleted = false
        batchHadNonCompletedEnd = false
        lastDownloadBatchOutcome.value = 'idle'
      } else if (wasActive && !isNowActive) {
        if (progress.state === 'Completed') batchHadCompleted = true
        else batchHadNonCompletedEnd = true
        if (nextActiveCount === 0) {
          lastDownloadBatchOutcome.value = batchHadCompleted && !batchHadNonCompletedEnd ? 'completed' : 'interrupted'
          batchHadCompleted = false
          batchHadNonCompletedEnd = false
        }
      }
    }
    if (progress?.state === 'Completed' && previous !== 'Completed') {
      progress.chapterInfo.isDownloaded = true
      applyCompletedDownload(progress, !tasksHydrating)
    }
    if (
      !tasksHydrating &&
      (event.event === 'Create' || progress?.state === 'Completed' || progress?.state === 'Cancelled')
    ) {
      trimProgressHistory()
    }
  }
  async function reloadTasks() {
    // 并发调用共享同一个进行中的请求；resetProgressHistory 会推进 reloadEpoch 并清空旧 promise，
    // 确保备份恢复或重置后重新发起新快照请求且不会被恢复前的慢响应回灌。
    if (reloadTasksPromise) return reloadTasksPromise
    const epoch = ++reloadEpoch
    const promise: Promise<void> = (async () => {
      loadingTasks.value = true
      tasksHydrating = true
      taskLoadError.value = ''
      try {
        const snapshots = await commands.getDownloadTasks()
        if (epoch !== reloadEpoch) return
        const snapshotIds = new Set(snapshots.map((snapshot) => snapshot.chapterInfo.chapterId))
        for (const chapterId of [...progresses.value.keys()]) {
          if (!snapshotIds.has(chapterId)) {
            progresses.value.delete(chapterId)
          }
        }
        for (const snapshot of snapshots) handleTaskEvent({ event: 'Create', data: snapshot })
        trimProgressHistory()
      } catch (error) {
        if (epoch === reloadEpoch) {
          taskLoadError.value = String(error)
        }
        throw error
      } finally {
        if (epoch === reloadEpoch) {
          tasksHydrating = false
          loadingTasks.value = false
          for (const event of bufferedTasks.splice(0)) handleTaskEvent(event)
          reloadTasksPromise = undefined
        }
      }
    })()
    reloadTasksPromise = promise
    return promise
  }
  function initDownloadListener(): Promise<void> {
    if (taskListenerPromise) return taskListenerPromise
    const epoch = ++taskListenerEpoch
    let localUnlisten: (() => void) | undefined
    const promise = (async () => {
      tasksHydrating = true
      bufferedTasks.length = 0
      const rawUnlisten = await events.downloadTaskEvent.listen(({ payload }) => {
        if (epoch !== taskListenerEpoch) return
        if (tasksHydrating) bufferedTasks.push(payload)
        else handleTaskEvent(payload)
      })
      let stopped = false
      const safeUnlisten = () => {
        if (stopped) return
        stopped = true
        rawUnlisten()
      }
      if (epoch !== taskListenerEpoch) {
        safeUnlisten()
        return
      }
      localUnlisten = safeUnlisten
      taskUnlisten = safeUnlisten
      await reloadTasks()
      if (epoch !== taskListenerEpoch) {
        safeUnlisten()
      }
    })().catch((error) => {
      localUnlisten?.()
      localUnlisten = undefined
      if (epoch === taskListenerEpoch) {
        tasksHydrating = false
        bufferedTasks.length = 0
        taskUnlisten?.()
        taskUnlisten = undefined
        taskListenerPromise = undefined
      }
      throw error
    })
    taskListenerPromise = promise
    return promise
  }

  function trimProgressHistory() {
    const maxHistorySize = 500
    let terminalCount = 0
    for (const progress of progresses.value.values()) {
      if (progress.state === 'Completed' || progress.state === 'Cancelled') {
        terminalCount++
      }
    }
    if (terminalCount <= maxHistorySize) return

    for (const [chapterId, progress] of progresses.value) {
      if (terminalCount <= maxHistorySize) break
      if (progress.state === 'Completed' || progress.state === 'Cancelled') {
        progresses.value.delete(chapterId)
        terminalCount--
      }
    }
  }

  function disposeTransferListeners() {
    speedListenerEpoch++
    speedUnlisten?.()
    speedUnlisten = undefined
    speedListenerPromise = undefined
    taskListenerEpoch++
    taskUnlisten?.()
    taskUnlisten = undefined
    taskListenerPromise = undefined
    reloadEpoch++
    reloadTasksPromise = undefined
    bufferedTasks.length = 0
    tasksHydrating = false
  }

  return {
    progresses,
    libraryProgresses,
    otherLibraryTaskCount,
    progressesPaneTabName,
    downloadSpeed,
    activeDownloadPages,
    activeDownloadCount,
    cancelCurrentDownload,
    initSpeedListener,
    initDownloadListener,
    disposeTransferListeners,
    reloadTasks,
    taskLoadError,
    loadingTasks,
    clearCompletedProgresses,
    resetProgressHistory,
    lastDownloadBatchOutcome,
    dismissCompletedComicProgresses,
  }
}
