import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { registerHooks } from 'node:module'
import { test } from 'node:test'
import { setImmediate } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import 'naive-ui'
import { createPinia } from 'pinia'
import ts from 'typescript'
import { createRenderer, defineComponent, h, markRaw, nextTick, ref } from 'vue'
import { compileScript, parse } from 'vue/compiler-sfc'
import { dialogApiInjectionKey } from 'naive-ui/lib/dialog/src/context.js'
import { messageApiInjectionKey } from 'naive-ui/lib/message/src/context.js'

const windowEvents = new EventTarget()
const documentEvents = Object.assign(new EventTarget(), { visibilityState: 'visible', body: node('body') })
documentEvents.activeElement = documentEvents.body
Object.defineProperties(globalThis, {
  window: { value: windowEvents, configurable: true },
  document: { value: documentEvents, configurable: true },
  navigator: { value: { userAgent: 'Mozilla/5.0 (Linux; Android 7.0)' }, configurable: true },
  Image: { value: class {}, configurable: true },
  localStorage: { value: { getItem: () => null, setItem: () => {} }, configurable: true },
})

// Load the production Vue setup and template without a dev server or browser dependency.
const vueLoader = registerHooks({
  load(url, context, nextLoad) {
    if (!url.endsWith('.vue')) return nextLoad(url, context)
    const filename = fileURLToPath(url)
    const { descriptor, errors } = parse(readFileSync(filename, 'utf8'), { filename })
    assert.deepEqual(errors, [])
    const script = compileScript(descriptor, {
      id: url,
      inlineTemplate: true,
      templateOptions: { compilerOptions: { hoistStatic: false } },
    })
    let content = script.content
    if (filename.endsWith('DownloadedComicCard.vue')) {
      content = content.replace('import { NDropdown, useMessage }', 'import { useMessage }')
      content = `
        import { h as menuNode } from 'vue'
        const NDropdown = (_, { attrs }) => attrs.show && menuNode('div', attrs.options.map((option) =>
          menuNode('button', { disabled: option.disabled, onClick: () => attrs.onSelect(option.key) }, option.label)))
      ` + content
    }
    const source = ts.transpileModule(content, {
      compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ESNext },
    }).outputText
    return { format: 'module', source, shortCircuit: true }
  },
})
const { commands, events } = await import('../src/bindings.ts')
const { useStore } = await import('../src/store.ts')
const { useAppBootstrap } = await import('../src/composables/useAppBootstrap.ts')
const { READING_STORAGE_KEY } = await import('../src/utils/readingState.ts')
const { default: SettingsDataPanel } = await import('../src/panes/settings/SettingsDataPanel.vue')
const { default: SettingsNetworkPanel } = await import('../src/panes/settings/SettingsNetworkPanel.vue')
const { default: ReaderDialog } = await import('../src/dialogs/ReaderDialog.vue')
const { default: WeeklyPane } = await import('../src/panes/WeeklyPane.vue')
const { default: DownloadedComicCard } = await import('../src/panes/DownloadedPane/components/DownloadedComicCard.vue')
const { default: DownloadedPane } = await import('../src/panes/DownloadedPane/DownloadedPane.vue')
vueLoader.deregister()

function node(type, text = '') {
  const events = new EventTarget()
  return markRaw({
    type, text, children: [], props: {}, style: {}, parent: null,
    addEventListener: events.addEventListener.bind(events),
    removeEventListener: events.removeEventListener.bind(events),
    dispatchEvent: events.dispatchEvent.bind(events),
    get isConnected() {
      return this.type === 'body' || this.type === 'root' || !!this.parent?.isConnected
    },
    contains(other) {
      return this === other || this.children.some((child) => child.contains(other))
    },
    closest(selectors) {
      const matches = selectors.split(', ').some((selector) =>
        selector === this.type || selector === `[role="${this.props.role}"]`
        || (selector === '.n-slider' && (this.props.class ?? '').includes('n-slider')),
      )
      return matches ? this : this.parent?.closest(selectors) ?? null
    },
    focus() {
      documentEvents.activeElement = this
    },
  })
}

function remove(child) {
  if (!child.parent) return
  if (child.contains(documentEvents.activeElement)) documentEvents.activeElement = documentEvents.body
  child.parent.children.splice(child.parent.children.indexOf(child), 1)
  child.parent = null
}

const renderer = createRenderer({
  createElement: (type) => node(type),
  createText: (text) => node('#text', text),
  createComment: () => node('#comment'),
  setText: (el, text) => { el.text = text },
  setElementText: (el, text) => { el.text = text; el.children = [] },
  patchProp: (el, key, _prev, value) => { el.props[key] = value },
  parentNode: (el) => el.parent,
  nextSibling: (el) => el.parent?.children[el.parent.children.indexOf(el) + 1] ?? null,
  insert(child, parent, anchor = null) {
    remove(child)
    const position = anchor ? parent.children.indexOf(anchor) : parent.children.length
    parent.children.splice(position, 0, child)
    child.parent = parent
  },
  remove,
})

// The widget emits the same v-model event as Naive UI when an option is chosen.
const Popselect = defineComponent({
  props: ['options', 'value'],
  emits: ['update:value'],
  setup(props, { emit, slots }) {
    const open = ref(false)
    return () => h('div', [
      h('div', { onClick: () => { open.value = !open.value } }, slots.default?.()),
      ...(open.value ? props.options.map(({ label, value }) => h('button', {
        onClick: () => { emit('update:value', value); open.value = false },
      }, label)) : []),
    ])
  },
})

function mount(t, component, { prepare, props } = {}) {
  const root = node('root')
  const pinia = createPinia()
  const store = useStore(pinia)
  const message = { success: t.mock.fn(), warning: t.mock.fn(), error: t.mock.fn() }
  const dialog = { warning: t.mock.fn(() => ({ destroy() {} })) }
  const app = renderer.createApp(component, props)
  app.use(pinia)
  app.provide(messageApiInjectionKey, message)
  app.provide(dialogApiInjectionKey, dialog)
  app.component('n-popselect', Popselect)
  for (const [name, tag] of Object.entries({
    button: 'button', alert: 'aside', input: 'input', 'input-number': 'input', select: 'select', slider: 'input', spin: 'span',
  })) {
    app.component('n-' + name, (_props, { attrs, slots }) => h(tag, attrs, slots.default?.()))
  }
  prepare?.(store)
  app.mount(root)
  t.after(() => { if (root.children.length) app.unmount() })
  return { app, root, store, message, dialog }
}

