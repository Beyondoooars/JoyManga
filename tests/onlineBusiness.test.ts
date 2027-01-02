import test from 'node:test'
import assert from 'node:assert/strict'
import { createPinia } from 'pinia'

Object.defineProperty(globalThis, 'localStorage', {
  value: { getItem: () => null, setItem: () => {}, removeItem: () => {} },
  configurable: true,
  writable: true,
})

const { events } = await import('../src/bindings.ts')
const { useStore } = await import('../src/store.ts')

test('online local-state warning is deduplicated by key across unrelated notices', async (context) => {
  const store = useStore(createPinia())
  let listener
  let stopped = false
  let now = 20_000
  context.mock.method(Date, 'now', () => now)
  context.mock.method(events.backgroundFailureEvent, 'listen', async (handler) => {
    listener = handler
    return () => {
      stopped = true
    }
  })
  const notices = []
  const stop = store.initBackgroundFailureListener((title) => notices.push(title))
  await Promise.resolve()

  const warn = (key, title) => listener({ payload: { dedupeKey: key, title, message: '' } })
  warn('online-library-download-state', '本地下载状态未知')
  warn('queue', '保存队列失败')
  warn('online-library-download-state', '本地下载状态未知')
  assert.deepEqual(notices, ['本地下载状态未知', '保存队列失败'])

  now += 10_000
  warn('online-library-download-state', '本地下载状态未知')
  assert.equal(notices.length, 3)
  stop()
  assert.equal(stopped, true)
})
