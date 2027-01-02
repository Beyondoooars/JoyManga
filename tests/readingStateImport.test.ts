import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createPinia } from 'pinia'

function installLocalStorage(value) {
  Object.defineProperty(globalThis, 'localStorage', {
    value,
    configurable: true,
    writable: true,
  })
}

installLocalStorage(undefined)

const { commands } = await import('../src/bindings.ts')
const { useStore } = await import('../src/store.ts')
const { READING_STORAGE_KEY } = await import('../src/utils/readingState.ts')

function memoryStorage() {
  const values = new Map()
  return {
    values,
    storage: {
      getItem: (key) => values.get(key) ?? null,
      setItem: (key, value) => values.set(key, String(value)),
    },
  }
}

const snapshot = {
  version: 1,
  progress: {
    12: {
      comicId: 12,
      chapterId: 25,
      comicTitle: '测试漫画',
      chapterTitle: '第一章',
      page: 8,
      totalPages: 20,
      updatedAt: 123,
    },
  },
  bookmarks: [],
}

test('importing a backup snapshot writes storage before replacing state', () => {
  const { values, storage } = memoryStorage()
  installLocalStorage(storage)
  try {
    const store = useStore(createPinia())
    assert.equal(store.importReadingStateSnapshot(snapshot), 'applied')
    assert.equal(store.readingState.progress['12'].page, 8)
    assert.equal(JSON.parse(values.get(READING_STORAGE_KEY)).progress['12'].page, 8)
    assert.equal(store.importReadingStateSnapshot({ version: 2 }), 'invalid')
  } finally {
    installLocalStorage(undefined)
  }
})

test('a failed storage write keeps the previous reading state', () => {
  const { storage } = memoryStorage()
  installLocalStorage(storage)
  try {
    const store = useStore(createPinia())
    storage.setItem = () => {
      throw new Error('quota exceeded')
    }
    assert.equal(store.importReadingStateSnapshot(snapshot), 'write-failed')
    assert.deepEqual(store.readingState.progress, {})
    assert.deepEqual(store.readingState.bookmarks, [])
    assert.match(store.readingPersistenceError, /保存失败/)
  } finally {
    installLocalStorage(undefined)
  }
})

test('a corrupt stored record stays intact through normal saves and is preserved before an explicit restore', () => {
  const { values, storage } = memoryStorage()
  const raw = '{"version":1,"progress":{"12":'
  values.set(READING_STORAGE_KEY, raw)
  installLocalStorage(storage)
  try {
    const store = useStore(createPinia())
    assert.match(store.readingPersistenceError, /已损坏/)
    store.saveReadingProgress(snapshot.progress[12])
    store.toggleReadingBookmark(snapshot.progress[12])
    assert.equal(store.readingState.bookmarks.length, 1)
    assert.equal(values.get(READING_STORAGE_KEY), raw)

    const write = storage.setItem
    storage.setItem = () => {
      throw new Error('quota exceeded')
    }
    assert.equal(store.importReadingStateSnapshot(snapshot), 'write-failed')
    assert.equal(values.get(READING_STORAGE_KEY), raw)
    storage.setItem = write

    assert.equal(store.importReadingStateSnapshot(snapshot), 'applied')
    assert.deepEqual(JSON.parse(values.get(READING_STORAGE_KEY)), snapshot)
    const recovery = [...values.entries()].find(([key]) => key.startsWith(READING_STORAGE_KEY + '.recovery-'))
    assert.equal(recovery?.[1], raw)
    assert.equal(store.readingPersistenceError, '')
  } finally {
    installLocalStorage(undefined)
  }
})

test('an unavailable storage read never permits a blind automatic overwrite', () => {
  const { values, storage } = memoryStorage()
  const original = JSON.stringify(snapshot)
  values.set(READING_STORAGE_KEY, original)
  storage.getItem = () => {
    throw new Error('unavailable')
  }
  installLocalStorage(storage)
  try {
    const store = useStore(createPinia())
    assert.match(store.readingPersistenceError, /无法读取/)
    store.saveReadingProgress({ ...snapshot.progress[12], page: 9 })
    assert.equal(store.readingState.progress[12].page, 9)
    assert.equal(values.get(READING_STORAGE_KEY), original)
  } finally {
    installLocalStorage(undefined)
  }
})