function textOf(el) {
  return (typeof el.text === 'string' ? el.text : '') + el.children.map(textOf).join('')
}

function find(el, matches) {
  if (matches(el)) return el
  for (const child of el.children) {
    const match = find(child, matches)
    if (match) return match
  }
}

function click(el) {
  assert.equal(typeof el?.props.onClick, 'function')
  const event = { target: el, currentTarget: el, stopPropagation() {}, preventDefault() {} }
  el.props.onClick(event)
}

function clickButton(root, label) {
  click(find(root, (el) => el.type === 'button' && textOf(el).trim().startsWith(label)))
}

async function choose(root, name, label) {
  const trigger = find(root, (el) => el.props['aria-label'] === name)
  assert.ok(trigger)
  // The stub's trigger wrapper represents the real Popselect's slot listener.
  click(trigger.parent)
  await nextTick()
  clickButton(trigger.parent.parent, label)
  await nextTick()
}

const settle = () => setImmediate()
const ok = (data) => ({ status: 'ok', data })
const failed = (err_message) => ({ status: 'error', error: { err_title: '失败', err_message } })
const config = { revision: 1, downloadDir: 'library', readingDirection: 'LeftToRight', readingMode: 'Paginated' }
const backupPath = '/test/backup.json'
const progress = { comicId: 70, chapterId: 71, page: 2, totalPages: 4, comicTitle: '漫画', chapterTitle: '第一话', updatedAt: 1 }

test('manual archive sends the card root when the config event is late and invalidates an open menu on change', async (t) => {
  windowEvents.history = { pushState() {} }
  windowEvents.location = { href: 'http://localhost/' }
  t.after(() => {
    delete windowEvents.history
    delete windowEvents.location
  })
  const rootA = '/library-a'
  const rootB = '/library-b'
  const comicIn = (root) => ({
    id: 70, name: '漫画', isDownloaded: true, comicDownloadDir: root,
    chapterInfos: [1, 2].map((order) => ({
      chapterId: 70 + order, order, chapterTitle: String(order),
      isDownloaded: true, chapterDownloadDir: `${root}/chapter-${order}.cbz`,
    })),
  })
  let backendRoot = rootA
  const invoke = t.mock.fn(async (command, args) => {
    if (command === 'get_downloaded_comics') {
      return { root: backendRoot, complete: true, comics: [comicIn(backendRoot)], revision: 0 }
    }
    assert.equal(command, 'promote_comic_archive')
    assert.equal(args.comicId, 70)
    if (args.expectedRoot !== backendRoot) throw {
      err_title: '整本整理失败', err_message: '书库目录已切换', kind: 'Unknown',
    }
    return null
  })
  const previousInternals = windowEvents.__TAURI_INTERNALS__
  windowEvents.__TAURI_INTERNALS__ = { invoke }
  t.after(() => {
    if (previousInternals === undefined) delete windowEvents.__TAURI_INTERNALS__
    else windowEvents.__TAURI_INTERNALS__ = previousInternals
  })
  const Host = defineComponent({
    setup() {
      const store = useStore()
      return () => h(DownloadedComicCard, {
        comic: store.downloadedComics[0] ?? comicIn(rootA),
        libraryRoot: store.downloadedLibraryRoot,
        checked: false, selectionMode: false,
      })
    },
  })
  const view = mount(t, Host, { prepare: (store) => store.applyConfig({ ...config, downloadDir: rootA }) })
  const openMenu = async () => {
    const button = find(view.root, (el) => el.props['aria-label'] === '更多操作')
    button.getBoundingClientRect = () => ({ right: 0, bottom: 0 })
    click(button)
    await nextTick()
  }
  const archive = () => clickButton(view.root, '整理为整本 CBZ')
  const archiveCalls = () => invoke.mock.calls.filter(({ arguments: args }) => args[0] === 'promote_comic_archive')

  await view.store.refreshDownloadedComics()
  await nextTick()
  backendRoot = rootB
  await openMenu()
  archive()
  await settle()
  assert.equal(view.store.authoritativeConfig.downloadDir, rootA)
  assert.equal(archiveCalls()[0].arguments[1].expectedRoot, rootA)
  assert.match(view.message.error.mock.calls[0].arguments[0], /书库目录已切换/)
  assert.equal(view.message.success.mock.callCount(), 0)

  await openMenu()
  view.store.applyConfig({ ...config, revision: 2, downloadDir: rootB })
  await view.store.refreshDownloadedComics()
  await nextTick()
  archive()
  await settle()
  assert.equal(archiveCalls().length, 1)
  assert.match(view.message.warning.mock.calls[0].arguments[0], /书库位置已变化/)

  await openMenu()
  archive()
  await settle()
  assert.equal(archiveCalls()[1].arguments[1].expectedRoot, rootB)
  assert.equal(view.message.success.mock.callCount(), 1)
})

