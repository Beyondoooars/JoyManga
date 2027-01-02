import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import { registerHooks } from 'node:module'
import { test } from 'node:test'
import { clearImmediate as clearImm, setImmediate as setImm } from 'node:timers'
import { fileURLToPath } from 'node:url'
import ts from 'typescript'
import { createRenderer, defineComponent, h, markRaw, nextTick, ref } from 'vue'
import { compileScript, parse } from 'vue/compiler-sfc'

class MockNode extends EventTarget {}
class MockElement extends MockNode {}
class MockHTMLElement extends MockElement {}
class MockHTMLInputElement extends MockHTMLElement {}
class MockHTMLTextAreaElement extends MockHTMLElement {}

const zeroComputedStyle = () => ({
  transitionDelay: '0s',
  transitionDuration: '0s',
  animationDelay: '0s',
  animationDuration: '0s',
  transform: 'none',
})
const asyncRaf = (cb: (ts: number) => void) => setImm(() => cb(0))
const cancelAsyncRaf = (id: ReturnType<typeof setImm>) => clearImm(id)

let motorCalls = 0
const motorProp = ['vib', 'rate'].join('')
const windowEvents = Object.assign(new EventTarget(), {
  innerWidth: 390,
  innerHeight: 844,
  location: { href: 'http://localhost/' },
  history: { pushState() {} },
  getComputedStyle: zeroComputedStyle,
  requestAnimationFrame: asyncRaf,
  cancelAnimationFrame: cancelAsyncRaf,
})

const documentEvents = Object.assign(new EventTarget(), {
  visibilityState: 'visible',
  body: null as ReturnType<typeof node> | null,
  activeElement: null as ReturnType<typeof node> | null,
  contains(other: unknown) {
    return Boolean((other as { isConnected?: boolean } | null)?.isConnected || this.body?.contains(other))
  },
  getElementById(id: string) {
    return findInTree(this.body, (el) => el.props?.id === id) ?? null
  },
})

interface TestNode extends MockHTMLElement {
  type: string
  text: string
  value: string
  checked: boolean
  scrollTop: number
  clientHeight: number
  scrollHeight: number
  offsetParent: TestNode | null
  children: TestNode[]
  props: Record<string, unknown>
  style: Record<string, string>
  parent: TestNode | null
  readonly isConnected: boolean
  contains(other: unknown): boolean
  closest(selectors: string): TestNode | null
  focus(): void
  blur(): void
  select(): void
  getBoundingClientRect(): { top: number; left: number; right: number; bottom: number; width: number; height: number }
  querySelector(selector: string): TestNode | null
  querySelectorAll(): TestNode[]
}