test('damaged or partially valid backup preserves stored progress and bookmarks, explicit empty backup clears both', () => {
  const { values, storage } = memoryStorage()
  installLocalStorage(storage)
  try {
    const store = useStore(createPinia())
    const valid = snapshot.progress[12]
    store.saveReadingProgress(valid)
    store.toggleReadingBookmark(valid)
    const original = values.get(READING_STORAGE_KEY)
    const malformed = { ...valid, comicId: 13, page: valid.totalPages + 1 }
    for (const backup of [
      { ...snapshot, progress: { 13: valid } },
      { ...snapshot, progress: { 13: malformed } },
      { ...snapshot, progress: { ...snapshot.progress, 13: malformed } },
      { ...snapshot, bookmarks: [{ ...valid, id: 'wrong-page' }] },
      { version: 1, progress: [], bookmarks: [] },
      { version: 1, bookmarks: [] },
    ]) {
      assert.equal(store.importReadingStateSnapshot(backup), 'invalid')
      assert.equal(values.get(READING_STORAGE_KEY), original)
      assert.deepEqual(store.readingState, JSON.parse(original))
    }
    const empty = { version: 1, progress: {}, bookmarks: [] }
    assert.equal(store.importReadingStateSnapshot(empty), 'applied')
    assert.deepEqual(JSON.parse(values.get(READING_STORAGE_KEY)), empty)
  } finally {
    installLocalStorage(undefined)
  }
})