test('bootstrap reports download status only after its first successful task snapshot', async (t) => {
  const report = t.mock.fn()
  windowEvents.JmAndroid = {
    libraryPath: () => '/private/library',
    notifyOpenFileReady() {},
    downloadStatusWithCompletion: report,
  }
  t.after(() => { delete windowEvents.JmAndroid })
  t.mock.method(commands, 'getConfig', async () => ({
    ...config, androidStorageInitialized: true, downloadDir: '/private/library',
  }))
  t.mock.method(commands, 'getStartupNotices', async () => [])
  t.mock.method(commands, 'setNetworkVpn', async () => {})
  t.mock.method(console, 'error', () => {})
  let taskListener
  t.mock.method(events.downloadTaskEvent, 'listen', async (listener) => {
    taskListener = listener
    return () => {}
  })
  const snapshots = Promise.withResolvers()
  let attempts = 0
  t.mock.method(commands, 'getDownloadTasks', async () => {
    if (++attempts === 1) throw new Error('snapshot failed')
    return snapshots.promise
  })
  let bootstrap
  const component = defineComponent({
    setup() {
      bootstrap = useAppBootstrap({ onNavigateToTab() {} })
      return () => h('main')
    },
  })
  const view = mount(t, component, { prepare(store) {
    t.mock.method(store, 'initStateListeners', async () => {})
    t.mock.method(store, 'initBackgroundFailureListener', () => () => {})
    t.mock.method(store, 'initSpeedListener', async () => {})
  } })
  await settle()
  assert.equal(view.message.error.mock.callCount(), 1)
  assert.equal(report.mock.callCount(), 0)
  const retry = bootstrap.initializeApp()
  await settle()
  assert.equal(report.mock.callCount(), 0)
  snapshots.resolve([{
    taskId: 'active', revision: 1, state: 'Downloading', stage: 'downloading',
    comic: { id: 1 }, chapterInfo: { chapterId: 2 }, downloadedImgCount: 3, totalImgCount: 7,
  }])
  await retry
  assert.deepEqual(report.mock.calls.map((call) => call.arguments), [[1, '', 3, 7, false]])

  taskListener({ payload: { event: 'Update', data: {
    chapterId: 2, taskId: 'active', revision: 2, state: 'Completed', stage: 'done',
  } } })
  await nextTick()
  assert.deepEqual(report.mock.calls.map((call) => call.arguments), [[1, '', 3, 7, false], [0, '', 0, 0, true]])
})

function mockAndroid(t) {
  const bridge = {
    pickDocuments: t.mock.fn((requestId) => {
      const detail = { requestId, paths: [backupPath] }
      windowEvents.dispatchEvent(new CustomEvent('jm-mobile-result', { detail }))
    }),
    discardImports: t.mock.fn(),
    downloadStatus() {},
    setKeepScreenOn() {},
    setImmersiveMode() {},
    setVolumeKeyPaging() {},
  }
  windowEvents.JmAndroid = bridge
  t.after(() => { delete windowEvents.JmAndroid })
  return bridge
}

test('a populated library toolbar opens the CBZ and folder pickers directly', async (t) => {
  const bridge = mockAndroid(t)
  const pathsByMode = { cbz: '/staging/book.cbz', directory: '/staging/image-folder' }
  bridge.pickDocuments.mock.mockImplementation((requestId, mode) => {
    windowEvents.dispatchEvent(new CustomEvent('jm-mobile-result', {
      detail: { requestId, paths: [pathsByMode[mode]] },
    }))
  })
  const importComics = t.mock.method(commands, 'importLocalComics', async () =>
    ok({ imported: 1, skipped: 0, errors: [], comicIds: [-20] }),
  )
  const { root } = mount(t, DownloadedPane, { prepare(store) {
    store.applyConfig(config, true)
    store.currentTabName = 'downloaded'
    store.downloadedComics = [{ id: -10, name: '已入库漫画', isDownloaded: true, chapterInfos: [] }]
    store.downloadedComicsLoaded = true
  } })
  assert.match(textOf(root), /已入库漫画/)
  const toolbar = find(root, (el) => el.props.class === 'library-tools')
  for (const label of ['导入漫画', '导入文件夹']) {
    click(find(toolbar, (el) => el.type === 'button' && el.props['aria-label'] === label))
    await settle()
  }
  assert.deepEqual(bridge.pickDocuments.mock.calls.map((call) => call.arguments[1]), ['cbz', 'directory'])
  assert.deepEqual(importComics.mock.calls.map((call) => call.arguments), [
    [[pathsByMode.cbz], config.downloadDir, false],
    [[pathsByMode.directory], config.downloadDir, false],
  ])
})

test('a completed empty library scan keeps folder import available in the toolbar', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const bridge = mockAndroid(t)
  bridge.hasAllFilesAccess = () => true
  const folderPath = '/staging/first-image-folder'
  bridge.pickDocuments.mock.mockImplementationOnce((requestId) => {
    windowEvents.dispatchEvent(new CustomEvent('jm-mobile-result', { detail: { requestId, paths: [folderPath] } }))
  })
  t.mock.method(commands, 'getDownloadedComics', async () =>
    ok({ root: config.downloadDir, complete: true, revision: 0, comics: [] }),
  )
  t.mock.method(commands, 'diagnoseLibrary', async () =>
    ok({ kind: 'Empty', message: '目录中还没有漫画', skipped: [] }),
  )
  const imported = Promise.withResolvers()
  const importComics = t.mock.method(commands, 'importLocalComics', () => imported.promise)
  const { root, store } = mount(t, DownloadedPane, { prepare(store) {
    store.applyConfig(config, true)
    store.currentTabName = 'downloaded'
  } })

  assert.equal(store.downloadedComicsLoaded, false)
  t.mock.timers.tick(120)
  await settle()
  assert.equal(store.downloadedComicsLoaded, true)
  assert.equal(store.libraryDiagnosis.kind, 'Empty')
  const emptyActions = find(root, (el) => el.props.class === 'jm-empty-actions')
  assert.match(textOf(emptyActions), /重新扫描.*更改位置/s)
  assert.doesNotMatch(textOf(emptyActions), /导入文件夹/)

  const toolbar = find(root, (el) => el.props.class === 'library-tools')
  const findToolbarButton = (label) => find(toolbar, (el) => el.type === 'button' && el.props['aria-label'] === label)
  const folder = findToolbarButton('导入文件夹')
  const cbz = findToolbarButton('导入漫画')
  assert.equal(folder?.props.disabled, false)
  assert.equal(cbz?.props.disabled, false)
  click(folder)
  await settle()
  assert.equal(bridge.pickDocuments.mock.calls[0].arguments[1], 'directory')
  assert.deepEqual(importComics.mock.calls[0].arguments, [[folderPath], config.downloadDir, false])
  assert.equal(folder.props.disabled, true)
  assert.equal(cbz.props.disabled, true)
  imported.resolve(ok({ imported: 1, skipped: 0, errors: [], comicIds: [-20] }))
  await settle()
  assert.equal(folder.props.disabled, false)
  assert.equal(cbz.props.disabled, false)
})

