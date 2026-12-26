import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createRenderer, defineComponent, effectScope, h, KeepAlive, nextTick, ref } from 'vue'

class MockWindow extends EventTarget {
  constructor() {
    super()
    this.location = { href: 'http://localhost/' }
    this.history = { pushState() {} }
  }
}

const mockWindow = new MockWindow()
Object.defineProperty(globalThis, 'navigator', {
  value: { userAgent: 'Mozilla/5.0 (Linux; Android 14)' },
  configurable: true,
})
Object.defineProperty(globalThis, 'window', {
  value: mockWindow,
  configurable: true,
})

const { openDialogWithBack, useDialogBack } = await import('../src/composables/useDialogBack.ts')
const { registerBackHandler } = await import('../src/composables/useAndroidBack.ts')

function createHeadlessRenderer() {
  const createNode = (type) => ({ type, children: [], parentNode: null })
  const renderer = createRenderer({
    patchProp() {},
    insert(child, parent, anchor) {
      child.parentNode = parent
      if (anchor) {
        const index = parent.children.indexOf(anchor)
        if (index !== -1) {
          parent.children.splice(index, 0, child)
          return
        }
      }
      parent.children.push(child)
    },
    remove(child) {
      const parent = child.parentNode
      if (!parent) return
      const index = parent.children.indexOf(child)
      if (index !== -1) parent.children.splice(index, 1)
      child.parentNode = null
    },
    createElement: (tag) => createNode(tag),
    createText: (text) => createNode(text),
    createComment: (text) => createNode(text),
    setText() {},
    setElementText() {},
    parentNode: (node) => node.parentNode,
    nextSibling(node) {
      const parent = node.parentNode
      if (!parent) return null
      const index = parent.children.indexOf(node)
      return index === -1 ? null : (parent.children[index + 1] ?? null)
    },
  })
  return { renderer, root: createNode('root') }
}

