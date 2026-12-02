import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createPinia } from 'pinia'
import { useStore } from '../src/store.ts'
import { READING_STORAGE_KEY } from '../src/utils/readingState.ts'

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
  globalThis.localStorage = storage
  try {
    const store = useStore(createPinia())
    assert.equal(store.importReadingStateSnapshot(snapshot), 'applied')
    assert.equal(store.readingState.progress['12'].page, 8)
    assert.equal(JSON.parse(values.get(READING_STORAGE_KEY)).progress['12'].page, 8)
    assert.equal(store.importReadingStateSnapshot({ version: 2 }), 'invalid')
  } finally {
    delete globalThis.localStorage
  }
})

test('a failed storage write keeps the previous reading state', () => {
  const { storage } = memoryStorage()
  globalThis.localStorage = storage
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
    delete globalThis.localStorage
  }
})

test('a corrupt stored record stays intact through normal saves and is preserved before an explicit restore', () => {
  const { values, storage } = memoryStorage()
  const raw = '{"version":1,"progress":{"12":'
  values.set(READING_STORAGE_KEY, raw)
  globalThis.localStorage = storage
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
    delete globalThis.localStorage
  }
})

test('an unavailable storage read never permits a blind automatic overwrite', () => {
  const { values, storage } = memoryStorage()
  const original = JSON.stringify(snapshot)
  values.set(READING_STORAGE_KEY, original)
  storage.getItem = () => {
    throw new Error('unavailable')
  }
  globalThis.localStorage = storage
  try {
    const store = useStore(createPinia())
    assert.match(store.readingPersistenceError, /无法读取/)
    store.saveReadingProgress({ ...snapshot.progress[12], page: 9 })
    assert.equal(store.readingState.progress[12].page, 9)
    assert.equal(values.get(READING_STORAGE_KEY), original)
  } finally {
    delete globalThis.localStorage
  }
})

test('damaged or partially valid backup preserves stored progress and bookmarks, explicit empty backup clears both', () => {
  const { values, storage } = memoryStorage()
  globalThis.localStorage = storage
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
    delete globalThis.localStorage
  }
})