test('external open starts the reader from the commit even while the first refreshed scan is stale', async (t) => {
  const bridge = mockAndroid(t)
  bridge.libraryPath = () => '/private/library'
  bridge.notifyOpenFileReadyForPage = t.mock.fn()
  const root = bridge.libraryPath()
  t.mock.method(commands, 'getConfig', async () => ({ ...config, androidStorageInitialized: true, downloadDir: root }))
  t.mock.method(commands, 'getStartupNotices', async () => [])
  t.mock.method(commands, 'setNetworkVpn', async () => {})
  t.mock.method(commands, 'setNetworkMetered', async () => {})
  const old = { id: -3, name: '旧书', chapterInfos: [] }
  const scan = t.mock.method(commands, 'getDownloadedComics', async () => ok({ comics: [old], complete: true, root, revision: 0 }))
  let committed = false
  const importing = t.mock.method(commands, 'importLocalComics', async () => {
    committed = true
    return ok({
      imported: 1, skipped: 0, errors: [], comicIds: [-10],
      readerTarget: { token: 'committed-book', comicId: -10, comicTitle: '刚导入', chapterIds: [-11] },
    })
  })
  const read = t.mock.method(commands, 'getChapterReaderData', async (id, chapter, token) => {
    assert.ok(committed)
    if (token !== 'committed-book') return failed('扫描尚未发现新书')
    return ok({
      comicId: id, chapterId: chapter, comicTitle: '刚导入', chapterTitle: '第一话',
      totalImages: 2, imagePaths: ['p1', 'p2'], pageSizes: [null, null], prevChapter: null, nextChapter: null,
    })
  })
  const Host = defineComponent({
    setup() {
      useAppBootstrap({ onNavigateToTab() {} })
      const store = useStore()
      return () => store.activeReaderTarget ? h(ReaderDialog) : h('main')
    },
  })
  const mountHost = () => mount(t, Host, { prepare(store) {
    for (const name of ['initStateListeners', 'initDownloadListener', 'initSpeedListener']) {
      t.mock.method(store, name, async () => {})
    }
    t.mock.method(store, 'initBackgroundFailureListener', () => () => {})
  } })
  const previous = mountHost()
  await settle()
  const [previousPageId] = bridge.notifyOpenFileReadyForPage.mock.calls[0].arguments
  const superseded = Promise.withResolvers()
  importing.mock.mockImplementationOnce(() => superseded.promise)
  windowEvents.dispatchEvent(new CustomEvent('jm-open-file', { cancelable: true, detail: {
    id: 'open-superseded', path: '/staging/superseded.cbz', pageId: previousPageId,
  } }))
  await settle()
  assert.equal(importing.mock.callCount(), 1)
  assert.equal(bridge.discardImports.mock.callCount(), 0)

  const view = mountHost()
  await settle()
  await view.store.refreshDownloadedComics()
  const [pageId] = bridge.notifyOpenFileReadyForPage.mock.calls[1].arguments
  const detail = { id: 'open-fresh', path: '/staging/fresh.cbz', pageId }
  assert.equal(windowEvents.dispatchEvent(new CustomEvent('jm-open-file', { cancelable: true, detail })), false)
  await settle()
  await view.store.refreshDownloadedComics()
  assert.equal(scan.mock.callCount(), 2)
  assert.deepEqual(view.store.downloadedComics.map(({ id }) => id), [-3])
  assert.deepEqual(importing.mock.calls[1].arguments, [['/staging/fresh.cbz'], root, true])
  assert.deepEqual(read.mock.calls[0].arguments, [-10, -11, 'committed-book'])
  assert.equal(view.store.activeReaderTarget.page, 1)
  assert.match(textOf(view.root), /刚导入/)
  assert.equal(view.message.error.mock.callCount(), 0)

  superseded.resolve({
    status: 'error',
    error: { kind: 'Cancelled', err_title: '打开文件已取消', err_message: '已接收更新的外部打开请求' },
  })
  await settle()
  assert.equal(previous.store.activeReaderTarget, null)
  assert.equal(previous.message.error.mock.callCount(), 0)
  assert.equal(previous.message.success.mock.callCount(), 0)
  assert.deepEqual(bridge.discardImports.mock.calls.map(({ arguments: args }) => args), [
    ['open-fresh'], ['open-superseded'],
  ])
  assert.equal(view.store.activeReaderTarget.readerToken, 'committed-book')

  importing.mock.mockImplementationOnce(async () => failed('后一次文件损坏'))
  windowEvents.dispatchEvent(new CustomEvent('jm-open-file', { cancelable: true, detail: {
    id: 'open-invalid', path: '/staging/invalid.cbz', pageId,
  } }))
  await settle()
  assert.equal(view.store.activeReaderTarget.readerToken, 'committed-book')
  assert.equal(read.mock.callCount(), 1)
  assert.equal(view.message.error.mock.callCount(), 1)
  assert.match(view.message.error.mock.calls[0].arguments[0], /后一次文件损坏/)
})

test('external reader keeps the current token across chapters and ignores a late reply for the same book', async (t) => {
  mockAndroid(t)
  const obsolete = Promise.withResolvers()
  const response = (chapterId, comicTitle) => ({
    comicId: -10, chapterId, comicTitle, chapterTitle: '章节',
    totalImages: 3, imagePaths: ['p1', 'p2', 'p3'], pageSizes: [null, null, null],
    prevChapter: null, nextChapter: chapterId === -11 ? { chapterId: -12, chapterTitle: '第二话', order: 2 } : null,
  })
  const read = t.mock.method(commands, 'getChapterReaderData', async (_id, chapterId, token) => {
    if (token === 'old-token') return obsolete.promise
    return ok(response(chapterId, '最新打开'))
  })
  const { root, store } = mount(t, ReaderDialog, { prepare(state) {
    state.applyConfig(config, true)
    state.openReader(-10, -11, '旧请求', 1, 'old-token')
  } })
  await settle()
  store.openReader(-10, -11, '最新打开', 2, 'new-token')
  await settle()
  obsolete.resolve(ok(response(-11, '迟到的旧回复')))
  await settle()
  assert.match(textOf(root), /最新打开/)
  assert.doesNotMatch(textOf(root), /迟到的旧回复/)
  windowEvents.dispatchEvent(new Event('pagehide'))
  assert.equal(store.readingState.progress['-10'].page, 2)
  const next = () => click(find(root, (el) => (el.props.class ?? '').includes('click-next')))
  next()
  await nextTick()
  assert.equal(read.mock.callCount(), 2)
  next()
  await settle()
  assert.deepEqual(read.mock.calls.map(({ arguments: args }) => args), [
    [-10, -11, 'old-token'], [-10, -11, 'new-token'], [-10, -12, 'new-token'],
  ])
})

