import test from 'node:test'
import assert from 'node:assert/strict'
import { ref } from 'vue'
import { useReaderTransform } from '../src/composables/useReaderTransform.ts'
import type { ReadingDirection } from '../src/bindings.ts'
import {
  FIT_MODES,
  MAX_SCALE,
  clampTransform,
  computeScrollWindow,
  nextFitMode,
  panTransform,
  pinchTransform,
  resetForPageChange,
  toggleZoom,
} from '../src/utils/readerZoom.ts'

const container = { width: 1000, height: 800 }

test('fit mode cycles through all four modes', () => {
  let mode = FIT_MODES[0]
  const seen = new Set()
  for (let i = 0; i < FIT_MODES.length; i++) {
    seen.add(mode)
    mode = nextFitMode(mode)
  }
  assert.equal(seen.size, 4)
  // 循环一圈回到起点，不会卡住
  assert.equal(mode, FIT_MODES[0])
})

test('double tap zooms to 2x around the tapped point then resets', () => {
  const point = { x: container.width / 2 + 100, y: container.height / 2 }
  const zoomed = toggleZoom(resetForPageChange(), point, container)
  assert.equal(zoomed.scale, 2)
  // 点在中心右侧，内容应向左移，使该点回到视野中央
  assert.ok(zoomed.offsetX < 0)

  const reset = toggleZoom(zoomed, point, container)
  assert.deepEqual(reset, { scale: 1, offsetX: 0, offsetY: 0 })
})

test('pinch is clamped to the allowed scale range', () => {
  const start = { scale: 1, offsetX: 0, offsetY: 0 }
  const anchor = { x: 500, y: 400 }
  assert.equal(pinchTransform(start, anchor, 100, container).scale, MAX_SCALE)
  assert.equal(pinchTransform(start, anchor, 0.1, container).scale, 1)
})

test('pan is clamped so the image cannot leave the viewport', () => {
  const clamped = clampTransform({ scale: 2, offsetX: 99999, offsetY: -99999 }, container)
  assert.equal(clamped.offsetX, container.width / 2)
  assert.equal(clamped.offsetY, -container.height / 2)
})

test('scale back to 1 clears any offset', () => {
  const result = clampTransform({ scale: 1, offsetX: 40, offsetY: 40 }, container)
  assert.deepEqual(result, { scale: 1, offsetX: 0, offsetY: 0 })
})

test('pinchTransform preserves existing offset and avoids drift when clamped at MAX_SCALE', () => {
  const start = { scale: 4, offsetX: 200, offsetY: -100 }
  const anchor = { x: 700, y: 500 }
  const zoomedToMax = pinchTransform(start, anchor, 10, container)
  const exactToMax = pinchTransform(start, anchor, MAX_SCALE / 4, container)
  assert.equal(zoomedToMax.scale, MAX_SCALE)
  assert.deepEqual(zoomedToMax, exactToMax)
})

test('panTransform pans within bounds when zoomed and returns identity when unzoomed', () => {
  const start = { scale: 2, offsetX: 100, offsetY: -50 }
  assert.deepEqual(panTransform({ scale: 1, offsetX: 0, offsetY: 0 }, 50, -50, container), {
    scale: 1,
    offsetX: 0,
    offsetY: 0,
  })
  assert.deepEqual(panTransform({ scale: 1.005, offsetX: 25, offsetY: -15 }, 50, -50, container), {
    scale: 1,
    offsetX: 0,
    offsetY: 0,
  })
  const panned = panTransform(start, 60, 80, container)
  assert.deepEqual(panned, { scale: 2, offsetX: 160, offsetY: 30 })
  assert.deepEqual(start, { scale: 2, offsetX: 100, offsetY: -50 })

  const cumulative = panTransform(panned, 100, -100, container)
  assert.deepEqual(cumulative, { scale: 2, offsetX: 260, offsetY: -70 })

  const clamped = panTransform({ scale: MAX_SCALE, offsetX: -1000, offsetY: 1000 }, -5000, 5000, container)
  assert.equal(clamped.scale, MAX_SCALE)
  assert.equal(clamped.offsetX, -(container.width * (MAX_SCALE - 1)) / 2)
  assert.equal(clamped.offsetY, (container.height * (MAX_SCALE - 1)) / 2)
})