function deferred() {
  let resolve
  let reject
  const promise = new Promise((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function createFakeDialogApi() {
  const captured = []
  const api = {
    warning(opts) {
      const instance = {
        loading: false,
        destroyed: 0,
        destroy() {
          instance.destroyed += 1
        },
      }
      captured.push({ opts, instance })
      return instance
    },
  }
  return { api, latest: () => captured[captured.length - 1] }
}

test('openDialogWithBack settles once across negative, mask, close, afterLeave and back button', async () => {
  const { api, latest } = createFakeDialogApi()

  // 1. Negative click + return false retention
  let allowNegative = false
  const negPromise = openDialogWithBack(api, {
    title: 'Confirm',
    onNegativeClick: () => allowNegative,
  })
  const neg = latest()
  assert.equal(neg.opts.onNegativeClick(new Event('click')), false)
  assert.equal(neg.instance.destroyed, 0)
  allowNegative = true
  assert.equal(neg.opts.onNegativeClick(new Event('click')), true)
  assert.equal(await negPromise, false)
  assert.equal(neg.instance.destroyed, 1)

  // 2. Mask click respects maskClosable
  const blockedMaskPromise = openDialogWithBack(api, {
    title: 'Modal',
    maskClosable: false,
    onMaskClick: () => 'custom-kept',
  })
  const blockedMask = latest()
  assert.equal(blockedMask.opts.maskClosable, false)
  assert.equal(blockedMask.opts.onMaskClick(new Event('click')), 'custom-kept')
  assert.equal(blockedMask.instance.destroyed, 0)
  blockedMask.opts.onClose()
  assert.equal(await blockedMaskPromise, false)
  assert.equal(blockedMask.instance.destroyed, 1)

  const closableMaskPromise = openDialogWithBack(api, { title: 'Closable' })
  const closableMask = latest()
  assert.equal(closableMask.opts.onMaskClick(new Event('click')), true)
  assert.equal(await closableMaskPromise, false)
  assert.equal(closableMask.instance.destroyed, 1)

  // 3. Android back press overrides lower priority handler and unregisters after close
  let lowerCalls = 0
  const unregLower = registerBackHandler(() => {
    lowerCalls += 1
    return true
  }, 50)
  try {
    const backPromise = openDialogWithBack(api, { title: 'BackDialog' })
    const backDialog = latest()
    mockWindow.dispatchEvent(new Event('jm-android-back'))
    assert.equal(await backPromise, false)
    assert.equal(backDialog.instance.destroyed, 1)
    assert.equal(lowerCalls, 0)

    // Once settled, lower handler receives subsequent back presses
    mockWindow.dispatchEvent(new Event('jm-android-back'))
    assert.equal(lowerCalls, 1)

    // 4. onAfterLeave settles idempotently if triggered before anything else
    let afterLeaveCalls = 0
    const leavePromise = openDialogWithBack(api, {
      title: 'AfterLeave',
      onAfterLeave: () => {
        afterLeaveCalls += 1
      },
    })
    const leave = latest()
    leave.opts.onAfterLeave()
    leave.opts.onClose()
    assert.equal(await leavePromise, false)
    assert.equal(afterLeaveCalls, 1)
    assert.equal(leave.instance.destroyed, 1)
  } finally {
    unregLower()
  }
})

test('openDialogWithBack async confirmation lock blocks concurrent closes and handles errors', async () => {
  const { api, latest } = createFakeDialogApi()

  // 1. Positive confirm resolves true while rejecting back/cancel during in-flight work
  const gate = deferred()
  const confirmPromise = openDialogWithBack(api, {
    title: 'AsyncConfirm',
    onPositiveClick: () => gate.promise,
  })
  const current = latest()

  const clickPromise = current.opts.onPositiveClick(new Event('click'))
  assert.equal(current.instance.loading, true)
  assert.equal(await current.opts.onPositiveClick(new Event('click')), false)
  assert.equal(current.opts.onNegativeClick(new Event('click')), false)
  assert.equal(current.opts.onMaskClick(new Event('click')), false)
  assert.equal(current.opts.onClose(), false)

  // Back press is consumed but does not destroy/settle while confirming
  mockWindow.dispatchEvent(new Event('jm-android-back'))
  assert.equal(current.instance.destroyed, 0)

  gate.resolve(undefined)
  assert.equal(await clickPromise, true)
  assert.equal(await confirmPromise, true)
  assert.equal(current.instance.destroyed, 1)

  // 2. Rejected onPositiveClick releases confirming & loading so dialog can still close
  const failGate = deferred()
  const retryPromise = openDialogWithBack(api, {
    title: 'RetryConfirm',
    onPositiveClick: () => failGate.promise,
  })
  const retryDialog = latest()
  const failingClick = retryDialog.opts.onPositiveClick(new Event('click'))
  failGate.reject(new Error('network error'))
  await assert.rejects(failingClick, /network error/)
  assert.equal(retryDialog.instance.loading, false)
  assert.equal(retryDialog.instance.destroyed, 0)
  assert.equal(retryDialog.opts.onNegativeClick(new Event('click')), true)
  assert.equal(await retryPromise, false)
  assert.equal(retryDialog.instance.destroyed, 1)
})

test('openDialogWithBack settles false and cleans up when parent effectScope disposes', async () => {
  const { api, latest } = createFakeDialogApi()
  let lowerCalls = 0
  const unregLower = registerBackHandler(() => {
    lowerCalls += 1
    return true
  }, 50)
  const scope = effectScope()
  try {
    let dialogPromise
    scope.run(() => {
      dialogPromise = openDialogWithBack(api, { title: 'ScopedDialog' })
    })
    const active = latest()
    scope.stop()
    assert.equal(await dialogPromise, false)
    assert.equal(active.instance.destroyed, 1)
    mockWindow.dispatchEvent(new Event('jm-android-back'))
    assert.equal(lowerCalls, 1)
  } finally {
    unregLower()
  }
})

test('useDialogBack cleans up event-opened dialogs across KeepAlive deactivation, unmount and scope dispose', async () => {
  const { api, latest } = createFakeDialogApi()
  let lowerCalls = 0
  const unregLower = registerBackHandler(() => {
    lowerCalls += 1
    return true
  }, 50)

  try {
    const activeTab = ref('page')
    let openFromCallback
    const Page = defineComponent({
      setup() {
        const { openDialogWithBack: openManaged } = useDialogBack()
        openFromCallback = (title) => openManaged(api, { title })
        return () => h('div', 'page')
      },
    })
    const Other = defineComponent({
      setup() {
        return () => h('div', 'other')
      },
    })
    const Host = defineComponent({
      setup() {
        return () =>
          h(KeepAlive, null, {
            default: () => (activeTab.value === 'page' ? h(Page) : h(Other)),
          })
      },
    })

    const { renderer, root } = createHeadlessRenderer()
    const app = renderer.createApp(Host)
    app.mount(root)

    // Opened outside setup (like a button click handler)
    const firstPromise = openFromCallback('CallbackDialog1')
    const first = latest()
    activeTab.value = 'other'
    await nextTick()
    assert.equal(await firstPromise, false)
    assert.equal(first.instance.destroyed, 1)

    // Back button is handed back to lower-priority handler after deactivation
    mockWindow.dispatchEvent(new Event('jm-android-back'))
    assert.equal(lowerCalls, 1)

    // Opening while deactivated resolves false immediately without creating a zombie dialog
    assert.equal(await openFromCallback('WhileInactive'), false)
    assert.equal(latest(), first)

    // Reactivating allows opening dialogs again, and unmounting cleans them up
    activeTab.value = 'page'
    await nextTick()
    const secondPromise = openFromCallback('CallbackDialog2')
    const second = latest()
    app.unmount()
    await nextTick()
    assert.equal(await secondPromise, false)
    assert.equal(second.instance.destroyed, 1)

    // Standalone effectScope cleanup also tracks callbacks invoked after scope.run returns
    const scope = effectScope()
    let scopedOpen
    scope.run(() => {
      scopedOpen = useDialogBack().openDialogWithBack
    })
    const thirdPromise = scopedOpen(api, { title: 'ScopedCallbackDialog' })
    const third = latest()
    scope.stop()
    assert.equal(await thirdPromise, false)
    assert.equal(third.instance.destroyed, 1)
    assert.equal(await scopedOpen(api, { title: 'AfterDispose' }), false)
  } finally {
    unregLower()
  }
})

test('openDialogWithBack dispatches semantic tones (error, info, warning) with matching positiveButtonProps', async () => {
  const calls = []
  const makeMethod = (tone) => (opts) => {
    const instance = { loading: false, destroy() {} }
    calls.push({ tone, opts, instance })
    return instance
  }
  const fullApi = {
    warning: makeMethod('warning'),
    error: makeMethod('error'),
    info: makeMethod('info'),
  }

  const pError = openDialogWithBack(fullApi, { tone: 'error', title: 'Delete' })
  assert.equal(calls[0].tone, 'error')
  assert.deepEqual(calls[0].opts.positiveButtonProps, { type: 'error' })
  calls[0].opts.onClose()
  assert.equal(await pError, false)

  const pInfo = openDialogWithBack(fullApi, { tone: 'info', title: 'Restore' })
  assert.equal(calls[1].tone, 'info')
  assert.deepEqual(calls[1].opts.positiveButtonProps, { type: 'primary' })
  calls[1].opts.onClose()
  assert.equal(await pInfo, false)
})
