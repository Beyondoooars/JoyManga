import { test } from 'node:test'
import assert from 'node:assert/strict'
import { ref } from 'vue'
import { createPinia } from 'pinia'

Object.defineProperty(globalThis, 'localStorage', {
  value: { getItem: () => null, setItem: () => {}, removeItem: () => {} },
  configurable: true,
  writable: true,
})

const { createLibrary } = await import('../src/store/library.ts')
const { commands, events } = await import('../src/bindings.ts')
const { useStore } = await import('../src/store.ts')

const ok = (data) => ({ status: 'ok', data })
const snapshot = (comics, complete = true, root = 'library') => ({ comics, complete, root, revision: 0 })

function deferred() {
  let resolve
  const promise = new Promise((res) => {
    resolve = res
  })
  return { promise, resolve }
}

function makeSnapshot(comicId, chapterId, state = 'Completed') {
  return {
    taskId: `task-${comicId}-${chapterId}`,
    revision: 1,
    state,
    comic: {
      id: comicId,
      name: `Comic ${comicId}`,
      comicDownloadDir: `/lib/${comicId}`,
      isDownloaded: true,
      chapterInfos: [],
    },
    chapterInfo: {
      chapterId,
      chapterTitle: `Ch ${chapterId}`,
      order: 1,
      isDownloaded: true,
      chapterDownloadDir: `/lib/${comicId}/${chapterId}.cbz`,
    },
    downloadedImgCount: 10,
    totalImgCount: 10,
    errorMessage: null,
    stage: state === 'Completed' ? 'Completed' : 'Downloading',
    failure: null,
    attempts: 1,
    retryable: false,
    bytesDownloaded: 1024,
  }
}

test('cold-start discovery badges survive unrelated live downloads before library loads', () => {
  const store = useStore(createPinia())
  const epoch0 = store.downloadedLibraryResetEpoch

  assert.equal(store.isComicDownloaded(100, true, epoch0), true)
  assert.equal(store.isComicDownloaded(200, false, epoch0), false)

  store.markComicDownloaded(200)
  store.invalidateDownloadedLibrary()

  assert.equal(store.isComicDownloaded(100, true, epoch0), true)
  assert.equal(store.isComicDownloaded(200, false, epoch0), true)
})

test('hydrated completed tasks do not revive deleted badges while live completions mark comic downloaded', async () => {
  const store = useStore(createPinia())
  const originalListen = events.downloadTaskEvent.listen
  const originalGetTasks = commands.getDownloadTasks
  let emitTask

  events.downloadTaskEvent.listen = async (handler) => {
    emitTask = handler
    return () => {}
  }
  commands.getDownloadTasks = async () => [makeSnapshot(300, 3001, 'Completed')]

  try {
    await store.initDownloadListener()
    // Historical Completed task hydrated from disk must NOT mark comic as downloaded
    assert.equal(store.isComicDownloaded(300, false), false)

    // Live completion arrives after hydration
    store.downloadedComicsStale = false
    emitTask({ payload: { event: 'Create', data: makeSnapshot(400, 4001, 'Completed') } })
    assert.equal(store.isComicDownloaded(400, false), true)
    assert.equal(store.downloadedComicsStale, true)
  } finally {
    events.downloadTaskEvent.listen = originalListen
    commands.getDownloadTasks = originalGetTasks
  }
})