test('a late import commit refreshes the current library pane independently of the old WebView reply', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const bridge = mockAndroid(t)
  const root = '/private/library'
  bridge.libraryPath = () => root
  bridge.notifyOpenFileReadyForPage = t.mock.fn()
  for (const name of ['configChangedEvent', 'sessionChangedEvent', 'comicArchiveEvent', 'favoriteChangedEvent']) {
    t.mock.method(events[name], 'listen', async () => () => {})
  }
  const subscribe = Promise.withResolvers()
  let listenCount = 0
  let receiveCommit
  t.mock.method(events.libraryImportsCommittedEvent, 'listen', async (receive) => {
    if (++listenCount === 2) await subscribe.promise
    receiveCommit = receive
    return () => {}
  })
  t.mock.method(commands, 'getArchiveSnapshot', async () => ({ revision: 0, events: [] }))
  const getConfig = t.mock.method(commands, 'getConfig', async () => ({
    ...config, androidStorageInitialized: true, downloadDir: root,
  }))
  t.mock.method(commands, 'getSession', async () => ({ sessionEpoch: 1, profile: null }))
  t.mock.method(commands, 'getApiDomainPresets', async () => [])
  t.mock.method(commands, 'getStartupNotices', async () => [])
  t.mock.method(commands, 'setNetworkVpn', async () => {})
  t.mock.method(commands, 'setNetworkMetered', async () => {})
  t.mock.method(commands, 'diagnoseLibrary', async () => ok({ kind: 'Ready', skipped: [] }))
  const comic = (id, name) => ({ id, name, isDownloaded: true, chapterInfos: [] })
  const beforeSubscribe = comic(-10, '订阅前已入库')
  const next = comic(-20, '下一本')
  const late = comic(-30, '迟到提交')
  const snapshot = (revision, comics) => ok({ root, complete: true, revision, comics })
  let committed = snapshot(0, [])
  const scan = t.mock.method(commands, 'getDownloadedComics', async () => committed)
  const oldReply = Promise.withResolvers()
  let attempts = 0
  const emitCommit = (revision, committedRoot = root) => receiveCommit({ payload: { root: committedRoot, revision } })
  t.mock.method(commands, 'importLocalComics', async () => {
    if (++attempts === 1) return oldReply.promise
    if (attempts === 2) return ok({ imported: 0, skipped: 0, errors: ['存储空间不足'], comicIds: [] })
    committed = snapshot(2, [next, beforeSubscribe])
    emitCommit(2)
    return ok({ imported: 1, skipped: 0, errors: [], comicIds: [next.id], readerTarget: {
      token: 'active-reader', comicId: next.id, comicTitle: next.name, chapterIds: [-21],
    } })
  })
  const navigate = t.mock.fn()
  const Host = defineComponent({
    setup() {
      const { appReady } = useAppBootstrap({ onNavigateToTab: navigate })
      return () => appReady.value ? h(DownloadedPane) : h('main')
    },
  })
  const mountHost = () => mount(t, Host, { prepare(store) {
    store.currentTabName = 'downloaded'
    for (const name of ['initDownloadListener', 'initSpeedListener']) {
      t.mock.method(store, name, async () => {})
    }
    t.mock.method(store, 'initBackgroundFailureListener', () => () => {})
  } })
  const open = (page, id, filename) => windowEvents.dispatchEvent(new CustomEvent('jm-open-file', {
    cancelable: true, detail: { id, pageId: bridge.notifyOpenFileReadyForPage.mock.calls[page].arguments[0], path: `/staging/${filename}` },
  }))
  const flushPane = async () => {
    await settle()
    t.mock.timers.tick(120)
    await settle()
  }

  const original = mountHost()
  await settle()
  open(0, 'original', 'replayed.cbz')
  await settle()
  assert.equal(attempts, 1)
  original.app.unmount()
  const current = mountHost()
  await settle()
  assert.equal(getConfig.mock.callCount(), 1)
  assert.equal(bridge.notifyOpenFileReadyForPage.mock.callCount(), 1)
  assert.equal(scan.mock.callCount(), 0)

  // 在新页面订阅以前提交的作品由首次扫描发现。
  committed = snapshot(1, [beforeSubscribe])
  subscribe.resolve()
  await flushPane()
  assert.match(textOf(current.root), /订阅前已入库/)
  open(1, 'replay', 'replayed.cbz')
  await flushPane()
  assert.equal(scan.mock.callCount(), 1)
  assert.match(current.message.error.mock.calls[0].arguments[0], /存储空间不足/)

  open(1, 'next', 'next.cbz')
  await flushPane()
  assert.match(textOf(current.root), /下一本/)
  assert.equal(scan.mock.callCount(), 2)
  assert.equal(current.store.activeReaderTarget.readerToken, 'active-reader')

  const outdated = committed
  const pendingScan = Promise.withResolvers()
  scan.mock.mockImplementationOnce(() => pendingScan.promise)
  current.store.invalidateDownloadedLibrary()
  await flushPane()
  assert.equal(scan.mock.callCount(), 3)
  committed = snapshot(3, [late, next, beforeSubscribe])
  oldReply.resolve({ status: 'error', error: { kind: 'Cancelled' } })
  await settle()
  assert.doesNotMatch(textOf(current.root), /迟到提交/)
  emitCommit(3)
  await settle()
  pendingScan.resolve(outdated)
  await flushPane()
  assert.match(textOf(current.root), /迟到提交/)
  assert.equal(scan.mock.callCount(), 4)
  assert.equal(current.store.activeReaderTarget.readerToken, 'active-reader')
  assert.equal(navigate.mock.callCount(), 1)
  assert.equal(current.message.success.mock.callCount(), 1)
  assert.equal(current.message.error.mock.callCount(), 1)
  assert.equal(original.message.error.mock.callCount(), 0)

  // 若新快照先到，迟送的同根通知不重复扫描，其他根的事件也不影响它。
  committed = snapshot(4, [comic(-40, '扫描先显示'), late, next, beforeSubscribe])
  current.store.invalidateDownloadedLibrary()
  await flushPane()
  assert.match(textOf(current.root), /扫描先显示/)
  emitCommit(4)
  emitCommit(100, '/other-root')
  await flushPane()
  assert.equal(scan.mock.callCount(), 5)
  assert.equal(current.store.downloadedComicsStale, false)

  // 后端已切根而配置事件还在途时，旧根通知也不能把新根的快照提前装入页面。
  const otherRoot = '/other-root'
  committed = ok({ root: otherRoot, complete: true, revision: 6, comics: [comic(-50, '新根的书')] })
  emitCommit(5)
  await flushPane()
  assert.equal(scan.mock.callCount(), 6)
  assert.doesNotMatch(textOf(current.root), /新根的书/)
  current.store.applyConfig({ ...current.store.authoritativeConfig, downloadDir: otherRoot, revision: 2 })
  await flushPane()
  assert.equal(scan.mock.callCount(), 7)
  assert.match(textOf(current.root), /新根的书/)
  emitCommit(5)
  await flushPane()
  assert.equal(scan.mock.callCount(), 7)
})

