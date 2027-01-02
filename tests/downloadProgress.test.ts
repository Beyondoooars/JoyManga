import { test } from 'node:test'
import assert from 'node:assert/strict'
import { ref } from 'vue'
import { createPinia } from 'pinia'

Object.defineProperty(globalThis, 'localStorage', {
  value: { getItem: () => null, setItem: () => {}, removeItem: () => {} },
  configurable: true,
  writable: true,
})

const { commands, events } = await import('../src/bindings.ts')
const { useStore } = await import('../src/store.ts')
const { createTransfers } = await import('../src/store/transfers.ts')
const { applyDownloadEvent, describeFailure, failureKindLabels } = await import('../src/utils/downloadProgress.ts')

function snapshot(revision, state = 'Downloading', taskId = 'first', overrides = {}) {
  return {
    event: 'Create',
    data: {
      taskId,
      revision,
      state,
      comic: { id: 1 },
      chapterInfo: { chapterId: 12 },
      downloadedImgCount: 2,
      totalImgCount: 4,
      errorMessage: null,
      stage: 'downloading',
      failure: null,
      attempts: 1,
      imageFailures: [],
      ...overrides,
    },
  }
}

test('only the current library participates in display, batch status and notification cancellation', async (t) => {
  const root = ref('/a')
  const store = createTransfers(
    () => {},
    () => root.value,
  )
  const cancel = t.mock.method(commands, 'cancelDownloadTask', async () => ({ status: 'ok' }))
  for (const [id, dir] of [
    [11, '/a'],
    [12, '/a/sub'],
  ]) {
    store.progresses.value.set(
      id,
      snapshot(id, 'Pending', 'task-' + id, {
        comic: { id: 1, name: '书', comicDownloadDir: dir },
        chapterInfo: { chapterId: id, chapterTitle: String(id) },
      }).data,
    )
  }
  assert.deepEqual([...store.libraryProgresses.value.keys()], [11])
  assert.equal(store.otherLibraryTaskCount.value, 1)
  assert.equal(store.activeDownloadCount.value, 1)
  await store.cancelCurrentDownload()
  assert.deepEqual(cancel.mock.calls[0].arguments, [11, 'task-11'])
  root.value = '/a/sub'
  assert.deepEqual([...store.libraryProgresses.value.keys()], [12])
  await store.cancelCurrentDownload()
  assert.deepEqual(cancel.mock.calls[1].arguments, [12, 'task-12'])
})

test('reset while snapshots are loading releases event buffering without a second reload', async (t) => {
  const transfers = createTransfers(() => {})
  let emit
  t.mock.method(events.downloadTaskEvent, 'listen', async (fn) => {
    emit = fn
    return () => {}
  })
  const old = Promise.withResolvers()
  let initial = true
  t.mock.method(commands, 'getDownloadTasks', async () => {
    if (initial) {
      initial = false
      return []
    }
    return old.promise
  })
  await transfers.initDownloadListener()
  const pending = transfers.reloadTasks()
  transfers.resetProgressHistory()
  old.resolve([snapshot(8, 'Paused', 'old').data])
  await pending
  emit({ payload: snapshot(1, 'Pending', 'fresh') })
  assert.equal(transfers.loadingTasks.value, false)
  assert.equal(transfers.progresses.value.get(12)?.taskId, 'fresh')
  assert.equal(transfers.activeDownloadCount.value, 1)
  transfers.disposeTransferListeners()
})

test('late startup snapshot cannot roll back a newer completion event', () => {
  const tasks = new Map()
  applyDownloadEvent(tasks, snapshot(10))
  applyDownloadEvent(tasks, {
    event: 'Update',
    data: {
      chapterId: 12,
      revision: 12,
      state: 'Completed',
      stage: 'done',
      downloadedImgCount: 4,
      totalImgCount: 4,
      errorMessage: null,
      failure: null,
      attempts: 1,
      imageFailures: [],
    },
  })
  applyDownloadEvent(tasks, snapshot(11))
  assert.equal(tasks.get(12).state, 'Completed')
  assert.equal(tasks.get(12).percentage, 100)
})