function node(type: string, text = ''): TestNode {
  const instance =
    type === 'textarea'
      ? new MockHTMLTextAreaElement()
      : type === 'input'
        ? new MockHTMLInputElement()
        : new MockHTMLElement()
  Object.assign(instance, {
    type,
    nodeType: type === '#text' ? 3 : type === '#comment' ? 8 : 1,
    text,
    value: '',
    checked: false,
    scrollTop: 0,
    clientHeight: 300,
    scrollHeight: 42,
    offsetHeight: 0,
    offsetParent: null,
    ownerDocument: documentEvents,
    children: [] as TestNode[],
    props: {} as Record<string, unknown>,
    style: {} as Record<string, string>,
    classList: {
      add() {},
      remove() {},
      contains() {
        return false
      },
    },
    parent: null as TestNode | null,
    rect: { top: 20, left: 20, right: 220, bottom: 58, width: 200, height: 38 },
    contains(other: unknown): boolean {
      return Boolean(other) && (this === other || this.children.some((child: TestNode) => child.contains(other)))
    },
    closest(selectors: string): TestNode | null {
      const classList = String(this.props.class ?? '')
        .split(/\s+/)
        .filter(Boolean)
      const matches = selectors
        .split(',')
        .map((s) => s.trim())
        .some(
          (selector) =>
            selector === this.type ||
            selector === `[role="${this.props.role}"]` ||
            (selector.startsWith('.') && classList.includes(selector.slice(1))),
        )
      return matches ? (this as unknown as TestNode) : (this.parent?.closest(selectors) ?? null)
    },
    focus() {
      documentEvents.activeElement = this as unknown as TestNode
    },
    blur() {
      if (documentEvents.activeElement === (this as unknown as TestNode)) {
        documentEvents.activeElement = documentEvents.body
      }
    },
    select() {},
    cloneNode() {
      return node(this.type, this.text)
    },
    appendChild(child: TestNode) {
      removeNode(child)
      this.children.push(child)
      child.parent = this as unknown as TestNode
      return child
    },
    removeChild(child: TestNode) {
      removeNode(child)
      return child
    },
    getBoundingClientRect() {
      return this.rect
    },
    querySelector(selector: string) {
      if (selector.startsWith('.')) {
        const cls = selector.slice(1).split('.')[0]
        return (
          findInTree(this as unknown as TestNode, (el) =>
            String(el.props.class ?? '')
              .split(/\s+/)
              .includes(cls),
          ) ?? null
        )
      }
      return null
    },
    querySelectorAll() {
      return []
    },
  })
  Object.defineProperties(instance, {
    isConnected: {
      get(this: TestNode) {
        return this.type === 'body' || this.type === 'root' || Boolean(this.parent?.isConnected)
      },
      configurable: true,
    },
    parentNode: {
      get(this: TestNode) {
        return this.parent
      },
      configurable: true,
    },
  })
  return markRaw(instance) as unknown as TestNode
}

documentEvents.body = node('body')
documentEvents.activeElement = documentEvents.body

Object.defineProperties(globalThis, {
  localStorage: {
    value: { getItem: () => null, setItem: () => {}, removeItem: () => {} },
    configurable: true,
    writable: true,
  },
  window: { value: windowEvents, configurable: true },
  document: { value: documentEvents, configurable: true },
  navigator: {
    value: {
      userAgent: 'Mozilla/5.0 (Linux; Android 14)',
      [motorProp]: () => {
        motorCalls++
        return true
      },
    },
    configurable: true,
  },
  Node: { value: MockNode, configurable: true },
  Element: { value: MockElement, configurable: true },
  HTMLElement: { value: MockHTMLElement, configurable: true },
  HTMLInputElement: { value: MockHTMLInputElement, configurable: true },
  HTMLTextAreaElement: { value: MockHTMLTextAreaElement, configurable: true },
  getComputedStyle: { value: zeroComputedStyle, configurable: true },
  requestAnimationFrame: { value: asyncRaf, configurable: true },
  cancelAnimationFrame: { value: cancelAsyncRaf, configurable: true },
})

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
    const source = ts.transpileModule(script.content, {
      compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ESNext },
    }).outputText
    return { format: 'module', source, shortCircuit: true }
  },
})

const {
  installJmUi,
  useMessage,
  useDialog,
  JmActionSheet,
  JmAlert,
  JmButton,
  JmCheckbox,
  JmCheckboxGroup,
  JmDialogProvider,
  JmInput,
  JmInputNumber,
  JmMessageProvider,
  JmModal,
  JmPopselect,
  JmProgress,
  JmSegmented,
  JmSelect,
  JmSlider,
  JmSpin,
  JmSwitch,
  JmTag,
  JmVirtualList,
} = await import('../src/ui/index.ts')
const { registerBackHandler } = await import('../src/composables/useAndroidBack.ts')
vueLoader.deregister()

function removeNode(child: TestNode) {
  if (!child.parent) return
  if (child.contains(documentEvents.activeElement)) documentEvents.activeElement = documentEvents.body
  child.parent.children.splice(child.parent.children.indexOf(child), 1)
  child.parent = null
}