test('hydrates from Rust reading-state IPC, migrates legacy localStorage once, and isolates forgetComicReadingState per library root', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const { values, storage } = memoryStorage()
  storage.removeItem = (key: string) => {
    values.delete(key)
  }
  const legacyPayload = {
    version: 1,
    progress: {
      12: snapshot.progress[12],
      99: {
        comicId: 99,
        chapterId: 901,
        comicTitle: '跨库共享漫画',
        chapterTitle: '第1话',
        page: 5,
        totalPages: 20,
        updatedAt: 500,
      },
    },
    bookmarks: [{ ...snapshot.progress[12], id: '12:25:8' }],
    bookViewers: { 12: 'Scroll' },
  }
  values.set(READING_STORAGE_KEY, JSON.stringify(legacyPayload))
  installLocalStorage(storage)

  let localStorageMigrated = false
  let legacyStore = { progress: {}, bookmarks: [] as Array<Record<string, unknown>>, bookViewers: {} }
  const libraries = new Map<
    string,
    {
      progress: Record<string, Record<string, unknown>>
      bookmarks: Array<Record<string, unknown>>
      bookViewers: Record<string, string>
      forgotten: Set<string>
    }
  >()

  function mergedFor(root: string) {
    const scope = libraries.get(root)
    const isForgotten = (cid: string) => scope?.forgotten.has(cid) ?? false
    const progress: Record<string, Record<string, unknown>> = {}
    for (const [cid, p] of Object.entries(legacyStore.progress)) {
      if (!isForgotten(cid)) progress[cid] = structuredClone(p)
    }
    for (const [cid, p] of Object.entries(scope?.progress ?? {})) {
      if (!isForgotten(cid)) progress[cid] = structuredClone(p)
    }
    const bookmarks = [
      ...(scope?.bookmarks ?? []),
      ...legacyStore.bookmarks.filter((bm) => !isForgotten(String(bm.comicId))),
    ]
    const bookViewers: Record<string, string> = {}
    for (const [cid, v] of Object.entries(legacyStore.bookViewers)) {
      if (!isForgotten(cid)) bookViewers[cid] = v
    }
    for (const [cid, v] of Object.entries(scope?.bookViewers ?? {})) {
      if (!isForgotten(cid)) bookViewers[cid] = v
    }
    return {
      version: 1,
      progress,
      bookmarks,
      ...(Object.keys(bookViewers).length > 0 ? { bookViewers } : {}),
    }
  }

  t.mock.method(commands, 'getReadingState', async (root: string | null) => ({
    status: 'ok' as const,
    data: { state: mergedFor(root ?? '/lib-a'), localStorageMigrated },
  }))
  const importSpy = t.mock.method(commands, 'importLegacyReadingState', async (state: Record<string, unknown>) => {
    legacyStore = structuredClone({
      progress: (state.progress as Record<string, Record<string, unknown>>) ?? {},
      bookmarks: (state.bookmarks as Array<Record<string, unknown>>) ?? [],
      bookViewers: (state.bookViewers as Record<string, string>) ?? {},
    })
    localStorageMigrated = true
    return {
      status: 'ok' as const,
      data: { state: mergedFor('/lib-a'), localStorageMigrated: true },
    }
  })
  const saveSpy = t.mock.method(
    commands,
    'saveReadingState',
    async (root: string | null, state: Record<string, unknown>, forgottenIds: string[] | null) => {
      const key = root ?? '/lib-a'
      const scope = libraries.get(key) ?? { progress: {}, bookmarks: [], bookViewers: {}, forgotten: new Set() }
      const next = structuredClone(state)
      for (const id of forgottenIds ?? []) {
        scope.forgotten.add(id)
        delete (next.progress as Record<string, unknown>)?.[id]
      }
      scope.progress = (next.progress as Record<string, Record<string, unknown>>) ?? {}
      scope.bookmarks = (next.bookmarks as Array<Record<string, unknown>>) ?? []
      scope.bookViewers = (next.bookViewers as Record<string, string>) ?? {}
      libraries.set(key, scope)
      return {
        status: 'ok' as const,
        data: { state: mergedFor(key), localStorageMigrated },
      }
    },
  )

  try {
    const store = useStore(createPinia())
    store.applyConfig(
      {
        downloadDir: '/lib-a',
        username: '',
        password: '',
        proxyMode: 'NoProxy',
        proxyHost: '127.0.0.1',
        proxyPort: 7890,
        chapterConcurrency: 2,
        imgConcurrency: 8,
        apiDomainMode: 'Auto',
        customApiDomain: '',
        imageDomainMode: 'Domain3',
        customImageDomain: '',
      },
      true,
    )
    await store.hydrateReadingState('/lib-a')

    // Legacy localStorage migrated once and cleaned up
    assert.equal(importSpy.mock.callCount(), 1)
    assert.equal(values.has(READING_STORAGE_KEY), false)
    assert.equal(store.readingState.progress['12'].page, 8)
    assert.equal(store.readingState.bookViewers?.['12'], 'Scroll')

    // Synchronous 0ms page-turn update + 300ms debounced IPC save in Library A
    store.saveReadingProgress({ ...snapshot.progress[12], page: 14, updatedAt: 600 })
    assert.equal(store.readingState.progress['12'].page, 14)
    assert.equal(saveSpy.mock.callCount(), 0)
    t.mock.timers.tick(300)
    await store.flushReadingStateSave()
    assert.equal(saveSpy.mock.callCount(), 1)
    assert.equal(saveSpy.mock.calls[0].arguments[0], '/lib-a')

    // Switch to Library B and delete comic 12 in Library B
    store.applyConfig({ ...store.authoritativeConfig!, downloadDir: '/lib-b', revision: 2 }, true)
    await store.hydrateReadingState('/lib-b')
    assert.equal(store.readingState.progress['12'].page, 8) // sees legacy baseline in B, not A's local page 14
    store.forgetComicReadingState(12)
    await store.flushReadingStateSave()
    assert.equal(store.readingState.progress['12'], undefined)
    assert.equal(store.readingState.bookmarks.length, 0)
    assert.deepEqual(saveSpy.mock.calls.at(-1)?.arguments[2], ['12'])

    // Switch back to Library A: comic 12's progress (page 14), bookmark, and bookViewer remain 100% intact!
    store.applyConfig({ ...store.authoritativeConfig!, downloadDir: '/lib-a', revision: 3 }, true)
    await store.hydrateReadingState('/lib-a')
    assert.equal(store.readingState.progress['12'].page, 14)
    assert.equal(store.readingState.bookmarks.length, 1)
    assert.equal(store.readingState.bookViewers?.['12'], 'Scroll')
    assert.equal(importSpy.mock.callCount(), 1)
  } finally {
    installLocalStorage(undefined)
  }
})