test('markComicRemoved immediately updates badges, downloadedComics, and pickedComic markers, and allows re-download', async () => {
  const store = useStore(createPinia())
  const originalGetDownloaded = commands.getDownloadedComics
  const comic100 = {
    id: 100,
    name: 'Book 100',
    is_favorite: false,
    isDownloaded: true,
    comicDownloadDir: '/lib/100.cbz',
    chapterInfos: [
      { chapterId: 1001, chapterTitle: 'Ch 1', order: 1, isDownloaded: true, chapterDownloadDir: '/lib/100.cbz' },
    ],
  }
  const comic200 = {
    id: 200,
    name: 'Book 200',
    is_favorite: false,
    isDownloaded: true,
    comicDownloadDir: '/lib/200.cbz',
    chapterInfos: [],
  }
  commands.getDownloadedComics = async () => ok(snapshot([comic100, comic200]))

  try {
    await store.refreshDownloadedComics()
    store.showComic(structuredClone(comic100))
    assert.equal(store.isComicDownloaded(100, true), true)
    assert.equal(store.downloadedComicIds.has(100), true)

    store.markComicRemoved(100)
    assert.equal(store.isComicDownloaded(100, true), false)
    assert.equal(store.downloadedComicIds.has(100), false)
    assert.deepEqual(
      store.downloadedComics.map((c) => c.id),
      [200],
    )
    assert.equal(store.pickedComic.isDownloaded, false)
    assert.equal(store.pickedComic.comicDownloadDir, null)
    assert.equal(store.pickedComic.chapterInfos[0].isDownloaded, false)

    // Re-downloading in the same session restores badge immediately
    store.markComicDownloaded(100)
    assert.equal(store.isComicDownloaded(100, false), true)
    assert.equal(store.downloadedComicIds.has(100), true)
  } finally {
    commands.getDownloadedComics = originalGetDownloaded
  }
})

test('invalidateDownloadedLibrary({ clear: true }) invalidates old epoch discovery badges and pickedComic', () => {
  const store = useStore(createPinia())
  const oldEpoch = store.downloadedLibraryResetEpoch
  store.showComic({
    id: 500,
    name: 'Book 500',
    is_favorite: false,
    isDownloaded: true,
    comicDownloadDir: '/old/500.cbz',
    chapterInfos: [
      { chapterId: 5001, chapterTitle: 'Ch 1', order: 1, isDownloaded: true, chapterDownloadDir: '/old/500.cbz' },
    ],
  })
  store.markComicDownloaded(501)
  assert.equal(store.isComicDownloaded(500, true, oldEpoch), true)
  assert.equal(store.isComicDownloaded(501, false, oldEpoch), true)

  store.invalidateDownloadedLibrary({ clear: true })
  assert.notEqual(store.downloadedLibraryResetEpoch, oldEpoch)
  assert.equal(store.isComicDownloaded(500, true, oldEpoch), false)
  assert.equal(store.isComicDownloaded(501, false, oldEpoch), false)
  assert.equal(store.pickedComic.isDownloaded, false)
  assert.equal(store.pickedComic.comicDownloadDir, null)
})

test('stale refreshDownloadedComics scan cannot overwrite newer removal state', async () => {
  const store = useStore(createPinia())
  const originalGetDownloaded = commands.getDownloadedComics
  let pendingScan = deferred()
  commands.getDownloadedComics = () => pendingScan.promise

  try {
    const staleRefresh = store.refreshDownloadedComics()
    store.markComicRemoved(100)
    store.invalidateDownloadedLibrary()

    pendingScan.resolve(ok(snapshot([{ id: 100, name: 'Stale', chapterInfos: [] }])))
    assert.equal(await staleRefresh, false)
    assert.equal(store.isComicDownloaded(100, true), false)

    pendingScan = deferred()
    const freshRefresh = store.refreshDownloadedComics()
    pendingScan.resolve(ok(snapshot([{ id: 200, name: 'Fresh', chapterInfos: [] }])))
    assert.equal(await freshRefresh, true)
    assert.equal(store.isComicDownloaded(100), false)
    assert.equal(store.isComicDownloaded(200), true)
  } finally {
    commands.getDownloadedComics = originalGetDownloaded
  }
})

function tagSnapshot(name) {
  return ok({ tags: [{ id: 'tag', name, color: 'pink' }], comicTags: { 42: ['tag'] } })
}