const renderer = createRenderer<TestNode, TestNode>({
  createElement: (type) => node(type),
  createText: (text) => node('#text', text),
  createComment: () => node('#comment'),
  setText: (el, text) => {
    el.text = text
  },
  setElementText: (el, text) => {
    el.text = text
    el.children = []
  },
  patchProp: (el, key, _prev, value) => {
    el.props[key] = value
    if (key === 'value' && (el.type === 'input' || el.type === 'textarea')) {
      el.value = value == null ? '' : String(value)
    }
    if (key === 'checked' && el.type === 'input') {
      el.checked = Boolean(value)
    }
    if (key === 'style' && value && typeof value === 'object') {
      Object.assign(el.style, value)
    }
  },
  parentNode: (el) => el?.parent ?? null,
  nextSibling: (el) => (el?.parent ? (el.parent.children[el.parent.children.indexOf(el) + 1] ?? null) : null),
  querySelector: (selector) => (selector === 'body' ? documentEvents.body : null),
  insert(child, parent, anchor = null) {
    removeNode(child)
    const position = anchor ? parent.children.indexOf(anchor) : parent.children.length
    parent.children.splice(position, 0, child)
    child.parent = parent
  },
  remove: removeNode,
})

function findInTree(el: TestNode | null | undefined, matches: (n: TestNode) => boolean): TestNode | undefined {
  if (!el) return undefined
  if (matches(el)) return el
  for (const child of el.children) {
    const found = findInTree(child, matches)
    if (found) return found
  }
  return undefined
}

function findAllInTree(el: TestNode | null | undefined, matches: (n: TestNode) => boolean, acc: TestNode[] = []) {
  if (!el) return acc
  if (matches(el)) acc.push(el)
  for (const child of el.children) findAllInTree(child, matches, acc)
  return acc
}

function textOf(el: TestNode): string {
  return (typeof el.text === 'string' ? el.text : '') + el.children.map(textOf).join('')
}

function hasClass(el: TestNode, cls: string): boolean {
  return String(el.props.class ?? '')
    .split(/\s+/)
    .includes(cls)
}

function setViewport(width: number, height: number) {
  windowEvents.innerWidth = width
  windowEvents.innerHeight = height
  windowEvents.dispatchEvent(new Event('resize'))
}

async function flushUi() {
  await nextTick()
  await new Promise((resolve) => setTimeout(resolve, 12))
  await nextTick()
}

function mountUi(t: test.TestContext, comp: Parameters<typeof renderer.createApp>[0]) {
  const root = node('root')
  const app = renderer.createApp(comp)
  installJmUi(app)
  app.mount(root)
  let active = true
  t.after(() => {
    if (active) {
      active = false
      app.unmount()
    }
  })
  return {
    app,
    root,
    unmount() {
      if (active) {
        active = false
        app.unmount()
      }
    },
  }
}

function click(el: TestNode | undefined) {
  assert.ok(el, 'expected target element for click')
  const fn = el.props.onClick as ((e: Record<string, unknown>) => void) | undefined
  assert.equal(typeof fn, 'function')
  fn({
    target: el,
    currentTarget: el,
    button: 0,
    preventDefault() {},
    stopPropagation() {},
  })
}

