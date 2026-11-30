import { computed, ref } from 'vue'
import { commands, events, type DownloadTaskEvent } from '../bindings.ts'
import type { ProgressData, ProgressesPaneTabName } from '../types.ts'
import { applyDownloadEvent } from '../utils/downloadProgress.ts'

export function createTransfers(applyCompletedDownload: (progress: ProgressData, libraryChanged: boolean) => void) {
  const progresses = ref<Map<number, ProgressData>>(new Map())
  const progressesPaneTabName = ref<ProgressesPaneTabName>('uncompleted')

  const downloadSpeed = ref<string>('')
  /** 当前正在下载的章节页进度（供 Android 通知进度条使用） */
  const activeDownloadPages = computed(() => {
    for (const progress of progresses.value.values()) {
      if (progress.state !== 'Downloading') continue
      return { current: progress.downloadedImgCount ?? 0, total: progress.totalImgCount ?? 0 }
    }
    return { current: 0, total: 0 }
  })
  let speedUnlisten: (() => void) | undefined
  let speedListenerPromise: Promise<void> | undefined

  const activeDownloadCount = computed(() => {
    let count = 0
    for (const progress of progresses.value.values()) {
      if (progress.state === 'Downloading' || progress.state === 'Pending') {
        count++
      }
    }
    return count
  })

  /**
   * 取消当前正在下载的第一章（Android 通知栏"取消当前"按钮触发）。
   * 只挑 Downloading 状态的任务，避免误取消排队中的章节。
   */
  async function cancelCurrentDownload(onAccepted?: () => void): Promise<string | null> {
    for (const [chapterId, progress] of progresses.value) {
      if (progress.state !== 'Downloading') continue
      onAccepted?.()
      const result = await commands.cancelDownloadTask(chapterId)
      if (result.status === 'error') {
        throw new Error(`${result.error.err_title}：${result.error.err_message}`)
      }
      return progress.chapterInfo.chapterTitle
    }
    return null
  }

  function initSpeedListener(): Promise<void> {
    if (speedUnlisten) return Promise.resolve()
    if (speedListenerPromise) return speedListenerPromise
    speedListenerPromise = (async () => {
      speedUnlisten = await events.downloadSpeedEvent.listen(({ payload: { speed } }) => {
        downloadSpeed.value = speed
      })
    })().catch((error) => {
      speedListenerPromise = undefined
      throw error
    })
    return speedListenerPromise
  }

  const taskLoadError = ref('')
  const loadingTasks = ref(false)
  let taskUnlisten: (() => void) | undefined
  let tasksHydrating = true
  let taskListenerPromise: Promise<void> | undefined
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
    progresses.value.clear()
    dismissedCompleted.clear()
    batchHadCompleted = false
    batchHadNonCompletedEnd = false
    lastDownloadBatchOutcome.value = 'idle'
  }

  function dismissCompletedComicProgresses(comicId?: number) {
    for (const [chapterId, progress] of progresses.value.entries()) {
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
    const prevActiveCount = activeDownloadCount.value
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
    trimProgressHistory()
  }
  let reloadTasksPromise: Promise<void> | undefined
  async function reloadTasks() {
    // 并发调用共享同一个进行中的请求：调用方要么等到最新快照，要么收到同一个错误，
    // 不会出现“清空队列后 reload 被静默跳过、列表空到下一次事件”的情况。
    if (reloadTasksPromise) return reloadTasksPromise
    reloadTasksPromise = (async () => {
      loadingTasks.value = true; tasksHydrating = true; taskLoadError.value = ''
      try {
        const snapshots = await commands.getDownloadTasks()
        for (const snapshot of snapshots) handleTaskEvent({ event: 'Create', data: snapshot })
      } catch (error) {
        taskLoadError.value = String(error)
        throw error
      } finally {
        tasksHydrating = false; loadingTasks.value = false
        for (const event of bufferedTasks.splice(0)) handleTaskEvent(event)
        reloadTasksPromise = undefined
      }
    })()
    return reloadTasksPromise
  }
  function initDownloadListener(): Promise<void> {
    if (taskListenerPromise) return taskListenerPromise
    taskListenerPromise = (async () => {
      taskUnlisten = await events.downloadTaskEvent.listen(({ payload }) => {
        if (tasksHydrating) bufferedTasks.push(payload)
        else handleTaskEvent(payload)
      })
      await reloadTasks()
    })().catch((error) => {
      taskUnlisten?.(); taskListenerPromise = undefined
      throw error
    })
    return taskListenerPromise
  }

  function trimProgressHistory() {
    const maxHistorySize = 500
    if (progresses.value.size <= maxHistorySize) return

    for (const [chapterId, progress] of progresses.value) {
      if (progresses.value.size <= maxHistorySize) break
      if (progress.state === 'Completed' || progress.state === 'Cancelled') {
        progresses.value.delete(chapterId)
      }
    }
  }

  return {
    progresses,
    progressesPaneTabName,
    downloadSpeed,
    activeDownloadPages,
    activeDownloadCount,
    cancelCurrentDownload,
    initSpeedListener,
    initDownloadListener,
    reloadTasks,
    taskLoadError,
    loadingTasks,
    clearCompletedProgresses,
    resetProgressHistory,
    lastDownloadBatchOutcome,
    dismissCompletedComicProgresses,
  }
}