function mountSettingsData(t) {
  t.mock.method(commands, 'saveConfig', async (snapshot) => ok(snapshot))
  return mount(t, SettingsDataPanel, { prepare: (store) => store.applyConfig(config, true) })
}

async function confirmRestore({ root, dialog }) {
  clickButton(root, '恢复备份')
  const [options] = dialog.warning.mock.calls[0].arguments
  await options.onPositiveClick(new Event('click'))
  await settle()
}

test('restore imports reading state and reloads tasks even while session refresh is pending and then fails', async (t) => {
  const bridge = mockAndroid(t)
  const writes = t.mock.method(localStorage, 'setItem')
  const pendingSession = Promise.withResolvers()
  const getSession = t.mock.method(commands, 'getSession', () => pendingSession.promise)
  const reloadTasks = t.mock.method(commands, 'getDownloadTasks', async () => [])
  const readingState = { version: 1, progress: { 70: progress }, bookmarks: [] }
  const restore = t.mock.method(commands, 'restoreAppData', async () => ok({
    config: { ...config, revision: 2 }, readingState, archiveIntentsRestored: 0,
  }))
  const view = mountSettingsData(t)
  await confirmRestore(view)
  assert.deepEqual(restore.mock.calls[0].arguments, [backupPath])
  assert.equal(bridge.pickDocuments.mock.calls[0].arguments[1], 'backup')
  assert.deepEqual(writes.mock.calls[0].arguments, [READING_STORAGE_KEY, JSON.stringify(readingState)])
  assert.equal(view.store.config.revision, 2)
  assert.equal(view.store.downloadedLibraryResetEpoch, 1)
  assert.equal(view.store.readingState.progress['70'].page, 2)
  assert.equal(getSession.mock.callCount(), 1)
  assert.equal(reloadTasks.mock.callCount(), 1)
  assert.equal(view.message.warning.mock.callCount(), 0)

  pendingSession.reject(new Error('会话离线'))
  await settle()
  assert.match(view.message.warning.mock.calls[0].arguments[0], /设置和任务队列已写入.*阅读进度和书签已恢复.*会话刷新失败.*会话离线/)
  assert.equal(view.message.error.mock.callCount(), 0)
  assert.deepEqual(bridge.discardImports.mock.calls[0].arguments, [bridge.pickDocuments.mock.calls[0].arguments[0]])
})

test('restore preserves reading state on write failure and still applies the new session', async (t) => {
  mockAndroid(t)
  t.mock.method(localStorage, 'getItem', () => JSON.stringify({ version: 1, progress: { 70: progress }, bookmarks: [] }))
  t.mock.method(localStorage, 'setItem', () => { throw new Error('storage quota') })
  t.mock.method(commands, 'getSession', async () => ({ sessionEpoch: 9, profile: null }))
  t.mock.method(commands, 'getDownloadTasks', async () => { throw new Error('队列不可用') })
  t.mock.method(commands, 'restoreAppData', async () => ok({
    config, readingState: { version: 1, progress: {}, bookmarks: [] }, archiveIntentsRestored: null,
  }))
  const view = mountSettingsData(t)
  await confirmRestore(view)

  assert.equal(view.store.sessionEpoch, 9)
  assert.equal(view.store.readingState.progress['70'].page, 2)
  const notice = view.message.warning.mock.calls[0].arguments[0]
  assert.match(notice, /已保留现有归档设置/)
  assert.match(notice, /未能写入，已保留现有进度和书签/)
  assert.match(notice, /任务列表刷新失败.*队列不可用/)
})

test('an older backup without reading or archive data reports that existing data was kept', async (t) => {
  mockAndroid(t)
  const writes = t.mock.method(localStorage, 'setItem')
  t.mock.method(commands, 'getSession', async () => ({ sessionEpoch: 3, profile: null }))
  t.mock.method(commands, 'getDownloadTasks', async () => [])
  t.mock.method(commands, 'restoreAppData', async () => ok({
    config, readingState: null, archiveIntentsRestored: null,
  }))
  const view = mountSettingsData(t)
  await confirmRestore(view)
  assert.equal(writes.mock.callCount(), 0)
  assert.equal(view.store.sessionEpoch, 3)
  assert.match(view.message.success.mock.calls[0].arguments[0], /保留现有归档设置.*保留现有进度和书签/)
})