test('old tag writes cannot cross a switch or a reset back to the same path', async (t) => {
  let root = 'A'
  const library = createLibrary(ref(), () => root)
  const old = deferred()
  t.mock.method(commands, 'createLibraryTag', () => old.promise)
  t.mock.method(commands, 'getLibraryTags', async (dir) => tagSnapshot(dir))
  const pending = library.createLibraryTag('old', 'pink')
  const queued = library.createLibraryTag('queued', 'pink')
  root = 'B'
  library.invalidateDownloadedLibrary({ clear: true })
  await library.refreshLibraryTags()
  assert.equal(library.getComicTags(42)[0].name, 'B')
  root = 'A'
  library.invalidateDownloadedLibrary({ clear: true })
  await library.refreshLibraryTags()
  old.resolve(tagSnapshot('old'))
  await assert.rejects(pending, /书库已切换/)
  await assert.rejects(queued, /书库已切换/)
  assert.equal(commands.createLibraryTag.mock.callCount(), 1)
  assert.equal(library.getComicTags(42)[0].name, 'A')
})

test('earlier tag queries cannot undo an edit, newer query or removal', async (t) => {
  const library = createLibrary(ref(), () => 'A')
  const beforeEdit = deferred()
  const beforeRefresh = deferred()
  const queries = [beforeEdit.promise, beforeRefresh.promise, tagSnapshot('newest')]
  t.mock.method(commands, 'getLibraryTags', () => queries.shift())
  t.mock.method(commands, 'updateLibraryTag', async () => tagSnapshot('edited'))
  const first = library.refreshLibraryTags()
  await library.updateLibraryTag('tag', 'edited', 'pink')
  beforeEdit.resolve(tagSnapshot('old'))
  await first
  assert.equal(library.getComicTags(42)[0].name, 'edited')
  const second = library.refreshLibraryTags()
  await library.refreshLibraryTags()
  library.markComicRemoved(42)
  beforeRefresh.resolve(tagSnapshot('stale'))
  await second
  assert.equal(library.libraryTags.value[0].name, 'newest')
  assert.deepEqual(library.getComicTags(42), [])
})

test('concurrent consumers share a library scan until the library changes', async (t) => {
  const store = useStore(createPinia())
  const earlier = deferred()
  const later = deferred()
  const results = [earlier.promise, later.promise]
  const scan = t.mock.method(commands, 'getDownloadedComics', () => results.shift())

  const first = store.refreshDownloadedComics()
  const concurrent = store.refreshDownloadedComics()
  assert.equal(scan.mock.callCount(), 1)

  store.invalidateDownloadedLibrary({ clear: true })
  const newLibrary = store.refreshDownloadedComics()
  assert.equal(scan.mock.callCount(), 2)
  earlier.resolve(ok(snapshot([{ id: 100, name: 'Earlier', chapterInfos: [] }])))
  assert.deepEqual(await Promise.all([first, concurrent]), [false, false])
  const otherConsumer = store.refreshDownloadedComics()
  assert.equal(scan.mock.callCount(), 2)

  later.resolve(ok(snapshot([{ id: 200, name: 'Current', chapterInfos: [] }])))
  assert.deepEqual(await Promise.all([newLibrary, otherConsumer]), [true, true])
  assert.deepEqual(
    store.downloadedComics.map((comic) => comic.id),
    [200],
  )
})

test('markComicRemoved with deletedFiles clears Completed download progresses for that comic only', async () => {
  const store = useStore(createPinia())
  const originalListen = events.downloadTaskEvent.listen
  const originalGetTasks = commands.getDownloadTasks
  let emitTask

  events.downloadTaskEvent.listen = async (handler) => {
    emitTask = handler
    return () => {}
  }
  commands.getDownloadTasks = async () => []

  try {
    await store.initDownloadListener()
    emitTask({ payload: { event: 'Create', data: makeSnapshot(700, 7001, 'Completed') } })
    emitTask({ payload: { event: 'Create', data: makeSnapshot(800, 8001, 'Completed') } })
    assert.equal(store.progresses.has(7001), true)
    assert.equal(store.progresses.has(8001), true)

    store.markComicRemoved(700, { deletedFiles: true })
    assert.equal(store.progresses.has(7001), false)
    assert.equal(store.progresses.has(8001), true)
    // Dismissed completed task with same revision is suppressed if re-emitted
    emitTask({ payload: { event: 'Create', data: makeSnapshot(700, 7001, 'Completed') } })
    assert.equal(store.progresses.has(7001), false)
  } finally {
    events.downloadTaskEvent.listen = originalListen
    commands.getDownloadTasks = originalGetTasks
  }
})