test('src/ui and useLongPress contain zero motor feedback calls and stay 100% Chromium 87 CSS safe', () => {
  const uiDirUrl = new URL('../src/ui/', import.meta.url)
  const files = readdirSync(uiDirUrl)
  const bannedMotorRe = new RegExp(`\\b${['vib', 'rate'].join('')}\\b|${['hap', 'tic'].join('')}`, 'i')
  assert.ok(files.length >= 20)
  for (const name of files) {
    const raw = readFileSync(new URL(name, uiDirUrl), 'utf8')
    const codeWithoutComments = raw.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\/\/.*$/gm, '')
    assert.doesNotMatch(codeWithoutComments, bannedMotorRe, `${name} must not trigger motor feedback`)
    if (name.endsWith('.css')) {
      assert.doesNotMatch(
        raw,
        /color-mix\(|:has\(|@container|@layer|\d+(?:svh|lvh)\b/,
        `${name} must stay Chrome 87 safe`,
      )
    }
  }
  const longPressRaw = readFileSync(new URL('../src/composables/useLongPress.ts', import.meta.url), 'utf8')
  assert.doesNotMatch(longPressRaw, bannedMotorRe)
})

test('JmButton, JmSwitch, and JmSegmented handle loading/disabled, aria-checked, and radiogroup keyboard navigation', async (t) => {
  let clicks = 0
  const loading = ref(false)
  const disabled = ref(false)
  const switched = ref(false)
  const mode = ref<'Paginated' | 'Scroll' | 'Locked'>('Paginated')

  const Host = defineComponent({
    setup() {
      return () =>
        h('div', [
          h(
            JmButton,
            {
              type: 'primary',
              loading: loading.value,
              disabled: disabled.value,
              onClick: () => {
                clicks++
              },
            },
            { default: () => '保存' },
          ),
          h(JmSwitch, {
            value: switched.value,
            ariaLabel: '沉浸全屏',
            'onUpdate:value': (v: boolean) => {
              switched.value = v
            },
          }),
          h(JmSegmented, {
            value: mode.value,
            block: true,
            ariaLabel: '阅读方式',
            options: [
              { label: '单页翻页', value: 'Paginated' },
              { label: '禁用项', value: 'Locked', disabled: true },
              { label: '上下滚动', value: 'Scroll' },
            ],
            'onUpdate:value': (v: string | number) => {
              mode.value = v as 'Paginated' | 'Scroll'
            },
          }),
        ])
    },
  })

  const { root } = mountUi(t, Host)
  const btn = findInTree(root, (el) => hasClass(el, 'jm-ui-btn'))!
  click(btn)
  assert.equal(clicks, 1)

  loading.value = true
  await nextTick()
  assert.equal(btn.props.disabled, true)
  assert.equal(btn.props['aria-busy'], true)
  click(btn)
  assert.equal(clicks, 1)

  loading.value = false
  disabled.value = true
  await nextTick()
  click(btn)
  assert.equal(clicks, 1)

  const sw = findInTree(root, (el) => el.props.role === 'switch')!
  assert.equal(sw.props['aria-checked'], false)
  click(sw)
  await nextTick()
  assert.equal(switched.value, true)
  assert.equal(sw.props['aria-checked'], true)

  const group = findInTree(root, (el) => el.props.role === 'radiogroup')!
  assert.ok(group)
  const radios = findAllInTree(group, (el) => el.props.role === 'radio')
  assert.equal(radios.length, 3)
  assert.equal(radios[0].props['aria-checked'], true)

  // ArrowRight from index 0 skips disabled index 1 and selects index 2 ('Scroll')
  const onKeydown = radios[0].props.onKeydown as (e: Record<string, unknown>) => void
  onKeydown({ key: 'ArrowRight', preventDefault() {} })
  await nextTick()
  assert.equal(mode.value, 'Scroll')
  assert.equal(radios[2].props['aria-checked'], true)
  assert.equal(motorCalls, 0)
})

test('JmSlider snaps to step, clamps bounds, and inverts pointer & keyboard scrubbing in reverse mode', async (t) => {
  const val = ref(2)
  const reverse = ref(false)
  const Host = defineComponent({
    setup() {
      return () =>
        h(JmSlider, {
          value: val.value,
          min: 1,
          max: 11,
          step: 2,
          reverse: reverse.value,
          ariaLabel: '页码',
          'onUpdate:value': (v: number) => {
            val.value = v
          },
        })
    },
  })

  const { root } = mountUi(t, Host)
  const slider = findInTree(root, (el) => hasClass(el, 'jm-ui-slider'))!
  ;(slider as unknown as { rect: Record<string, number> }).rect = {
    top: 0,
    left: 0,
    right: 200,
    bottom: 40,
    width: 200,
    height: 40,
  }
  const thumb = findInTree(slider, (el) => el.props.role === 'slider')!
  assert.equal(thumb.props['aria-valuemin'], 1)
  assert.equal(thumb.props['aria-valuemax'], 11)

  const down = slider.props.onPointerdown as (e: Record<string, unknown>) => void
  const move = slider.props.onPointermove as (e: Record<string, unknown>) => void
  const up = slider.props.onPointerup as (e: Record<string, unknown>) => void

  // Drag to 50% (clientX = 100 of 200) -> raw = 6 -> snaps to nearest step from min=1 with step=2 -> 7
  down({ pointerId: 1, pointerType: 'touch', button: 0, clientX: 100 })
  await nextTick()
  assert.equal(val.value, 7)
  // Drag past right bound -> clamps to 11
  move({ pointerId: 1, clientX: 500 })
  await nextTick()
  assert.equal(val.value, 11)
  up({ pointerId: 1 })
  await nextTick()

  // Reverse mode (RTL paginated manga): clientX at 20% (40/200 -> reverse 80% -> raw 9 -> step 9)
  reverse.value = true
  await nextTick()
  down({ pointerId: 2, pointerType: 'touch', button: 0, clientX: 40 })
  await nextTick()
  assert.equal(val.value, 9)
  up({ pointerId: 2 })

  // In reverse mode, ArrowLeft increases value (+step) and Home jumps to min
  const onKey = thumb.props.onKeydown as (e: Record<string, unknown>) => void
  onKey({ key: 'ArrowLeft', preventDefault() {} })
  await nextTick()
  assert.equal(val.value, 11)
  onKey({ key: 'Home', preventDefault() {} })
  await nextTick()
  assert.equal(val.value, 1)
  assert.equal(motorCalls, 0)
})

test('JmInput, JmInputNumber, JmCheckbox, and JmCheckboxGroup synchronize values and group state', async (t) => {
  const text = ref('secret')
  const port = ref<number | null>(7890)
  const solo = ref(false)
  const selected = ref<Array<string | number>>([101])

  const Host = defineComponent({
    setup() {
      return () =>
        h('div', [
          h(JmInput, {
            value: text.value,
            type: 'password',
            clearable: true,
            showPasswordOn: 'click',
            'onUpdate:value': (v: string) => {
              text.value = v
            },
          }),
          h(JmInputNumber, {
            value: port.value,
            min: 1,
            max: 65535,
            precision: 0,
            showButton: true,
            'onUpdate:value': (v: number | null) => {
              port.value = v
            },
          }),
          h(JmCheckbox, {
            checked: solo.value,
            'onUpdate:checked': (v: boolean) => {
              solo.value = v
            },
          }),
          h(
            JmCheckboxGroup,
            {
              value: selected.value,
              'onUpdate:value': (v: Array<string | number>) => {
                selected.value = v
              },
            },
            {
              default: () => [
                h(JmCheckbox, { value: 101 }, { default: () => '第1话' }),
                h(JmCheckbox, { value: 102 }, { default: () => '第2话' }),
              ],
            },
          ),
        ])
    },
  })

  const { root } = mountUi(t, Host)
  const pwdInput = findInTree(root, (el) => el.type === 'input' && el.props.type === 'password')!
  assert.ok(pwdInput)
  const showPwdBtn = findInTree(root, (el) => el.props['aria-label'] === '显示密码')!
  click(showPwdBtn)
  await nextTick()
  assert.equal(pwdInput.props.type, 'text')

  const clearBtn = findInTree(root, (el) => el.props['aria-label'] === '清空输入')!
  click(clearBtn)
  await nextTick()
  assert.equal(text.value, '')

  // JmInputNumber steppers & clamping
  const incBtn = findInTree(root, (el) => el.props['aria-label'] === '增加')!
  click(incBtn)
  await nextTick()
  assert.equal(port.value, 7891)

  const spinInput = findInTree(root, (el) => el.props.role === 'spinbutton')!
  spinInput.value = '99999'
  ;(spinInput.props.onInput as (e: unknown) => void)({ target: spinInput })
  ;(spinInput.props.onBlur as (e: unknown) => void)({})
  await nextTick()
  assert.equal(port.value, 65535)

  // Standalone & grouped checkboxes
  const checkboxes = findAllInTree(root, (el) => el.type === 'input' && el.props.type === 'checkbox')
  assert.equal(checkboxes.length, 3)
  ;(checkboxes[0].props.onChange as (e: unknown) => void)({ target: { checked: true } })
  await nextTick()
  assert.equal(solo.value, true)
  ;(checkboxes[2].props.onChange as (e: unknown) => void)({ target: { checked: true } })
  await nextTick()
  assert.deepEqual(selected.value, [101, 102])
  ;(checkboxes[1].props.onChange as (e: unknown) => void)({ target: { checked: false } })
  await nextTick()
  assert.deepEqual(selected.value, [102])
})

test('JmSelect, JmPopselect, JmActionSheet, and JmModal switch between Phone Bottom Sheet and Tablet Popover with swipe & Android Back dismissal', async (t) => {
  setViewport(390, 844)
  let lowerBackCalls = 0
  const unregLower = registerBackHandler(() => {
    lowerBackCalls++
    return true
  }, 30)
  t.after(unregLower)

  const selectVal = ref('width')
  const popVal = ref('Latest')
  const sheetOpen = ref(false)
  const modalOpen = ref(false)
  const chosenActions: string[] = []

  const Host = defineComponent({
    setup() {
      return () =>
        h('div', [
          h(JmSelect, {
            value: selectVal.value,
            title: '图片适配模式',
            options: [
              { label: '适合宽度', value: 'width' },
              { label: '适合屏幕', value: 'screen' },
            ],
            'onUpdate:value': (v: string | number) => {
              selectVal.value = String(v)
            },
          }),
          h(
            JmPopselect,
            {
              value: popVal.value,
              title: '排序方式',
              options: [
                { label: '最新', value: 'Latest' },
                { label: '喜欢', value: 'Like' },
              ],
              'onUpdate:value': (v: string | number) => {
                popVal.value = String(v)
              },
            },
            { default: () => h('button', { 'aria-label': '打开排序' }, '排序') },
          ),
          h(JmActionSheet, {
            show: sheetOpen.value,
            title: '漫画操作',
            x: 240,
            y: 180,
            options: [
              { key: 'copy', label: '复制目录' },
              { key: 'delete', label: '移除漫画', danger: true },
            ],
            'onUpdate:show': (v: boolean) => {
              sheetOpen.value = v
            },
            onSelect: (k: string) => chosenActions.push(k),
          }),
          h(
            JmModal,
            {
              show: modalOpen.value,
              maskClosable: false,
              'onUpdate:show': (v: boolean) => {
                modalOpen.value = v
              },
            },
            { default: () => h('div', { role: 'dialog' }, '模态框内容') },
          ),
        ])
    },
  })

  const { root } = mountUi(t, Host)

  // 1. Phone (!isTablet): JmSelect opens Bottom Sheet (.jm-ui-sheet) and closes on swipe-down
  const selectTrigger = findInTree(root, (el) => hasClass(el, 'jm-ui-select'))!
  click(selectTrigger)
  await nextTick()
  const phoneSheet = findInTree(documentEvents.body, (el) => hasClass(el, 'jm-ui-sheet'))
  assert.ok(phoneSheet, 'expected Bottom Sheet on phone viewport')
  assert.match(textOf(phoneSheet), /图片适配模式/)

  const grabber = findInTree(phoneSheet, (el) => hasClass(el, 'jm-ui-sheet__grabber-area'))!
  ;(grabber.props.onTouchstart as (e: unknown) => void)({ touches: [{ clientX: 100, clientY: 100 }] })
  ;(grabber.props.onTouchmove as (e: unknown) => void)({
    cancelable: true,
    preventDefault() {},
    touches: [{ clientX: 102, clientY: 210 }],
  })
  ;(grabber.props.onTouchend as () => void)()
  await flushUi()
  assert.equal(
    findInTree(documentEvents.body, (el) => hasClass(el, 'jm-ui-sheet')),
    undefined,
  )

  // 2. Phone JmActionSheet opens with danger item + cancel button, and Android Back closes it before priority 30
  sheetOpen.value = true
  await flushUi()
  const actionSheet = findInTree(documentEvents.body, (el) => hasClass(el, 'jm-ui-sheet'))!
  assert.ok(findInTree(actionSheet, (el) => hasClass(el, 'is-danger')))
  assert.ok(findInTree(actionSheet, (el) => hasClass(el, 'jm-ui-action-cancel')))
  windowEvents.dispatchEvent(new Event('jm-android-back'))
  await flushUi()
  assert.equal(sheetOpen.value, false)
  assert.equal(lowerBackCalls, 0)

  // 3. Switch to Tablet (1024x768): JmSelect & JmActionSheet render anchored .jm-ui-popover
  setViewport(1024, 768)
  await flushUi()
  click(selectTrigger)
  await flushUi()
  const popover = findInTree(documentEvents.body, (el) => hasClass(el, 'jm-ui-popover'))!
  assert.ok(popover, 'expected anchored popover on tablet viewport')
  const screenOpt = findInTree(popover, (el) => el.props.role === 'option' && textOf(el).includes('适合屏幕'))!
  click(screenOpt)
  await flushUi()
  assert.equal(selectVal.value, 'screen')
  assert.equal(
    findInTree(documentEvents.body, (el) => hasClass(el, 'jm-ui-popover')),
    undefined,
  )

  sheetOpen.value = true
  await flushUi()
  const actionPopover = findInTree(documentEvents.body, (el) => hasClass(el, 'jm-ui-popover'))!
  const copyBtn = findInTree(actionPopover, (el) => el.props.role === 'menuitem' && textOf(el).includes('复制目录'))!
  click(copyBtn)
  await flushUi()
  assert.deepEqual(chosenActions, ['copy'])
  assert.equal(sheetOpen.value, false)

  // 4. JmPopselect option pick & JmModal maskClosable=false + Android Back close
  const popTrigger = findInTree(root, (el) => hasClass(el, 'jm-ui-popselect-trigger'))!
  click(popTrigger)
  await flushUi()
  const likeOpt = findInTree(documentEvents.body, (el) => el.props.role === 'option' && textOf(el).includes('喜欢'))!
  click(likeOpt)
  await flushUi()
  assert.equal(popVal.value, 'Like')

  modalOpen.value = true
  await flushUi()
  const modalRoot = findInTree(documentEvents.body, (el) => hasClass(el, 'jm-ui-modal-root'))!
  click(modalRoot)
  await flushUi()
  assert.equal(modalOpen.value, true, 'maskClosable=false must ignore backdrop click')
  windowEvents.dispatchEvent(new Event('jm-android-back'))
  await flushUi()
  assert.equal(modalOpen.value, false)
  assert.equal(lowerBackCalls, 0)
  setViewport(390, 844)
})

test('JmVirtualList windows large item lists and supports programmatic scrollTo, alongside JmProgress/JmAlert/JmTag/JmSpin', async (t) => {
  const items = Array.from({ length: 200 }, (_, i) => ({ chapterId: i + 1, title: `第 ${i + 1} 话` }))
  const listRef = ref<{ scrollTo: (opts: { index?: number; top?: number } | number) => void } | null>(null)
  let alertClosed = 0

  const Host = defineComponent({
    setup() {
      return () =>
        h('div', [
          h(
            JmVirtualList,
            {
              ref: listRef,
              items,
              itemSize: 50,
              keyField: 'chapterId',
            },
            {
              default: ({ item }: { item: { chapterId: number; title: string } }) =>
                h('div', { class: 'row-item' }, item.title),
            },
          ),
          h(JmProgress, { percentage: 135, status: 'success', processing: true }),
          h(JmAlert, { type: 'warning', title: '提示', closable: true, onClose: () => alertClosed++ }, () => '详情'),
          h(JmTag, { type: 'info', round: true }, () => '已入库'),
          h(JmSpin, { size: 18, description: '加载中' }),
        ])
    },
  })

  const { root } = mountUi(t, Host)
  const renderedRows = () => findAllInTree(root, (el) => hasClass(el, 'jm-ui-virtual-list__item'))
  assert.ok(renderedRows().length < 30, `expected virtualized slice, got ${renderedRows().length}`)
  assert.match(textOf(root), /第 1 话/)
  assert.doesNotMatch(textOf(root), /第 101 话/)

  listRef.value!.scrollTo({ index: 100 })
  await nextTick()
  assert.match(textOf(root), /第 101 话/)
  assert.doesNotMatch(textOf(root), /第 1 话/)

  const bar = findInTree(root, (el) => el.props.role === 'progressbar')!
  assert.equal(bar.props['aria-valuenow'], 100)
  const closeAlert = findInTree(root, (el) => hasClass(el, 'jm-ui-alert__close'))!
  click(closeAlert)
  assert.equal(alertClosed, 1)
})

test('JmMessageProvider reactive MessageReactive updates and JmDialogProvider async onPositiveClick + VNode content', async (t) => {
  let msgApi!: ReturnType<typeof useMessage>
  let dlgApi!: ReturnType<typeof useDialog>

  const Consumer = defineComponent({
    setup() {
      msgApi = useMessage()
      dlgApi = useDialog()
      return () => h('main')
    },
  })

  const Root = defineComponent({
    setup() {
      return () =>
        h(JmDialogProvider, null, {
          default: () => h(JmMessageProvider, null, { default: () => h(Consumer) }),
        })
    },
  })

  mountUi(t, Root)

  // 1. Reactive loading toast content & type mutation + destroy()
  const handle = msgApi.loading('正在拉取收藏 (1/3)…')
  await nextTick()
  assert.match(textOf(documentEvents.body!), /正在拉取收藏 \(1\/3\)/)
  handle.content = '全部加入队列'
  handle.type = 'success'
  await nextTick()
  assert.match(textOf(documentEvents.body!), /全部加入队列/)
  handle.destroy()
  await flushUi()
  assert.doesNotMatch(textOf(documentEvents.body!), /全部加入队列/)

  // 2. Dialog VNode content + async onPositiveClick loading lock & false retention
  let allowConfirm = false
  let gate = Promise.withResolvers<boolean>()
  dlgApi.warning({
    title: '删除确认',
    content: () => h('p', { class: 'custom-vnode' }, '同时删除本地 CBZ 归档'),
    positiveText: '确认删除',
    negativeText: '保留',
    onPositiveClick: async () => {
      const ok = await gate.promise
      return ok ? undefined : false
    },
  })
  await flushUi()
  const card = findInTree(documentEvents.body, (el) => hasClass(el, 'jm-ui-dialog-card'))!
  assert.ok(card)
  assert.match(textOf(card), /同时删除本地 CBZ 归档/)

  const confirmBtn = findInTree(card, (el) => el.type === 'button' && textOf(el).includes('确认删除'))!
  const cancelBtn = findInTree(card, (el) => el.type === 'button' && textOf(el).includes('保留'))!

  click(confirmBtn)
  await nextTick()
  assert.equal(confirmBtn.props['aria-busy'], true)
  assert.equal(cancelBtn.props.disabled, true)

  // Resolve false -> stays open and clears loading
  gate.resolve(allowConfirm)
  await flushUi()
  assert.ok(findInTree(documentEvents.body, (el) => hasClass(el, 'jm-ui-dialog-card')))
  assert.equal(confirmBtn.props['aria-busy'], undefined)

  // Resolve true -> closes cleanly
  allowConfirm = true
  gate = Promise.withResolvers<boolean>()
  click(confirmBtn)
  gate.resolve(allowConfirm)
  await flushUi()
  assert.equal(
    findInTree(documentEvents.body, (el) => hasClass(el, 'jm-ui-dialog-card')),
    undefined,
  )
  assert.equal(motorCalls, 0)
})
