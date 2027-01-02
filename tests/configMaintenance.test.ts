import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createPinia } from 'pinia'
import { nextTick } from 'vue'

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

async function flushMicrotasks() {
  for (let i = 0; i < 4; i++) {
    await Promise.resolve()
  }
}

function makeConfig(overrides = {}) {
  return {
    revision: 1,
    username: '',
    password: '',
    downloadDir: 'initial-directory',
    proxyMode: 'System',
    proxyHost: '127.0.0.1',
    proxyPort: 7890,
    chapterConcurrency: 3,
    imgConcurrency: 8,
    apiDomainMode: 'Domain1',
    customApiDomain: '',
    imageDomainMode: 'Domain1',
    customImageDomain: '',
    ...overrides,
  }
}

test('maintenance waits for an in-flight save, cancels stale pending save, and skips restored config', async () => {
  const store = useStore(createPinia())
  const originalSaveConfig = commands.saveConfig
  let pendingSave = deferred()
  let saveCalls = 0
  const savedSnapshots = []
  commands.saveConfig = async (snapshot) => {
    saveCalls++
    savedSnapshots.push(snapshot.downloadDir)
    return pendingSave.promise
  }

  try {
    const initial = makeConfig({ revision: 1, downloadDir: 'dir-1' })
    store.applyConfig(initial, true)
    store.enableConfigAutoSave()

    // Trigger an edit and flush it so save #1 is in-flight
    store.config.downloadDir = 'dir-edited'
    await nextTick()
    const firstFlush = store.flushPendingConfigSave()
    await flushMicrotasks()
    assert.equal(saveCalls, 1)

    let restoreStarted = false
    const restored = makeConfig({ revision: 2, downloadDir: 'restored-directory' })
    const restoring = store.runConfigMaintenance(async () => {
      restoreStarted = true
      store.applyConfig(restored, true)
    })

    await nextTick()
    assert.equal(restoreStarted, false)
    await assert.rejects(
      store.runConfigMaintenance(async () => {}),
      /配置维护正在进行/,
    )

    // Resolve in-flight save #1 with server response
    pendingSave.resolve({ status: 'ok', data: makeConfig({ revision: 2, downloadDir: 'dir-edited' }) })
    await Promise.all([firstFlush, restoring])

    assert.equal(restoreStarted, true)
    assert.equal(store.config.downloadDir, 'restored-directory')
    assert.equal(saveCalls, 1, 'restored config must not trigger an auto-save')
    assert.equal(store.configMaintenanceInProgress, false)

    // Subsequent user edit resumes auto-save cleanly
    pendingSave = deferred()
    store.config.downloadDir = 'user-changed-directory'
    await nextTick()
    const secondFlush = store.flushPendingConfigSave()
    await flushMicrotasks()
    assert.equal(saveCalls, 2)
    assert.equal(savedSnapshots[1], 'user-changed-directory')
    pendingSave.resolve({ status: 'ok', data: makeConfig({ revision: 3, downloadDir: 'user-changed-directory' }) })
    await secondFlush
  } finally {
    store.disableConfigAutoSave()
    commands.saveConfig = originalSaveConfig
  }
})

test('maintenance cancels an un-flushed pending debounce edit before applying restored config', async () => {
  const store = useStore(createPinia())
  const originalSaveConfig = commands.saveConfig
  let saveCalls = 0
  commands.saveConfig = async (snapshot) => {
    saveCalls++
    return { status: 'ok', data: snapshot }
  }

  try {
    store.applyConfig(makeConfig({ revision: 1, downloadDir: 'dir-1' }), true)
    store.enableConfigAutoSave()

    // Edit schedules the 400ms timer but is not flushed yet
    store.config.downloadDir = 'stale-edit'
    await nextTick()

    const restored = makeConfig({ revision: 2, downloadDir: 'restored-dir' })
    await store.runConfigMaintenance(async () => {
      store.applyConfig(restored, true)
    })
    await store.flushPendingConfigSave()
    await flushMicrotasks()
    assert.equal(saveCalls, 0)
    assert.equal(store.config.downloadDir, 'restored-dir')
  } finally {
    store.disableConfigAutoSave()
    commands.saveConfig = originalSaveConfig
  }
})

