import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { webcrypto } from 'node:crypto'
import { test } from 'node:test'

const bridgeWindow = new EventTarget()
Object.defineProperty(globalThis, 'window', { value: bridgeWindow, configurable: true })
Object.defineProperty(globalThis, 'navigator', {
  value: { userAgent: 'Mozilla/5.0 (Linux; Android 7.0)' },
  configurable: true,
})
const { exportToAndroidDownloads, withAndroidSelection } = await import('../src/utils/androidStorage.ts')

const uuidV4 = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/
const backupPath = '/tmp/backup.json'

function mockBridge(t, webCrypto) {
  const originalCrypto = Object.getOwnPropertyDescriptor(globalThis, 'crypto')
  Object.defineProperty(globalThis, 'crypto', { value: webCrypto, configurable: true })
  t.after(() => Object.defineProperty(globalThis, 'crypto', originalCrypto))

  const respond = (detail) => bridgeWindow.dispatchEvent(new CustomEvent('jm-mobile-result', { detail }))
  const bridge = {
    pickDocuments: t.mock.fn((requestId) => respond({ requestId, paths: [backupPath] })),
    exportDocuments: t.mock.fn((requestId) => respond({ requestId, exported: 1 })),
    discardImports: t.mock.fn(),
  }
  bridgeWindow.JmAndroid = bridge
  return bridge
}

test('SAF uses native randomUUID when available', async (t) => {
  const cryptoWithRandomUuid = {
    randomUUID: t.mock.fn(() => webcrypto.randomUUID()),
    getRandomValues: t.mock.fn(),
  }
  const bridge = mockBridge(t, cryptoWithRandomUuid)

  assert.equal(await withAndroidSelection('backup', async ([path]) => path), backupPath)
  const exported = await exportToAndroidDownloads(backupPath)

  const [pick, publish] = cryptoWithRandomUuid.randomUUID.mock.calls
  assert.equal(cryptoWithRandomUuid.randomUUID.mock.callCount(), 2)
  assert.equal(cryptoWithRandomUuid.getRandomValues.mock.callCount(), 0)
  assert.match(pick.result, uuidV4)
  assert.match(publish.result, uuidV4)
  assert.deepEqual(bridge.pickDocuments.mock.calls[0].arguments, [pick.result, 'backup'])
  assert.deepEqual(bridge.discardImports.mock.calls[0].arguments, [pick.result])
  assert.deepEqual(bridge.exportDocuments.mock.calls[0].arguments, [publish.result, backupPath])
  assert.deepEqual(exported, { requestId: publish.result, exported: 1 })
})

test('SAF uses getRandomValues to build v4 UUIDs without randomUUID', async (t) => {
  const randomBytes = [
    Buffer.from('919108f752d133205bacf847db4148a8', 'hex'),
    new Uint8Array(16),
  ]
  const bridge = mockBridge(t, {
    getRandomValues: t.mock.fn((bytes) => {
      assert.ok(bytes instanceof Uint8Array)
      assert.equal(bytes.length, 16)
      bytes.set(randomBytes.shift())
      return bytes
    }),
  })

  assert.equal(await withAndroidSelection('backup', async ([path]) => path), backupPath)
  const exported = await exportToAndroidDownloads(backupPath)

  const pickId = '919108f7-52d1-4320-9bac-f847db4148a8'
  const exportId = '00000000-0000-4000-8000-000000000000'
  assert.deepEqual(bridge.pickDocuments.mock.calls[0].arguments, [pickId, 'backup'])
  assert.deepEqual(bridge.discardImports.mock.calls[0].arguments, [pickId])
  assert.deepEqual(bridge.exportDocuments.mock.calls[0].arguments, [exportId, backupPath])
  assert.deepEqual(exported, { requestId: exportId, exported: 1 })
})