test('computeScrollWindow bounds page window near start, middle, end and empty chapters', () => {
  assert.deepEqual(computeScrollWindow(1, 0, 8), { start: 1, end: 0 })
  assert.deepEqual(computeScrollWindow(1, 50, 8), { start: 1, end: 9 })
  assert.deepEqual(computeScrollWindow(20, 50, 8), { start: 12, end: 28 })
  assert.deepEqual(computeScrollWindow(50, 50, 8), { start: 42, end: 50 })
})

test('clampTransform and panTransform allow full edge-to-edge panning when content overflows container at 1x or zoomed', () => {
  const phoneViewport = { width: 390, height: 800 }
  const doubleSpread = { width: 1190, height: 800 }
  // Even at 1x (fit-height double spread), pan reaches ±400px instead of being locked to 0
  assert.deepEqual(panTransform({ scale: 1, offsetX: 0, offsetY: 0 }, 600, 120, phoneViewport, doubleSpread), {
    scale: 1,
    offsetX: 400,
    offsetY: 0,
  })
  // At 1.5x, rendered width = 1785 -> maxX = (1785 - 390) / 2 = 697.5
  assert.deepEqual(clampTransform({ scale: 1.5, offsetX: -900, offsetY: 0 }, phoneViewport, doubleSpread), {
    scale: 1.5,
    offsetX: -697.5,
    offsetY: 0,
  })
})