test('failed maintenance releases the guard for the next attempt', async () => {
  const store = useStore(createPinia())
  await assert.rejects(
    store.runConfigMaintenance(async () => {
      throw new Error('write failed')
    }),
    /write failed/,
  )
  assert.equal(store.configMaintenanceInProgress, false)
  assert.equal(await store.runConfigMaintenance(async () => 'retried'), 'retried')
})

test('reverting edit within debounce window cancels pending save and reverts during in-flight save trigger follow-up', async (t) => {
  const store = useStore(createPinia())
  const originalSaveConfig = commands.saveConfig
  const savedSnapshots = []
  let inFlightSave
  commands.saveConfig = async (snapshot) => {
    savedSnapshots.push(snapshot.downloadDir)
    if (inFlightSave) return inFlightSave.promise
    return { status: 'ok', data: { ...snapshot, revision: (snapshot.revision ?? 1) + 1 } }
  }

  try {
    store.applyConfig(makeConfig({ revision: 1, downloadDir: 'initial-dir' }), true)
    store.enableConfigAutoSave()

    t.mock.timers.enable({ apis: ['setTimeout'] })

    // 1. 400ms 内改完又改回原值：取消防抖，不触发保存
    store.config.downloadDir = 'temp-dir'
    await nextTick()
    store.config.downloadDir = 'initial-dir'
    await nextTick()
    t.mock.timers.tick(500)
    await flushMicrotasks()
    assert.equal(savedSnapshots.length, 0)

    // 2. 一次保存已发出、尚未返回前又改回原值：第一个返回不能覆盖本地还原，并继续排入第二次保存
    inFlightSave = deferred()
    store.config.downloadDir = 'dir-edited'
    await nextTick()
    store.flushPendingConfigSave()
    await flushMicrotasks()
    assert.deepEqual(savedSnapshots, ['dir-edited'])

    store.config.downloadDir = 'initial-dir'
    await nextTick()
    store.flushPendingConfigSave()

    const firstDeferred = inFlightSave
    inFlightSave = undefined
    firstDeferred.resolve({ status: 'ok', data: makeConfig({ revision: 2, downloadDir: 'dir-edited' }) })
    await flushMicrotasks()
    await nextTick()
    await flushMicrotasks()

    assert.deepEqual(savedSnapshots, ['dir-edited', 'initial-dir'])
    assert.equal(store.config.downloadDir, 'initial-dir')
  } finally {
    t.mock.timers.reset()
    store.disableConfigAutoSave()
    commands.saveConfig = originalSaveConfig
  }
})

test('local edit during maintenance is automatically flushed after maintenance lock releases and settings returns to source tab', async (t) => {
  const store = useStore(createPinia())
  const originalSaveConfig = commands.saveConfig
  const savedDirs = []
  commands.saveConfig = async (snapshot) => {
    savedDirs.push(snapshot.downloadDir)
    return { status: 'ok', data: { ...snapshot, revision: (snapshot.revision ?? 1) + 1 } }
  }

  try {
    t.mock.timers.enable({ apis: ['setTimeout'] })
    store.applyConfig(makeConfig({ revision: 1, downloadDir: 'dir-1' }), true)
    store.enableConfigAutoSave()

    const gate = deferred()
    const running = store.runConfigMaintenance(async () => {
      await gate.promise
    })
    await flushMicrotasks()

    // User modifies config while maintenance is running
    store.config.downloadDir = 'edited-during-maintenance'
    await nextTick()
    assert.deepEqual(savedDirs, [])

    gate.resolve()
    await running
    t.mock.timers.tick(500)
    await flushMicrotasks()
    assert.deepEqual(savedDirs, ['edited-during-maintenance'])

    // Navigation: openSettings from 'account' returns directly to 'account'
    store.currentTabName = 'account'
    store.openSettings()
    assert.equal(store.currentTabName, 'settings')
    store.closeSettings()
    assert.equal(store.currentTabName, 'account')
  } finally {
    t.mock.timers.reset()
    store.disableConfigAutoSave()
    commands.saveConfig = originalSaveConfig
  }
})