test('backend restore error stops follow-up work and shows the command failure', async (t) => {
  mockAndroid(t)
  const writes = t.mock.method(localStorage, 'setItem')
  const getSession = t.mock.method(commands, 'getSession', async () => ({}))
  t.mock.method(commands, 'restoreAppData', async () => failed('备份已损坏'))
  const view = mountSettingsData(t)
  await confirmRestore(view)
  assert.equal(writes.mock.callCount(), 0)
  assert.equal(getSession.mock.callCount(), 0)
  assert.match(textOf(view.root), /备份已损坏/)
  assert.equal(view.message.success.mock.callCount(), 0)
})

test('network actions find positive online samples and handle missing and failed samples', async (t) => {
  mockAndroid(t)
  t.mock.method(commands, 'getImageDomainPresets', async () => [])
  t.mock.method(commands, 'getApiDomainStatus', async () => ok(undefined))
  const speed = t.mock.method(commands, 'testImageDownloadSpeed', async () => failed('测速线路不可用'))
  const check = t.mock.method(commands, 'checkNetwork', async () => failed('诊断线路不可用'))
  const { root, store } = mount(t, SettingsNetworkPanel, {
    props: { domainStatus: undefined },
    prepare(state) {
      state.applyConfig(config, true)
      state.pickedComic = { id: -10 }
      state.searchResult = { content: [{ id: -11 }, { id: 50 }] }
      state.getWeeklyResult = { list: [{}, { id: 60 }] }
    },
  })
  clickButton(root, '手动设置线路')
  await nextTick()
  clickButton(root, '测速全部图片线路')
  await settle()
  assert.equal(speed.mock.calls[0].arguments[1], 50)
  assert.match(textOf(root), /测速线路不可用/)

  store.searchResult = undefined
  clickButton(root, '检查连接')
  await settle()
  assert.equal(check.mock.calls[0].arguments[1], 60)
  assert.match(textOf(root), /诊断线路不可用/)

  store.getWeeklyResult = undefined
  clickButton(root, '测速全部图片线路')
  clickButton(root, '检查连接')
  await settle()
  assert.equal(speed.mock.callCount(), 1)
  assert.equal(check.mock.calls[1].arguments[1], null)
  assert.match(textOf(root), /先打开一本在线漫画或加载每周必看/)
})

test('reader retries a failed chapter, flushes the latest page on hide, and removes lifecycle listeners', async (t) => {
  mockAndroid(t)
  documentEvents.visibilityState = 'visible'
  const writes = t.mock.method(localStorage, 'setItem')
  const docRemove = t.mock.method(documentEvents, 'removeEventListener')
  const winRemove = t.mock.method(windowEvents, 'removeEventListener')
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const chapter = t.mock.method(commands, 'getChapterReaderData', async () => ok({
    ...progress, totalImages: 4, imagePaths: ['p1', 'p2', 'p3', 'p4'], prevChapter: null, nextChapter: null,
  }))
  chapter.mock.mockImplementationOnce(async () => failed('章节损坏，请重试'))
  const { root, app, store } = mount(t, ReaderDialog, {
    prepare(state) {
      state.applyConfig(config, true)
      state.openReader(70, 71)
    },
  })
  await settle()
  assert.match(textOf(root), /章节损坏/)
  windowEvents.dispatchEvent(new Event('pagehide'))
  assert.equal(writes.mock.callCount(), 0)
  clickButton(root, '重试')
  await settle()

  function nextPage() {
    click(find(root, (el) => (el.props.class ?? '').includes('click-next')))
  }
  nextPage()
  documentEvents.dispatchEvent(new Event('visibilitychange'))
  assert.equal(writes.mock.callCount(), 0)
  documentEvents.visibilityState = 'hidden'
  documentEvents.dispatchEvent(new Event('visibilitychange'))
  assert.equal(store.readingState.progress['70'].page, 2)
  assert.equal(JSON.parse(writes.mock.calls[0].arguments[1]).progress['70'].page, 2)

  nextPage()
  windowEvents.dispatchEvent(new Event('pagehide'))
  assert.equal(JSON.parse(writes.mock.calls[1].arguments[1]).progress['70'].page, 3)
  t.mock.timers.tick(300)
  assert.equal(writes.mock.callCount(), 2)
  app.unmount()
  assert.ok(docRemove.mock.calls.some(({ arguments: [name] }) => name === 'visibilitychange'))
  assert.ok(winRemove.mock.calls.some(({ arguments: [name] }) => name === 'pagehide'))
})

function pressReaderKey(key) {
  const event = new Event('keydown', { cancelable: true })
  Object.defineProperties(event, {
    key: { value: key },
    target: { value: documentEvents.activeElement },
  })
  windowEvents.dispatchEvent(event)
  return event
}

function mountKeyboardReader(t, page = 1) {
  const bridge = mockAndroid(t)
  bridge.requestReaderFocus = t.mock.fn()
  t.mock.method(commands, 'getChapterReaderData', async (comicId, chapterId) => ok({
    ...progress, comicId, chapterId, totalImages: 4, imagePaths: ['p1', 'p2', 'p3', 'p4'],
    prevChapter: null, nextChapter: null,
  }))
  const view = mount(t, ReaderDialog, {
    prepare(store) {
      store.applyConfig(config, true)
      store.openReader(70, 71, '漫画', page)
    },
  })
  return { ...view, requestReaderFocus: bridge.requestReaderFocus }
}