test('useReaderTransform center double-tap zooms without HUD flash, click-zone keeps 0ms flip, and 2->1 finger pinch continues panning', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] })
  t.mock.timers.setTime(1_000)

  const origWindow = Object.getOwnPropertyDescriptor(globalThis, 'window')
  const origElement = Object.getOwnPropertyDescriptor(globalThis, 'Element')
  const origHTMLElement = Object.getOwnPropertyDescriptor(globalThis, 'HTMLElement')

  class MockElement {
    zone = false
    closest(selector: string) {
      return selector === '.click-zone' && this.zone ? this : null
    }
  }
  class MockHTMLElement extends MockElement {}

  Object.defineProperties(globalThis, {
    window: { value: { innerWidth: 400, innerHeight: 800 }, configurable: true },
    Element: { value: MockElement, configurable: true },
    HTMLElement: { value: MockHTMLElement, configurable: true },
  })
  t.after(() => {
    if (origWindow) Object.defineProperty(globalThis, 'window', origWindow)
    else Reflect.deleteProperty(globalThis, 'window')
    if (origElement) Object.defineProperty(globalThis, 'Element', origElement)
    else Reflect.deleteProperty(globalThis, 'Element')
    if (origHTMLElement) Object.defineProperty(globalThis, 'HTMLElement', origHTMLElement)
    else Reflect.deleteProperty(globalThis, 'HTMLElement')
  })

  const viewerEl = Object.assign(new MockHTMLElement(), {
    clientWidth: 400,
    clientHeight: 800,
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 400, height: 800 }),
    querySelector: () => ({ offsetWidth: 400, offsetHeight: 600 }),
  })

  let hudToggles = 0
  const currentPage = ref(1)
  const readingDirection = ref<ReadingDirection>('RightToLeft')
  const rt = useReaderTransform({
    viewerBody: ref(viewerEl as unknown as HTMLElement),
    currentPage,
    readingDirection,
    onPageAction() {},
    onToggleHud() {
      hudToggles++
    },
  })

  // 1. Rapid taps inside .click-zone never trigger zoom or set justSwiped
  const clickZoneTarget = Object.assign(new MockHTMLElement(), { zone: true })
  const edgeTouch = { clientX: 30, clientY: 400 } as Touch
  for (let i = 0; i < 3; i++) {
    rt.onTouchStart({ touches: [edgeTouch], target: clickZoneTarget, currentTarget: viewerEl } as unknown as TouchEvent)
    t.mock.timers.tick(40)
    rt.onTouchEnd({ touches: [], changedTouches: [edgeTouch], target: clickZoneTarget } as unknown as TouchEvent)
    assert.equal(rt.justSwiped.value, false)
    assert.equal(rt.zoom.value.scale, 1)
    t.mock.timers.tick(40)
  }

  // 2. Touch double-tap on center 60% zooms to 2x and back to 1x with zero HUD flashes
  const centerTarget = new MockHTMLElement()
  const centerTouch = { clientX: 240, clientY: 400 } as Touch
  rt.onTouchStart({ touches: [centerTouch], target: centerTarget, currentTarget: viewerEl } as unknown as TouchEvent)
  t.mock.timers.tick(50)
  rt.onTouchEnd({ touches: [], changedTouches: [centerTouch], target: centerTarget } as unknown as TouchEvent)
  rt.handleViewerBodyClick({ detail: 1 } as MouseEvent)
  t.mock.timers.tick(100)
  rt.onTouchStart({ touches: [centerTouch], target: centerTarget, currentTarget: viewerEl } as unknown as TouchEvent)
  t.mock.timers.tick(50)
  rt.onTouchEnd({ touches: [], changedTouches: [centerTouch], target: centerTarget } as unknown as TouchEvent)
  rt.handleViewerBodyClick({ detail: 1 } as MouseEvent)
  rt.onViewerDoubleClick({ clientX: 240, clientY: 400, currentTarget: viewerEl } as unknown as MouseEvent)
  t.mock.timers.tick(300)
  assert.equal(rt.zoom.value.scale, 2)
  assert.equal(hudToggles, 0)

  // Double-tap while zoomed resets to 1x without flashing HUD
  rt.onTouchStart({ touches: [centerTouch], target: centerTarget, currentTarget: viewerEl } as unknown as TouchEvent)
  t.mock.timers.tick(40)
  rt.onTouchEnd({ touches: [], changedTouches: [centerTouch], target: centerTarget } as unknown as TouchEvent)
  rt.handleViewerBodyClick({ detail: 1 } as MouseEvent)
  t.mock.timers.tick(90)
  rt.onTouchStart({ touches: [centerTouch], target: centerTarget, currentTarget: viewerEl } as unknown as TouchEvent)
  t.mock.timers.tick(40)
  rt.onTouchEnd({ touches: [], changedTouches: [centerTouch], target: centerTarget } as unknown as TouchEvent)
  rt.handleViewerBodyClick({ detail: 1 } as MouseEvent)
  rt.onViewerDoubleClick({ clientX: 240, clientY: 400, currentTarget: viewerEl } as unknown as MouseEvent)
  t.mock.timers.tick(300)
  assert.equal(rt.zoom.value.scale, 1)
  assert.equal(hudToggles, 0)

  // 3. 2-finger pinch -> lift 1 finger -> seamlessly pan with remaining finger -> slow lift suppresses HUD toggle
  rt.onTouchStart({
    touches: [
      { clientX: 150, clientY: 400 },
      { clientX: 250, clientY: 400 },
    ],
    target: centerTarget,
    currentTarget: viewerEl,
  } as unknown as TouchEvent)
  rt.onTouchMove({
    touches: [
      { clientX: 100, clientY: 400 },
      { clientX: 300, clientY: 400 },
    ],
    preventDefault() {},
  } as unknown as TouchEvent)
  assert.equal(rt.zoom.value.scale, 2)

  rt.onTouchEnd({
    touches: [{ clientX: 100, clientY: 400 }],
    changedTouches: [{ clientX: 300, clientY: 400 }],
  } as unknown as TouchEvent)
  rt.onTouchMove({
    touches: [{ clientX: 145, clientY: 425 }],
    preventDefault() {},
  } as unknown as TouchEvent)
  assert.equal(rt.zoom.value.offsetX, 45)
  assert.equal(rt.zoom.value.offsetY, 25)

  // Lift remaining finger 600ms later; synthesized click must not toggle HUD
  t.mock.timers.tick(600)
  rt.onTouchEnd({
    touches: [],
    changedTouches: [{ clientX: 145, clientY: 425 }],
  } as unknown as TouchEvent)
  rt.handleViewerBodyClick({ detail: 1 } as MouseEvent)
  t.mock.timers.tick(300)
  assert.equal(hudToggles, 0)

  // 4. Clean single tap on center toggles HUD once
  t.mock.timers.tick(500)
  rt.resetZoom()
  rt.onTouchStart({ touches: [centerTouch], target: centerTarget, currentTarget: viewerEl } as unknown as TouchEvent)
  t.mock.timers.tick(50)
  rt.onTouchEnd({ touches: [], changedTouches: [centerTouch], target: centerTarget } as unknown as TouchEvent)
  rt.handleViewerBodyClick({ detail: 1 } as MouseEvent)
  t.mock.timers.tick(220)
  assert.equal(hudToggles, 1)
})