test('defers backend save until initial hydration completes and overlays pre-hydration mutations without wiping existing bookmarks or bookViewers', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const { storage } = memoryStorage()
  installLocalStorage(storage)

  const existing88 = {
    comicId: 88,
    chapterId: 301,
    comicTitle: '既有书库漫画88',
    chapterTitle: '第6话',
    page: 6,
    totalPages: 24,
    updatedAt: 300,
  }
  const existing77 = {
    comicId: 77,
    chapterId: 201,
    comicTitle: '待移除漫画77',
    chapterTitle: '第3话',
    page: 3,
    totalPages: 18,
    updatedAt: 250,
  }
  const existing66 = {
    comicId: 66,
    chapterId: 101,
    comicTitle: '移除单条书签漫画66',
    chapterTitle: '第9话',
    page: 9,
    totalPages: 30,
    updatedAt: 200,
  }

  let backendLibB = {
    version: 1,
    progress: {
      88: existing88,
      77: existing77,
      66: existing66,
    } as Record<string, Record<string, unknown>>,
    bookmarks: [
      { ...existing88, id: '88:301:6' },
      { ...existing77, id: '77:201:3' },
      { ...existing66, id: '66:101:9' },
    ] as Array<Record<string, unknown>>,
    bookViewers: {
      88: 'RightToLeft',
      77: 'LeftToRight',
    } as Record<string, string>,
  }

  let releaseLibBHydration!: () => void
  const libBGate = new Promise<void>((resolve) => {
    releaseLibBHydration = resolve
  })

  t.mock.method(commands, 'getReadingState', async (root: string | null) => {
    if (root === '/lib-b') {
      await libBGate
      return {
        status: 'ok' as const,
        data: { state: structuredClone(backendLibB), localStorageMigrated: true },
      }
    }
    return {
      status: 'ok' as const,
      data: { state: { version: 1, progress: {}, bookmarks: [] }, localStorageMigrated: true },
    }
  })

  const saveCalls: Array<{
    root: string | null
    state: Record<string, unknown>
    forgottenIds: string[] | null
  }> = []
  t.mock.method(
    commands,
    'saveReadingState',
    async (root: string | null, state: Record<string, unknown>, forgottenIds: string[] | null) => {
      const cloned = structuredClone(state)
      saveCalls.push({ root, state: cloned, forgottenIds })
      if (root === '/lib-b') {
        backendLibB = {
          version: 1,
          progress: (cloned.progress as Record<string, Record<string, unknown>>) ?? {},
          bookmarks: (cloned.bookmarks as Array<Record<string, unknown>>) ?? [],
          bookViewers: (cloned.bookViewers as Record<string, string>) ?? {},
        }
      }
      return {
        status: 'ok' as const,
        data: { state: structuredClone(backendLibB), localStorageMigrated: true },
      }
    },
  )

  try {
    const store = useStore(createPinia())
    store.applyConfig(
      {
        downloadDir: '/lib-a',
        username: '',
        password: '',
        proxyMode: 'NoProxy',
        proxyHost: '127.0.0.1',
        proxyPort: 7890,
        chapterConcurrency: 2,
        imgConcurrency: 8,
        apiDomainMode: 'Auto',
        customApiDomain: '',
        imageDomainMode: 'Domain3',
        customImageDomain: '',
      },
      true,
    )
    await store.hydrateReadingState('/lib-a')

    // Switch to /lib-b: switchReadingLibraryRoot clears memory state and begins async getReadingState('/lib-b')
    store.applyConfig({ ...store.authoritativeConfig!, downloadDir: '/lib-b', revision: 2 }, true)
    const hydrationPromise = store.hydrateReadingState('/lib-b')

    // Mutate while /lib-b hydration is still in flight
    const new12 = { ...snapshot.progress[12], page: 15, updatedAt: 900 }
    store.saveReadingProgress(new12)
    store.toggleReadingBookmark(new12)
    store.setBookViewer(12, 'Scroll')
    store.removeReadingBookmark('66:101:9')
    store.forgetComicReadingState(77)

    // UI updates synchronously in 0ms, while backend save is strictly held back until hydration completes
    assert.equal(store.readingState.progress['12'].page, 15)
    assert.equal(store.readingState.bookViewers?.['12'], 'Scroll')
    assert.equal(saveCalls.length, 0)
    t.mock.timers.tick(300)
    await Promise.resolve()
    assert.equal(saveCalls.length, 0)

    // Complete /lib-b hydration and flush
    releaseLibBHydration()
    await hydrationPromise
    await store.flushReadingStateSave()

    assert.equal(saveCalls.length, 1)
    assert.equal(saveCalls[0].root, '/lib-b')
    assert.deepEqual(saveCalls[0].forgottenIds, ['77'])

    // Untouched existing progress, bookmarks, and bookViewers in /lib-b remain 100% intact
    assert.equal(store.readingState.progress['88'].page, 6)
    assert.equal(store.readingState.progress['66'].page, 9)
    assert.equal(store.readingState.progress['77'], undefined)
    assert.equal(store.readingState.progress['12'].page, 15)
    assert.deepEqual(
      store.readingState.bookmarks.map((bm) => bm.id),
      ['12:25:15', '88:301:6'],
    )
    assert.deepEqual(store.readingState.bookViewers, {
      88: 'RightToLeft',
      12: 'Scroll',
    })
  } finally {
    installLocalStorage(undefined)
  }
})
