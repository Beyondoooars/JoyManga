import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createPinia } from 'pinia'

Object.defineProperty(globalThis, 'localStorage', {
  value: { getItem: () => null, setItem: () => {}, removeItem: () => {} },
  configurable: true,
  writable: true,
})

const { commands } = await import('../src/bindings.ts')
const { useStore } = await import('../src/store.ts')

function deferred() {
  let resolve
  const promise = new Promise((res) => {
    resolve = res
  })
  return { promise, resolve }
}

const comic = { id: 1000, name: '测试漫画', is_favorite: false, chapterInfos: [] }

test('revisiting account and settings from the sidebar cannot create a back loop', () => {
  const store = useStore(createPinia())
  store.currentTabName = 'favorite'
  store.openAccount()
  store.openSettings()
  store.openAccount()
  assert.equal(store.closeAccount(), true)
  assert.equal(store.currentTabName, 'favorite')
  store.openSettings()
  store.openAccount()
  store.openSettings()
  assert.equal(store.closeSettings(), true)
  assert.equal(store.currentTabName, 'favorite')
  store.openAccount()
  store.openSettings()
  assert.equal(store.closeSettings(), true)
  assert.equal(store.currentTabName, 'account')
  assert.equal(store.closeAccount(), true)
  assert.equal(store.currentTabName, 'favorite')
})

test('opening transfers invalidates an in-flight comic detail request', async () => {
  const store = useStore(createPinia())
  const pending = deferred()
  const originalGetComic = commands.getComic
  commands.getComic = () => pending.promise
  try {
    const opening = store.openComic(comic.id)
    store.openTransfers()
    pending.resolve({ status: 'ok', data: comic })
    assert.deepEqual(await opening, { status: 'stale' })
    assert.equal(store.chapterDetailShowing, false)
    assert.equal(store.currentTabName, 'downloaded')
  } finally {
    commands.getComic = originalGetComic
  }
})

test('failed favorite probe does not permanently suppress a retry', async () => {
  const store = useStore(createPinia())
  store.applySession({ sessionEpoch: 1, profile: { uid: 'first' } })
  store.favoriteStatuses.set(comic.id, undefined)
  const originalGetComic = commands.getComic
  let calls = 0
  commands.getComic = async () => {
    calls++
    return { status: 'ok', data: { ...comic, is_favorite: true } }
  }
  try {
    await store.probeComicFavorite(comic.id)
    assert.equal(calls, 1)
    assert.equal(store.favoriteStatuses.get(comic.id), true)
    await store.probeComicFavorite(comic.id)
    assert.equal(calls, 1)
  } finally {
    commands.getComic = originalGetComic
  }
})

test('keyword search invalidates an in-flight comic detail request', async () => {
  const store = useStore(createPinia())
  const pending = deferred()
  const originalGetComic = commands.getComic
  commands.getComic = () => pending.promise
  try {
    const opening = store.openComic(comic.id)
    store.searchKeyword('  作者  ')
    pending.resolve({ status: 'ok', data: comic })
    assert.deepEqual(await opening, { status: 'stale' })
    assert.equal(store.chapterDetailShowing, false)
    assert.equal(store.currentTabName, 'search')
    assert.equal(store.pendingSearchKeyword, '作者')
  } finally {
    commands.getComic = originalGetComic
  }
})

test('blank keyword leaves the current detail request untouched', async () => {
  const store = useStore(createPinia())
  const pending = deferred()
  const originalGetComic = commands.getComic
  commands.getComic = () => pending.promise
  try {
    const opening = store.openComic(comic.id)
    store.searchKeyword('   ')
    pending.resolve({ status: 'ok', data: comic })
    const result = await opening
    assert.equal(result.status, 'ok')
    assert.equal(store.chapterDetailShowing, true)
    assert.equal(store.pickedComic.id, comic.id)
  } finally {
    commands.getComic = originalGetComic
  }
})