test('retry resets the previous failure and ignores stale events', () => {
  const tasks = new Map()
  const failed = snapshot(15, 'Failed', 'first', {
    stage: 'downloading',
    failure: {
      kind: 'network',
      message: '第 3 张图片读取超时',
      retryable: true,
      stage: 'downloading',
      attempts: 1,
      line: 'img.example',
      at: 1,
    },
    attempts: 1,
  })
  failed.data.errorMessage = '第 3 张图片读取超时'
  applyDownloadEvent(tasks, failed)
  assert.equal(tasks.get(12).errorMessage, failed.data.errorMessage)
  assert.equal(tasks.get(12).indicator, '下载失败 · 网络问题')
  applyDownloadEvent(tasks, snapshot(16, 'Pending', 'retry', { stage: 'queued', attempts: 1 }))
  applyDownloadEvent(tasks, failed)
  assert.equal(tasks.get(12).taskId, 'retry')
  assert.equal(tasks.get(12).errorMessage, null)
  assert.equal(tasks.get(12).failure, null)
  assert.equal(tasks.get(12).state, 'Pending')
})

test('restored paused tasks have a correct indicator before the first live event', () => {
  const tasks = new Map()
  applyDownloadEvent(tasks, snapshot(1, 'Paused'))
  assert.equal(tasks.get(12).indicator, '已暂停 2/4')
  assert.equal(tasks.get(12).percentage, 50)
})

test('stage overrides the indicator only while downloading', () => {
  const tasks = new Map()
  applyDownloadEvent(
    tasks,
    snapshot(1, 'Downloading', 'meta', { stage: 'fetchMeta', downloadedImgCount: 0, totalImgCount: 0 }),
  )
  assert.equal(tasks.get(12).indicator, '获取章节信息')

  applyDownloadEvent(tasks, snapshot(2, 'Downloading', 'verify', { stage: 'verifying' }))
  assert.equal(tasks.get(12).indicator, '校验中 2/4')

  applyDownloadEvent(tasks, snapshot(3, 'Paused', 'paused', { stage: 'verifying' }))
  assert.equal(tasks.get(12).indicator, '已暂停 2/4')
})

test('failure summary carries kind, stage, attempts and line', () => {
  const failure = {
    kind: 'storage',
    message: 'no space left on device',
    retryable: false,
    stage: 'archiving',
    attempts: 3,
    line: 'cdn.example',
    at: 1,
  }
  assert.equal(describeFailure(failure), '存储失败 · 归档阶段 · 第 3 次尝试 · cdn.example')
  assert.equal(describeFailure(null), '')
  assert.equal(failureKindLabels.upstream, '站点异常')
})

test('a notification cancels Downloading first, falls back to Pending, and ignores Paused', async (t) => {
  const transfers = createTransfers(() => {})
  const target = new EventTarget()
  let cancellation
  target.addEventListener('cancel', (event) => {
    cancellation = transfers.cancelCurrentDownload(() => event.preventDefault())
  })
  let finishCommand
  const cancelledIds = []
  t.mock.method(commands, 'cancelDownloadTask', (chapterId) => {
    cancelledIds.push(chapterId)
    return new Promise((resolve) => {
      finishCommand = resolve
    })
  })

  // 暂停中的任务不计入活跃下载，不接单
  transfers.progresses.value.set(11, snapshot(1, 'Paused').data)
  assert.equal(target.dispatchEvent(new Event('cancel', { cancelable: true })), true)
  assert.equal(await cancellation, null)
  assert.deepEqual(cancelledIds, [])

  // 仅有排队任务（Pending）时，可取消首个排队任务，与通知栏活跃计数口径一致
  transfers.progresses.value.set(
    12,
    snapshot(2, 'Pending', 'queued', {
      chapterInfo: { chapterId: 12, chapterTitle: 'Queued chapter' },
    }).data,
  )
  assert.equal(target.dispatchEvent(new Event('cancel', { cancelable: true })), false)
  assert.deepEqual(cancelledIds, [12])
  finishCommand({ status: 'ok', data: null })
  assert.equal(await cancellation, 'Queued chapter')

  // 同时存在 Pending 与 Downloading 时，优先取消正在下载的章节
  transfers.progresses.value.set(
    13,
    snapshot(3, 'Downloading', 'active', {
      chapterInfo: { chapterId: 13, chapterTitle: 'Test chapter' },
    }).data,
  )
  assert.equal(target.dispatchEvent(new Event('cancel', { cancelable: true })), false)
  assert.deepEqual(cancelledIds, [12, 13])
  finishCommand({ status: 'ok', data: null })
  assert.equal(await cancellation, 'Test chapter')
})