test('cold reader assigns focus before the first Space and recovers focus after a chapter switch', async (t) => {
  documentEvents.visibilityState = 'hidden'
  documentEvents.activeElement = documentEvents.body
  const { root, store, requestReaderFocus } = mountKeyboardReader(t)
  await settle()
  assert.equal(documentEvents.activeElement, documentEvents.body)
  assert.equal(requestReaderFocus.mock.callCount(), 0)

  documentEvents.visibilityState = 'visible'
  documentEvents.dispatchEvent(new Event('visibilitychange'))
  const reader = find(root, (el) => el.props.class === 'reader-window maximized')
  const page = () => textOf(find(root, (el) => el.props.class === 'page-indicator')).trim()
  assert.equal(reader.props.tabindex, '-1')
  assert.equal(documentEvents.activeElement, reader)
  assert.equal(requestReaderFocus.mock.callCount(), 1)
  assert.equal(pressReaderKey(' ').defaultPrevented, true)
  await nextTick()
  assert.match(page(), /^2\s*\/\s*4$/)

  const slider = find(root, (el) => el.type === 'input' && el.props.class === 'page-slider')
  slider.focus()
  documentEvents.dispatchEvent(new Event('visibilitychange'))
  assert.equal(documentEvents.activeElement, slider)
  assert.equal(pressReaderKey(' ').defaultPrevented, false)
  await nextTick()
  assert.match(page(), /^2\s*\/\s*4$/)

  store.openReader(70, 72, '漫画')
  await settle()
  assert.equal(documentEvents.activeElement, reader)
  assert.equal(pressReaderKey(' ').defaultPrevented, true)
  await nextTick()
  assert.match(page(), /^2\s*\/\s*4$/)
})

test('reader honors editing keys and gives focus back after the bookmark drawer and reader close', async (t) => {
  documentEvents.visibilityState = 'visible'
  const launcher = node('button')
  launcher.parent = documentEvents.body
  launcher.focus()
  const { root, app, store, requestReaderFocus } = mountKeyboardReader(t, 2)
  assert.equal(requestReaderFocus.mock.callCount(), 1)
  const reader = find(root, (el) => el.props.class === 'reader-window maximized')
  const page = () => textOf(find(root, (el) => el.props.class === 'page-indicator')).trim()
  assert.equal(documentEvents.activeElement, reader)
  await settle()
  pressReaderKey('a')
  await nextTick()
  assert.match(page(), /^1\s*\/\s*4$/)

  const input = node('input')
  input.focus()
  documentEvents.dispatchEvent(new Event('visibilitychange'))
  assert.equal(documentEvents.activeElement, input)
  assert.equal(pressReaderKey(' ').defaultPrevented, false)
  await nextTick()
  assert.match(page(), /^1\s*\/\s*4$/)

  reader.focus()
  click(find(root, (el) => el.props.title === '查看本书书签'))
  await nextTick()
  assert.ok(find(root, (el) => el.props.class === 'reader-bookmarks'))
  windowEvents.dispatchEvent(new Event('jm-android-back'))
  await nextTick()
  assert.equal(find(root, (el) => el.props.class === 'reader-bookmarks'), undefined)
  assert.ok(store.activeReaderTarget)
  assert.equal(pressReaderKey('Escape').defaultPrevented, true)
  assert.equal(store.activeReaderTarget, null)
  const nativeRequestsBeforeClose = requestReaderFocus.mock.callCount()
  app.unmount()
  documentEvents.dispatchEvent(new Event('visibilitychange'))
  assert.equal(requestReaderFocus.mock.callCount(), nativeRequestsBeforeClose)
  assert.equal(documentEvents.activeElement, launcher)
  assert.equal(pressReaderKey(' ').defaultPrevented, false)
  documentEvents.activeElement = documentEvents.body
})

const weeklyInfo = {
  categories: [{}, { id: '28', time: '第 28 期' }, { id: '27', time: '第 27 期' }],
  type: [{ title: '无效分类' }, { id: 'manhua', title: '国漫' }, { id: 'manga', title: '日漫' }],
}

test('weekly picks manga initially and keeps the current issue and category across slow replies and errors', async (t) => {
  t.mock.method(console, 'error', () => {})
  t.mock.method(commands, 'getWeeklyInfo', async () => ok(weeklyInfo))
  const manga = Promise.withResolvers()
  const manhua = Promise.withResolvers()
  const getWeekly = t.mock.method(commands, 'getWeekly', async () => ok({ total: 0, list: [] }))
  getWeekly.mock.mockImplementationOnce(() => manga.promise, 0)
  getWeekly.mock.mockImplementationOnce(() => manhua.promise, 1)
  const { root, store, message } = mount(t, WeeklyPane)
  await settle()
  assert.deepEqual(getWeekly.mock.calls[0].arguments, ['28', 'manga'])
  await choose(root, '选择榜单分类', '国漫')
  await choose(root, '选择榜单期数', '第 27 期')
  await settle()
  assert.deepEqual(getWeekly.mock.calls.map((call) => call.arguments), [
    ['28', 'manga'], ['28', 'manhua'], ['27', 'manhua'],
  ])
  assert.match(textOf(root), /该期该分类暂无内容/)

  manga.resolve(ok({ total: 1, list: [{ id: 4, name: '过期数据' }] }))
  manhua.reject(new Error('过期错误'))
  await settle()
  assert.deepEqual(store.getWeeklyResult.list, [])
  assert.equal(message.error.mock.callCount(), 0)

  getWeekly.mock.mockImplementationOnce(async () => failed('当前榜单超时'))
  click(find(root, (el) => el.props['aria-label'] === '刷新榜单'))
  await settle()
  assert.match(message.error.mock.calls[0].arguments[0], /当前榜单超时/)
  assert.equal(find(root, (el) => el.props['aria-label'] === '刷新榜单').props.disabled, false)
})

test('weekly shows unavailable metadata, then retries using the first valid type if manga is absent', async (t) => {
  const getInfo = t.mock.method(commands, 'getWeeklyInfo', async () => ok({
    ...weeklyInfo, type: [{ title: '缺少标识' }, { id: 'manhua', title: '国漫' }],
  }))
  getInfo.mock.mockImplementationOnce(async () => ok({ categories: [], type: weeklyInfo.type }))
  const getWeekly = t.mock.method(commands, 'getWeekly', async () => ok({ total: 0, list: [] }))
  const { root, message } = mount(t, WeeklyPane)
  await settle()
  assert.equal(getWeekly.mock.callCount(), 0)
  assert.match(message.warning.mock.calls[0].arguments[0], /没有可用期数或分类/)
  clickButton(root, '重新加载')
  await settle()
  assert.deepEqual(getWeekly.mock.calls[0].arguments, ['28', 'manhua'])
  assert.match(textOf(root), /国漫/)
})