test('Tauri scan errors preserve the prior snapshot and only a real empty array confirms emptiness', async (t) => {
  const store = useStore(createPinia())
  const storageError = { err_title: '读取本地书库失败', err_message: '目录不可读', kind: 'Storage' }
  const comic = { id: 700, name: 'Still visible', chapterInfos: [] }
  const wire = [
    () => Promise.resolve(snapshot([comic])),
    () => Promise.reject(storageError),
    () => Promise.reject(new Error('worker failed')),
    () => Promise.resolve(snapshot([])),
  ]
  const originalWindow = Object.getOwnPropertyDescriptor(globalThis, 'window')
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: {
      __TAURI_INTERNALS__: {
        invoke(command) {
          assert.equal(command, 'get_downloaded_comics')
          return wire.shift()()
        },
      },
    },
  })
  t.after(() => {
    if (originalWindow) Object.defineProperty(globalThis, 'window', originalWindow)
    else delete globalThis.window
  })

  assert.equal(await store.refreshDownloadedComics(), true)
  await assert.rejects(store.refreshDownloadedComics(), (error) => error === storageError)
  assert.deepEqual(
    store.downloadedComics.map(({ id }) => id),
    [700],
  )
  assert.equal(store.downloadedComicsLoaded, true)
  assert.equal(store.downloadedComicsStale, true)
  assert.equal(store.isComicDownloaded(701, false), null)
  assert.match(store.libraryRefreshError, /目录不可读/)
  await assert.rejects(store.refreshDownloadedComics(), /worker failed/)
  assert.deepEqual(
    store.downloadedComics.map(({ id }) => id),
    [700],
  )
  assert.equal(await store.refreshDownloadedComics(), true)
  assert.deepEqual(store.downloadedComics, [])
  assert.equal(store.downloadedComicsStale, false)
  assert.equal(store.libraryRefreshError, '')
})

test('partial scan confirms only readable comics while retaining diagnostic details', async (t) => {
  const store = useStore(createPinia())
  const comic = { id: 703, name: 'Readable', chapterInfos: [] }
  const diagnosis = { kind: 'Partial', message: '书库扫描未完整', skipped: ['未读到子目录'] }
  const results = [ok(snapshot([comic], false)), ok(snapshot([comic]))]
  t.mock.method(commands, 'getDownloadedComics', async () => results.shift())
  t.mock.method(commands, 'diagnoseLibrary', async () => ok(diagnosis))

  assert.equal(await store.refreshDownloadedComics(), true)
  assert.deepEqual(
    store.downloadedComics.map(({ id }) => id),
    [703],
  )
  assert.equal(store.isComicDownloaded(703, false), true)
  assert.equal(store.isComicDownloaded(704, false), null)
  assert.equal(store.isComicDownloaded(705, true), null)
  await store.refreshLibraryDiagnosis()
  assert.deepEqual(store.libraryDiagnosis, diagnosis)

  assert.equal(await store.refreshDownloadedComics(), true)
  assert.equal(store.isComicDownloaded(704, false), false)
})

test('failed first scan stays unloaded and obsolete scan errors cannot mark a new library stale', async (t) => {
  const store = useStore(createPinia())
  const earlier = deferred()
  const storageError = { status: 'error', error: { err_message: '书库有更新，请重试' } }
  const results = [Promise.resolve(storageError), earlier.promise, Promise.resolve(ok(snapshot([])))]
  t.mock.method(commands, 'getDownloadedComics', () => results.shift())

  await assert.rejects(store.refreshDownloadedComics())
  assert.equal(store.downloadedComicsLoaded, false)
  assert.equal(store.downloadedComicsStale, true)
  const old = store.refreshDownloadedComics()
  store.invalidateDownloadedLibrary({ clear: true })
  assert.equal(await store.refreshDownloadedComics(), true)
  earlier.resolve(storageError)
  assert.equal(await old, false)
  assert.equal(store.downloadedComicsStale, false)
  assert.equal(store.libraryRefreshError, '')
})