test('transfer grouping counts queued chapter identities and preserves chapter actions in both tabs', async () => {
  const { groupTransfers } = await import('../src/utils/transferGroups.ts')
  const rows = [
    [8, 'Completed', 1],
    [9, 'Failed', 1],
    [10, 'Pending', 1],
    [11, 'Cancelled', 1],
    [12, 'Paused', 2],
  ].map(([id, state, comicId]) => [id, { state, comic: { id: comicId, name: String(comicId) } }])
  const [group, other] = groupTransfers(rows, 'uncompleted')
  assert.deepEqual([group.total, group.completed, group.failed, other.total], [3, 1, 1, 1])
  assert.deepEqual(
    group.entries.map(([id]) => id),
    [10, 9],
  )
  assert.deepEqual(
    groupTransfers(rows, 'completed').map((g) => g.entries.map(([id]) => id)),
    [[8]],
  )
})

test('queues larger than 500 chapters retain newly completed tasks and resetProgressHistory invalidates stale reloadTasks', async (t) => {
  const transfers = createTransfers(() => {})
  let call = 0
  let resolveFirst
  t.mock.method(commands, 'getDownloadTasks', () => {
    call++
    if (call === 1) {
      return new Promise((resolve) => {
        resolveFirst = resolve
      })
    }
    const items = []
    for (let i = 1; i <= 520; i++) {
      items.push({
        ...snapshot(1, i === 1 ? 'Completed' : 'Pending', `t-${i}`, {
          chapterInfo: { chapterId: i, chapterTitle: `Ch ${i}` },
        }).data,
      })
    }
    return Promise.resolve(items)
  })

  const staleReload = transfers.reloadTasks()
  transfers.resetProgressHistory()
  const freshReload = transfers.reloadTasks()
  await freshReload

  // Pre-reset slow response resolves late with zombie chapter 9999 and must be ignored
  resolveFirst([
    snapshot(1, 'Pending', 'zombie', {
      chapterInfo: { chapterId: 9999, chapterTitle: 'Zombie' },
    }).data,
  ])
  await staleReload

  assert.equal(transfers.progresses.value.has(9999), false)
  assert.equal(transfers.progresses.value.size, 520)
  // First completed chapter among 520 queued chapters must NOT be pruned prematurely
  assert.equal(transfers.progresses.value.get(1)?.state, 'Completed')
})

test('disposing state or transfer listeners while listen() is in-flight immediately unlistens late resolves', async (t) => {
  const store = useStore(createPinia())
  const configListen = Promise.withResolvers<() => void>()
  const speedListen = Promise.withResolvers<() => void>()
  const taskListen = Promise.withResolvers<() => void>()
  let configUnlistened = 0
  let speedUnlistened = 0
  let taskUnlistened = 0

  t.mock.method(events.configChangedEvent, 'listen', () => configListen.promise)
  t.mock.method(events.downloadSpeedEvent, 'listen', () => speedListen.promise)
  t.mock.method(events.downloadTaskEvent, 'listen', () => taskListen.promise)
  const getTasks = t.mock.method(commands, 'getDownloadTasks', async () => [])

  const stateInit = store.initStateListeners()
  const speedInit = store.initSpeedListener()
  const taskInit = store.initDownloadListener()

  store.disposeStateListeners()
  store.disposeTransferListeners()

  configListen.resolve(() => {
    configUnlistened++
  })
  speedListen.resolve(() => {
    speedUnlistened++
  })
  taskListen.resolve(() => {
    taskUnlistened++
  })

  await Promise.all([stateInit, speedInit, taskInit])
  assert.equal(configUnlistened, 1)
  assert.equal(speedUnlistened, 1)
  assert.equal(taskUnlistened, 1)
  assert.equal(getTasks.mock.callCount(), 0)
})