test('diagnosis failure preserves the last diagnosis and can be retried', async (t) => {
  const store = useStore(createPinia())
  const earlier = deferred()
  const diagnosis = { kind: 'Unreadable', message: '权限已撤销', skipped: [] }
  const failure = { status: 'error', error: { err_message: '诊断任务失败' } }
  const results = [Promise.resolve(ok(diagnosis)), Promise.resolve(failure), earlier.promise, Promise.resolve(ok(null))]
  t.mock.method(commands, 'diagnoseLibrary', () => results.shift())

  await store.refreshLibraryDiagnosis()
  await store.refreshLibraryDiagnosis()
  assert.deepEqual(store.libraryDiagnosis, diagnosis)
  assert.match(store.libraryDiagnosisError, /诊断任务失败/)
  const previous = store.refreshLibraryDiagnosis()
  await store.refreshLibraryDiagnosis()
  earlier.resolve(failure)
  await previous
  assert.equal(store.libraryDiagnosis, null)
  assert.equal(store.libraryDiagnosisError, '')
})

test('archive progress survives missed start and snapshots and late events respect the library root', () => {
  const selected = ref({ id: 23, isDownloaded: false, comicDownloadDir: null, chapterInfos: [] })
  const root = ref('A')
  const library = createLibrary(selected, () => root.value)
  const event = (root, revision, name, fields) => ({
    root,
    revision,
    change: { event: name, data: { comicId: 23, runId: 1, ...fields } },
  })
  const progress = event('A', 4, 'Progress', { stage: 'packing', current: 1, total: 2 })
  library.handleArchiveSnapshot({ revision: 4, events: [progress] })
  assert.equal(library.isArchiving(23), true)
  root.value = 'B'
  assert.equal(library.isArchiving(23), false)
  library.handleArchiveEvent(event('A', 5, 'End', { archivePath: '/A/23.cbz' }))
  assert.equal(selected.value.comicDownloadDir, null)
  assert.equal(library.isComicDownloaded(23, false), false)
  assert.equal(library.isComicDownloaded(23), null)
  const error = event('B', 8, 'Error', { failure: { message: 'B error' } })
  library.handleArchiveEvent(error)
  library.handleArchiveSnapshot({ revision: 7, events: [] })
  assert.equal(library.archiveFailure(23).message, 'B error')
  library.handleArchiveEvent(event('B', 6, 'End', { archivePath: '/B/old.cbz' }))
  assert.equal(library.archiveFailure(23).message, 'B error')
  library.handleArchiveSnapshot({ revision: 9, events: [] })
  assert.equal(library.archiveFailure(23), undefined)
})

test('isComicDownloaded preserves null before library loads and resolves from store once loaded or updated', async (t) => {
  const store = useStore(createPinia())
  const epoch = store.downloadedLibraryResetEpoch

  assert.equal(store.isComicDownloaded(901, null, epoch), null)
  assert.equal(store.isComicDownloaded(902, null, epoch), null)

  store.markComicDownloaded(901)
  assert.equal(store.isComicDownloaded(901, null, epoch), true)
  assert.equal(store.isComicDownloaded(902, null, epoch), null)

  store.markComicRemoved(901)
  assert.equal(store.isComicDownloaded(901, null, epoch), false)

  t.mock.method(commands, 'getDownloadedComics', async () =>
    ok(snapshot([{ id: 903, name: 'Loaded', chapterInfos: [] }])),
  )
  assert.equal(await store.refreshDownloadedComics(), true)
  assert.equal(store.isComicDownloaded(903, null, epoch), true)
  assert.equal(store.isComicDownloaded(902, null, epoch), false)
})
