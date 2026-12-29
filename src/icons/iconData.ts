// JoyManga 图标数据。图形来自 IconMCP（https://iconmcp.com，MIT License，Copyright (c) 2026 UI8），
// 取自其公开接口的描边款与双色款，viewBox 统一为 0 0 16 16，颜色跟随文字色。
// 双色款的填充色已从库里的固定蓝改为 currentColor。
// 新增图标：把 IconMCP 返回的 <svg> 内部图形按同样的结构加进来即可（分组上的属性会下传给其中的图形）。

export interface IconShape {
  tag: 'path' | 'circle' | 'rect' | 'line'
  attrs: Readonly<Record<string, string>>
}

export interface IconDef {
  /** 描边图形 */
  shapes: readonly IconShape[]
  /** 双色款垫在描边下面的填充图形（22% 不透明度） */
  tint?: readonly IconShape[]
  /** 填充图形是否覆盖整个图标；只有覆盖时才能用实心 */
  solid?: boolean
  /** 带内部镂空或多部件图标的专用实心图形（优先于 solid + tint） */
  solidShapes?: readonly IconShape[]
}

const defs = {
  'alert-circle': {
    shapes: [
      { tag: 'circle', attrs: { cx: '8', cy: '8', r: '6' } },
      { tag: 'line', attrs: { x1: '8', y1: '5.25', x2: '8', y2: '8.75' } },
      { tag: 'circle', attrs: { cx: '8', cy: '11.15', r: '0.55', fill: 'currentColor', stroke: 'none' } },
    ],
    tint: [
      {
        tag: 'circle',
        attrs: { cx: '8', cy: '8', r: '6', fill: 'currentColor', 'fill-opacity': '0.22', stroke: 'none' },
      },
    ],
    solid: false,
  },
  archive: {
    shapes: [
      { tag: 'rect', attrs: { x: '1.75', y: '2.75', width: '12.5', height: '3.5', rx: '1' } },
      {
        tag: 'path',
        attrs: {
          d: 'M2.75 6.25 L2.75 11.25 C2.75 12.355 3.645 13.25 4.75 13.25 L11.25 13.25 C12.355 13.25 13.25 12.355 13.25 11.25 L13.25 6.25',
        },
      },
      { tag: 'line', attrs: { x1: '6.5', y1: '9', x2: '9.5', y2: '9' } },
    ],
    tint: [
      {
        tag: 'rect',
        attrs: {
          x: '1.75',
          y: '2.75',
          width: '12.5',
          height: '3.5',
          rx: '1',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
      {
        tag: 'path',
        attrs: {
          d: 'M2.75 6.25 L2.75 11.25 C2.75 12.355 3.645 13.25 4.75 13.25 L11.25 13.25 C12.355 13.25 13.25 12.355 13.25 11.25 L13.25 6.25',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  'arrow-left': {
    shapes: [
      { tag: 'line', attrs: { transform: 'rotate(180 8 8)', x1: '2.75', y1: '8', x2: '13.25', y2: '8' } },
      { tag: 'path', attrs: { transform: 'rotate(180 8 8)', d: 'M8.5 3.25 L13.25 8 L8.5 12.75' } },
    ],
  },
  'arrow-right': {
    shapes: [
      { tag: 'line', attrs: { x1: '2.75', y1: '8', x2: '13.25', y2: '8' } },
      { tag: 'path', attrs: { d: 'M8.5 3.25 L13.25 8 L8.5 12.75' } },
    ],
  },
  'book-open': {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M8 4 C6.5 3 4.5 2.75 2 2.75 V12.25 C4.5 12.25 6.5 12.5 8 13.5 C9.5 12.5 11.5 12.25 14 12.25 V2.75 C11.5 2.75 9.5 3 8 4 Z',
        },
      },
      { tag: 'line', attrs: { x1: '8', y1: '4', x2: '8', y2: '13.5' } },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M8 4 C6.5 3 4.5 2.75 2 2.75 V12.25 C4.5 12.25 6.5 12.5 8 13.5 C9.5 12.5 11.5 12.25 14 12.25 V2.75 C11.5 2.75 9.5 3 8 4 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  'book-open-text': {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M8 4 C6.5 3 4.5 2.75 2 2.75 V12.25 C4.5 12.25 6.5 12.5 8 13.5 C9.5 12.5 11.5 12.25 14 12.25 V2.75 C11.5 2.75 9.5 3 8 4 Z',
        },
      },
      { tag: 'line', attrs: { x1: '4.25', y1: '6.5', x2: '6.5', y2: '6.5' } },
      { tag: 'line', attrs: { x1: '4.25', y1: '9.5', x2: '6.5', y2: '9.5' } },
      { tag: 'line', attrs: { x1: '9.5', y1: '6.5', x2: '11.75', y2: '6.5' } },
      { tag: 'line', attrs: { x1: '9.5', y1: '9.5', x2: '11.75', y2: '9.5' } },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M8 4 C6.5 3 4.5 2.75 2 2.75 V12.25 C4.5 12.25 6.5 12.5 8 13.5 C9.5 12.5 11.5 12.25 14 12.25 V2.75 C11.5 2.75 9.5 3 8 4 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  bookmark: {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M5.75 2.25 L10.25 2.25 C11.355 2.25 12.25 3.145 12.25 4.25 L12.25 13.75 L8 10.5 L3.75 13.75 L3.75 4.25 C3.75 3.145 4.645 2.25 5.75 2.25 Z',
        },
      },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M5.75 2.25 L10.25 2.25 C11.355 2.25 12.25 3.145 12.25 4.25 L12.25 13.75 L8 10.5 L3.75 13.75 L3.75 4.25 C3.75 3.145 4.645 2.25 5.75 2.25 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: true,
  },
  books: {
    shapes: [
      { tag: 'line', attrs: { x1: '2.75', y1: '2.25', x2: '2.75', y2: '13.75' } },
      { tag: 'line', attrs: { x1: '5.75', y1: '2.25', x2: '5.75', y2: '13.75' } },
      {
        tag: 'path',
        attrs: {
          d: 'M8.769 3.276 L10.233 2.849 C10.657 2.725 11.1 2.968 11.225 3.392 L13.775 12.106 C13.899 12.531 13.656 12.975 13.231 13.099 L11.767 13.526 C11.343 13.65 10.9 13.407 10.775 12.983 L8.225 4.269 C8.101 3.844 8.344 3.4 8.769 3.276 Z',
        },
      },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M8.769 3.276 L10.233 2.849 C10.657 2.725 11.1 2.968 11.225 3.392 L13.775 12.106 C13.899 12.531 13.656 12.975 13.231 13.099 L11.767 13.526 C11.343 13.65 10.9 13.407 10.775 12.983 L8.225 4.269 C8.101 3.844 8.344 3.4 8.769 3.276 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: true,
    solidShapes: [
      {
        tag: 'rect',
        attrs: {
          x: '1.85',
          y: '2.25',
          width: '2.15',
          height: '11.5',
          rx: '0.85',
          fill: 'currentColor',
          stroke: 'none',
        },
      },
      {
        tag: 'rect',
        attrs: {
          x: '5.05',
          y: '2.25',
          width: '2.15',
          height: '11.5',
          rx: '0.85',
          fill: 'currentColor',
          stroke: 'none',
        },
      },
      {
        tag: 'path',
        attrs: {
          d: 'M8.769 3.276 L10.233 2.849 C10.657 2.725 11.1 2.968 11.225 3.392 L13.775 12.106 C13.899 12.531 13.656 12.975 13.231 13.099 L11.767 13.526 C11.343 13.65 10.9 13.407 10.775 12.983 L8.225 4.269 C8.101 3.844 8.344 3.4 8.769 3.276 Z',
          fill: 'currentColor',
          stroke: 'none',
        },
      },
    ],
  },
  check: {
    shapes: [{ tag: 'path', attrs: { d: 'M2.75 8.5 L6.25 12 L13.25 4.5' } }],
  },
  checks: {
    shapes: [
      { tag: 'rect', attrs: { x: '1.75', y: '2.25', width: '12.5', height: '4.5', rx: '1' } },
      { tag: 'path', attrs: { d: 'M9.75 3.875 L11 5.125 L12.25 3.875' } },
      { tag: 'path', attrs: { d: 'M2.5 9.5 L3.25 10.125 L4.75 8.875' } },
      { tag: 'line', attrs: { x1: '7', y1: '9.5', x2: '13.75', y2: '9.5' } },
      { tag: 'path', attrs: { d: 'M2.5 13 L3.25 13.625 L4.75 12.375' } },
      { tag: 'line', attrs: { x1: '7', y1: '13', x2: '13.75', y2: '13' } },
    ],
    tint: [
      {
        tag: 'rect',
        attrs: {
          x: '1.75',
          y: '2.25',
          width: '12.5',
          height: '4.5',
          rx: '1',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  'chevron-down': {
    shapes: [{ tag: 'path', attrs: { transform: 'rotate(90 8 8)', d: 'M5.875 3.75 L10.125 8 L5.875 12.25' } }],
  },
  'chevron-left': {
    shapes: [{ tag: 'path', attrs: { transform: 'rotate(180 8 8)', d: 'M5.875 3.75 L10.125 8 L5.875 12.25' } }],
  },
  'chevron-right': {
    shapes: [{ tag: 'path', attrs: { d: 'M5.875 3.75 L10.125 8 L5.875 12.25' } }],
  },
  'circle-check': {
    shapes: [
      { tag: 'circle', attrs: { cx: '8', cy: '8', r: '6' } },
      { tag: 'path', attrs: { d: 'M5.25 8.25 L7.25 10.25 L10.75 6.25' } },
    ],
    tint: [
      {
        tag: 'circle',
        attrs: { cx: '8', cy: '8', r: '6', fill: 'currentColor', 'fill-opacity': '0.22', stroke: 'none' },
      },
    ],
    solid: false,
  },
  clock: {
    shapes: [
      { tag: 'circle', attrs: { cx: '8', cy: '8', r: '6' } },
      { tag: 'path', attrs: { d: 'M8 4.75 L8 8 L10.5 9.5' } },
    ],
    tint: [
      {
        tag: 'circle',
        attrs: { cx: '8', cy: '8', r: '6', fill: 'currentColor', 'fill-opacity': '0.22', stroke: 'none' },
      },
    ],
    solid: false,
  },
  close: {
    shapes: [
      { tag: 'line', attrs: { x1: '3.75', y1: '3.75', x2: '12.25', y2: '12.25' } },
      { tag: 'line', attrs: { x1: '12.25', y1: '3.75', x2: '3.75', y2: '12.25' } },
    ],
  },
  'cloud-download': {
    shapes: [
      {
        tag: 'path',
        attrs: { d: 'M6.5 10 L4.75 10 A2.753 2.753 0 0 1 4.5 4.5 A3.5 3.5 0 0 1 11 4 A3 3 0 0 1 11 10 L9.5 10' },
      },
      { tag: 'path', attrs: { d: 'M8 6.5 V14 M5.75 11.75 L8 14 L10.25 11.75' } },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M4.75 10 L4.211 9.972 L3.688 9.839 L3.201 9.606 L2.769 9.283 L2.408 8.882 L2.132 8.418 L1.952 7.909 L1.875 7.375 L1.903 6.836 L2.036 6.313 L2.269 5.826 L2.592 5.394 L2.993 5.033 L3.457 4.757 L3.966 4.577 L4.5 4.5 L4.744 3.904 L5.093 3.362 L5.535 2.894 L6.056 2.515 L6.637 2.237 L7.259 2.071 L7.902 2.021 L8.542 2.091 L9.159 2.276 L9.731 2.571 L10.24 2.966 L10.668 3.448 L11 4 L11.585 4.058 L12.148 4.228 L12.667 4.506 L13.121 4.879 L13.494 5.333 L13.772 5.852 L13.942 6.415 L14 7 L13.942 7.585 L13.772 8.148 L13.494 8.667 L13.121 9.121 L12.667 9.494 L12.148 9.772 L11.585 9.942 L11 10 L9.083 10 L9.083 6.5 L9.025 6.148 L8.855 5.835 L8.593 5.593 L8.266 5.45 L7.911 5.42 L7.565 5.508 L7.266 5.703 L7.047 5.984 L6.931 6.322 L6.917 6.5 L6.917 10 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
          'fill-rule': 'evenodd',
        },
      },
    ],
    solid: false,
  },
  coin: {
    shapes: [
      { tag: 'circle', attrs: { cx: '6', cy: '6', r: '4.25' } },
      { tag: 'circle', attrs: { cx: '6', cy: '6', r: '1.75' } },
      { tag: 'path', attrs: { d: 'M12.15 6.3 A4.25 4.25 0 1 1 6.3 12.15' } },
    ],
    tint: [
      {
        tag: 'circle',
        attrs: { cx: '6', cy: '6', r: '4.25', fill: 'currentColor', 'fill-opacity': '0.22', stroke: 'none' },
      },
    ],
    solid: false,
  },
  compass: {
    shapes: [
      { tag: 'circle', attrs: { cx: '8', cy: '8', r: '6' } },
      {
        tag: 'path',
        attrs: {
          d: 'M10.106 6.419 L9.063 8.853 C9.023 8.947 8.947 9.023 8.853 9.063 L6.419 10.106 C6.087 10.248 5.752 9.913 5.894 9.581 L6.937 7.147 C6.977 7.053 7.053 6.977 7.147 6.937 L9.581 5.894 C9.913 5.752 10.248 6.087 10.106 6.419 Z',
        },
      },
    ],
    tint: [
      {
        tag: 'circle',
        attrs: { cx: '8', cy: '8', r: '6', fill: 'currentColor', 'fill-opacity': '0.22', stroke: 'none' },
      },
    ],
    solid: true,
    solidShapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M8 2 A6 6 0 1 0 8 14 A6 6 0 1 0 8 2 Z M10.25 6.32 L9.12 8.95 C9.06 9.08 8.95 9.19 8.82 9.25 L6.19 10.38 C5.8 10.55 5.42 10.17 5.59 9.78 L6.72 7.15 C6.78 7.02 6.89 6.91 7.02 6.85 L9.65 5.72 C10.04 5.55 10.42 5.93 10.25 6.32 Z',
          fill: 'currentColor',
          'fill-rule': 'evenodd',
          stroke: 'none',
        },
      },
    ],
  },
  copy: {
    shapes: [
      { tag: 'rect', attrs: { x: '5.25', y: '5.25', width: '8.5', height: '8.5', rx: '2' } },
      {
        tag: 'path',
        attrs: {
          d: 'M3.5 10.75 L2.875 10.75 C2.53 10.75 2.25 10.47 2.25 10.125 L2.25 4.25 C2.25 3.145 3.145 2.25 4.25 2.25 L10.125 2.25 C10.47 2.25 10.75 2.53 10.75 2.875 L10.75 3.5',
        },
      },
    ],
    tint: [
      {
        tag: 'rect',
        attrs: {
          x: '5.25',
          y: '5.25',
          width: '8.5',
          height: '8.5',
          rx: '2',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  database: {
    shapes: [
      {
        tag: 'path',
        attrs: { d: 'M2.5 4 C2.5 2.9 5 2 8 2 C11 2 13.5 2.9 13.5 4 V12 C13.5 13.1 11 14 8 14 C5 14 2.5 13.1 2.5 12 Z' },
      },
      { tag: 'path', attrs: { d: 'M2.5 4 C2.5 5.1 5 6 8 6 C11 6 13.5 5.1 13.5 4' } },
      { tag: 'path', attrs: { d: 'M2.5 8 C2.5 9.1 5 10 8 10 C11 10 13.5 9.1 13.5 8' } },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M2.5 4 C2.5 2.9 5 2 8 2 C11 2 13.5 2.9 13.5 4 V12 C13.5 13.1 11 14 8 14 C5 14 2.5 13.1 2.5 12 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  download: {
    shapes: [
      { tag: 'line', attrs: { x1: '8', y1: '2.25', x2: '8', y2: '9.25' } },
      { tag: 'path', attrs: { d: 'M4.75 6 L8 9.25 L11.25 6' } },
      {
        tag: 'path',
        attrs: {
          d: 'M2.5 10.5 L2.5 12 C2.5 12.828 3.172 13.5 4 13.5 L12 13.5 C12.828 13.5 13.5 12.828 13.5 12 L13.5 10.5',
        },
      },
    ],
  },
  edit: {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M10.957 3.457 L12.543 5.043 C12.933 5.433 12.933 6.067 12.543 6.457 L5.793 13.207 C5.605 13.395 5.351 13.5 5.086 13.5 L2.5 13.5 L2.5 10.914 C2.5 10.649 2.605 10.395 2.793 10.207 L9.543 3.457 C9.933 3.067 10.567 3.067 10.957 3.457 Z',
        },
      },
      { tag: 'line', attrs: { x1: '8.75', y1: '4.25', x2: '11.75', y2: '7.25' } },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M10.957 3.457 L12.543 5.043 C12.933 5.433 12.933 6.067 12.543 6.457 L5.793 13.207 C5.605 13.395 5.351 13.5 5.086 13.5 L2.5 13.5 L2.5 10.914 C2.5 10.649 2.605 10.395 2.793 10.207 L9.543 3.457 C9.933 3.067 10.567 3.067 10.957 3.457 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  filter: {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M4.346 3 L11.654 3 C12.495 3 12.96 3.975 12.431 4.629 L9.723 7.975 C9.579 8.153 9.5 8.375 9.5 8.604 L9.5 11.382 C9.5 12.125 8.718 12.609 8.053 12.276 L7.053 11.776 C6.714 11.607 6.5 11.261 6.5 10.882 L6.5 8.604 C6.5 8.375 6.421 8.153 6.277 7.975 L3.569 4.629 C3.04 3.975 3.505 3 4.346 3 Z',
        },
      },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M4.346 3 L11.654 3 C12.495 3 12.96 3.975 12.431 4.629 L9.723 7.975 C9.579 8.153 9.5 8.375 9.5 8.604 L9.5 11.382 C9.5 12.125 8.718 12.609 8.053 12.276 L7.053 11.776 C6.714 11.607 6.5 11.261 6.5 10.882 L6.5 8.604 C6.5 8.375 6.421 8.153 6.277 7.975 L3.569 4.629 C3.04 3.975 3.505 3 4.346 3 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: true,
  },
  folder: {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M4.25 3.25 L5.33 3.25 C5.914 3.25 6.469 3.505 6.849 3.948 L7.151 4.302 C7.531 4.745 8.086 5 8.67 5 L11.75 5 C12.855 5 13.75 5.895 13.75 7 L13.75 10.75 C13.75 11.855 12.855 12.75 11.75 12.75 L4.25 12.75 C3.145 12.75 2.25 11.855 2.25 10.75 L2.25 5.25 C2.25 4.145 3.145 3.25 4.25 3.25 Z',
        },
      },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M4.25 3.25 L5.33 3.25 C5.914 3.25 6.469 3.505 6.849 3.948 L7.151 4.302 C7.531 4.745 8.086 5 8.67 5 L11.75 5 C12.855 5 13.75 5.895 13.75 7 L13.75 10.75 C13.75 11.855 12.855 12.75 11.75 12.75 L4.25 12.75 C3.145 12.75 2.25 11.855 2.25 10.75 L2.25 5.25 C2.25 4.145 3.145 3.25 4.25 3.25 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: true,
  },
  'folder-open': {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M1.609 13.188 L2.129 5.121 C2.197 4.069 3.071 3.25 4.125 3.25 L5.33 3.25 C5.914 3.25 6.469 3.505 6.849 3.948 L7.151 4.302 C7.531 4.745 8.086 5 8.67 5 L11.25 5 C11.802 5 12.25 5.448 12.25 6 L12.25 7',
        },
      },
      {
        tag: 'path',
        attrs: {
          d: 'M5.183 7 L12.785 7 C13.489 7 13.973 7.709 13.716 8.364 L12.249 12.114 C12.099 12.498 11.729 12.75 11.317 12.75 L3.715 12.75 C3.011 12.75 2.527 12.041 2.784 11.386 L4.251 7.636 C4.401 7.252 4.771 7 5.183 7 Z',
        },
      },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M5.183 7 L12.785 7 C13.489 7 13.973 7.709 13.716 8.364 L12.249 12.114 C12.099 12.498 11.729 12.75 11.317 12.75 L3.715 12.75 C3.011 12.75 2.527 12.041 2.784 11.386 L4.251 7.636 C4.401 7.252 4.771 7 5.183 7 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  'folder-plus': {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M7.5 12.75 L4.25 12.75 C3.145 12.75 2.25 11.855 2.25 10.75 L2.25 5.25 C2.25 4.145 3.145 3.25 4.25 3.25 L5.33 3.25 C5.914 3.25 6.469 3.505 6.849 3.948 L7.151 4.302 C7.531 4.745 8.086 5 8.67 5 L12.5 5 C13.19 5 13.75 5.56 13.75 6.25 L13.75 7.5',
        },
      },
      { tag: 'line', attrs: { x1: '11.75', y1: '9.75', x2: '11.75', y2: '13.75' } },
      { tag: 'line', attrs: { x1: '9.75', y1: '11.75', x2: '13.75', y2: '11.75' } },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M7.5 12.75 L4.25 12.75 C3.145 12.75 2.25 11.855 2.25 10.75 L2.25 5.25 C2.25 4.145 3.145 3.25 4.25 3.25 L5.33 3.25 C5.914 3.25 6.469 3.505 6.849 3.948 L7.151 4.302 C7.531 4.745 8.086 5 8.67 5 L12.5 5 C13.19 5 13.75 5.56 13.75 6.25 L13.75 7.5',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  gift: {
    shapes: [
      { tag: 'rect', attrs: { x: '2.75', y: '7.5', width: '10.5', height: '6.25', rx: '2' } },
      { tag: 'rect', attrs: { x: '2', y: '4.75', width: '12', height: '2.75', rx: '1' } },
      { tag: 'line', attrs: { x1: '8', y1: '4.75', x2: '8', y2: '13.75' } },
      {
        tag: 'path',
        attrs: {
          d: 'M8 4.75 C7 2 4.25 1.75 4.25 3.5 C4.25 4.5 5.75 4.75 8 4.75 C10.25 4.75 11.75 4.5 11.75 3.5 C11.75 1.75 9 2 8 4.75',
        },
      },
    ],
    tint: [
      {
        tag: 'rect',
        attrs: {
          x: '2.75',
          y: '7.5',
          width: '10.5',
          height: '6.25',
          rx: '2',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
      {
        tag: 'rect',
        attrs: {
          x: '2',
          y: '4.75',
          width: '12',
          height: '2.75',
          rx: '1',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  heart: {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M8 13.25 C5.5 11.75 2 9.25 2 5.75 C2 3.9 3.4 2.5 5.15 2.5 C6.45 2.5 7.45 3.25 8 4.35 C8.55 3.25 9.55 2.5 10.85 2.5 C12.6 2.5 14 3.9 14 5.75 C14 9.25 10.5 11.75 8 13.25 Z',
        },
      },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M8 13.25 C5.5 11.75 2 9.25 2 5.75 C2 3.9 3.4 2.5 5.15 2.5 C6.45 2.5 7.45 3.25 8 4.35 C8.55 3.25 9.55 2.5 10.85 2.5 C12.6 2.5 14 3.9 14 5.75 C14 9.25 10.5 11.75 8 13.25 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: true,
  },
  image: {
    shapes: [
      { tag: 'rect', attrs: { x: '2', y: '2.75', width: '12', height: '10.5', rx: '2' } },
      { tag: 'circle', attrs: { cx: '5.625', cy: '5.875', r: '1' } },
      { tag: 'path', attrs: { d: 'M2.25 12.25 L6 8.5 L9.25 11.75' } },
      { tag: 'path', attrs: { d: 'M8.25 10.75 L10.25 8.75 L13.75 12.25' } },
    ],
    tint: [
      {
        tag: 'rect',
        attrs: {
          x: '2',
          y: '2.75',
          width: '12',
          height: '10.5',
          rx: '2',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  'image-broken': {
    shapes: [
      { tag: 'path', attrs: { d: 'M1.5 3 H8 L6.5 7 L8.5 9.5 L7.5 13 H1.5 Z' } },
      { tag: 'path', attrs: { d: 'M11 3 H14.5 V13 H10.5 L11.5 9.5 L9.5 7 Z' } },
      { tag: 'path', attrs: { d: 'M3 11 L4.75 8.75 L6.25 10.5' } },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M1.5 3 H8 L6.5 7 L8.5 9.5 L7.5 13 H1.5 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
      {
        tag: 'path',
        attrs: {
          d: 'M11 3 H14.5 V13 H10.5 L11.5 9.5 L9.5 7 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  inbox: {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M2.31 8.334 L4.011 3.658 C4.154 3.263 4.53 3 4.95 3 L11.05 3 C11.47 3 11.846 3.263 11.989 3.658 L13.69 8.334 C13.73 8.444 13.75 8.56 13.75 8.676 L13.75 12 C13.75 12.552 13.302 13 12.75 13 L3.25 13 C2.698 13 2.25 12.552 2.25 12 L2.25 8.676 C2.25 8.56 2.27 8.444 2.31 8.334 Z',
        },
      },
      {
        tag: 'path',
        attrs: {
          d: 'M2.25 8.5 L5.152 8.5 C5.367 8.5 5.566 8.615 5.673 8.802 L6.327 9.948 C6.434 10.135 6.633 10.25 6.848 10.25 L9.152 10.25 C9.367 10.25 9.566 10.135 9.673 9.948 L10.327 8.802 C10.434 8.615 10.633 8.5 10.848 8.5 L13.75 8.5',
        },
      },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M2.31 8.334 L4.011 3.658 C4.154 3.263 4.53 3 4.95 3 L11.05 3 C11.47 3 11.846 3.263 11.989 3.658 L13.69 8.334 C13.73 8.444 13.75 8.56 13.75 8.676 L13.75 12 C13.75 12.552 13.302 13 12.75 13 L3.25 13 C2.698 13 2.25 12.552 2.25 12 L2.25 8.676 C2.25 8.56 2.27 8.444 2.31 8.334 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  key: {
    shapes: [
      { tag: 'circle', attrs: { cx: '5', cy: '11', r: '3' } },
      { tag: 'line', attrs: { x1: '7.12', y1: '8.88', x2: '13.5', y2: '2.5' } },
      { tag: 'line', attrs: { x1: '11.5', y1: '4.5', x2: '13.25', y2: '6.25' } },
      { tag: 'line', attrs: { x1: '9.25', y1: '6.75', x2: '10.75', y2: '8.25' } },
    ],
    tint: [
      {
        tag: 'circle',
        attrs: { cx: '5', cy: '11', r: '3', fill: 'currentColor', 'fill-opacity': '0.22', stroke: 'none' },
      },
    ],
    solid: false,
  },
  'layout-grid': {
    shapes: [
      { tag: 'rect', attrs: { x: '2.25', y: '2.25', width: '4.5', height: '4.5', rx: '1.1' } },
      { tag: 'rect', attrs: { x: '9.25', y: '2.25', width: '4.5', height: '4.5', rx: '1.1' } },
      { tag: 'rect', attrs: { x: '2.25', y: '9.25', width: '4.5', height: '4.5', rx: '1.1' } },
      { tag: 'rect', attrs: { x: '9.25', y: '9.25', width: '4.5', height: '4.5', rx: '1.1' } },
    ],
    tint: [
      {
        tag: 'rect',
        attrs: {
          x: '2.25',
          y: '2.25',
          width: '4.5',
          height: '4.5',
          rx: '1.1',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
      {
        tag: 'rect',
        attrs: {
          x: '9.25',
          y: '2.25',
          width: '4.5',
          height: '4.5',
          rx: '1.1',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
      {
        tag: 'rect',
        attrs: {
          x: '2.25',
          y: '9.25',
          width: '4.5',
          height: '4.5',
          rx: '1.1',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
      {
        tag: 'rect',
        attrs: {
          x: '9.25',
          y: '9.25',
          width: '4.5',
          height: '4.5',
          rx: '1.1',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: true,
  },
  list: {
    shapes: [
      { tag: 'circle', attrs: { cx: '2.75', cy: '3.75', r: '0.55', fill: 'currentColor', stroke: 'none' } },
      { tag: 'circle', attrs: { cx: '2.75', cy: '8', r: '0.55', fill: 'currentColor', stroke: 'none' } },
      { tag: 'circle', attrs: { cx: '2.75', cy: '12.25', r: '0.55', fill: 'currentColor', stroke: 'none' } },
      { tag: 'line', attrs: { x1: '6', y1: '3.75', x2: '13.25', y2: '3.75' } },
      { tag: 'line', attrs: { x1: '6', y1: '8', x2: '13.25', y2: '8' } },
      { tag: 'line', attrs: { x1: '6', y1: '12.25', x2: '13.25', y2: '12.25' } },
    ],
  },
  lock: {
    shapes: [
      { tag: 'path', attrs: { d: 'M5.25 7 V5 A2.75 2.75 0 0 1 10.75 5 V7' } },
      { tag: 'rect', attrs: { x: '3', y: '7', width: '10', height: '7', rx: '2' } },
      { tag: 'line', attrs: { x1: '8', y1: '9.75', x2: '8', y2: '11.25' } },
    ],
    tint: [
      {
        tag: 'rect',
        attrs: {
          x: '3',
          y: '7',
          width: '10',
          height: '7',
          rx: '2',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  'log-in': {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M9.75 2.25 L11.25 2.25 C12.078 2.25 12.75 2.922 12.75 3.75 L12.75 12.25 C12.75 13.078 12.078 13.75 11.25 13.75 L9.75 13.75',
        },
      },
      { tag: 'line', attrs: { x1: '2.5', y1: '8', x2: '9.25', y2: '8' } },
      { tag: 'path', attrs: { d: 'M6.25 5 L9.25 8 L6.25 11' } },
    ],
  },
  'log-out': {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M6.25 2.25 L4.75 2.25 C3.922 2.25 3.25 2.922 3.25 3.75 L3.25 12.25 C3.25 13.078 3.922 13.75 4.75 13.75 L6.25 13.75',
        },
      },
      { tag: 'line', attrs: { x1: '6.75', y1: '8', x2: '13.5', y2: '8' } },
      { tag: 'path', attrs: { d: 'M10.5 5 L13.5 8 L10.5 11' } },
    ],
  },
  maximize: {
    shapes: [
      { tag: 'path', attrs: { d: 'M2.25 6 L2.25 3.25 C2.25 2.698 2.698 2.25 3.25 2.25 L6 2.25' } },
      { tag: 'path', attrs: { d: 'M10 2.25 L12.75 2.25 C13.302 2.25 13.75 2.698 13.75 3.25 L13.75 6' } },
      { tag: 'path', attrs: { d: 'M13.75 10 L13.75 12.75 C13.75 13.302 13.302 13.75 12.75 13.75 L10 13.75' } },
      { tag: 'path', attrs: { d: 'M6 13.75 L3.25 13.75 C2.698 13.75 2.25 13.302 2.25 12.75 L2.25 10' } },
    ],
  },
  minimize: {
    shapes: [
      { tag: 'path', attrs: { d: 'M2.25 5.75 L4.75 5.75 C5.302 5.75 5.75 5.302 5.75 4.75 L5.75 2.25' } },
      { tag: 'path', attrs: { d: 'M13.75 5.75 L11.25 5.75 C10.698 5.75 10.25 5.302 10.25 4.75 L10.25 2.25' } },
      { tag: 'path', attrs: { d: 'M13.75 10.25 L11.25 10.25 C10.698 10.25 10.25 10.698 10.25 11.25 L10.25 13.75' } },
      { tag: 'path', attrs: { d: 'M2.25 10.25 L4.75 10.25 C5.302 10.25 5.75 10.698 5.75 11.25 L5.75 13.75' } },
    ],
  },
  more: {
    shapes: [
      {
        tag: 'circle',
        attrs: { cx: '3', cy: '8', r: '1.25', fill: 'currentColor', 'fill-rule': 'evenodd', stroke: 'none' },
      },
      {
        tag: 'circle',
        attrs: { cx: '8', cy: '8', r: '1.25', fill: 'currentColor', 'fill-rule': 'evenodd', stroke: 'none' },
      },
      {
        tag: 'circle',
        attrs: { cx: '13', cy: '8', r: '1.25', fill: 'currentColor', 'fill-rule': 'evenodd', stroke: 'none' },
      },
    ],
  },
  pause: {
    shapes: [
      { tag: 'rect', attrs: { x: '3.5', y: '2.75', width: '3', height: '10.5', rx: '0.8' } },
      { tag: 'rect', attrs: { x: '9.5', y: '2.75', width: '3', height: '10.5', rx: '0.8' } },
    ],
    tint: [
      {
        tag: 'rect',
        attrs: {
          x: '3.5',
          y: '2.75',
          width: '3',
          height: '10.5',
          rx: '0.8',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
      {
        tag: 'rect',
        attrs: {
          x: '9.5',
          y: '2.75',
          width: '3',
          height: '10.5',
          rx: '0.8',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: true,
  },
  play: {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M6.537 3.728 L11.924 7.156 C12.542 7.549 12.542 8.451 11.924 8.844 L6.537 12.272 C5.871 12.696 5 12.217 5 11.428 L5 4.572 C5 3.783 5.871 3.304 6.537 3.728 Z',
        },
      },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M6.537 3.728 L11.924 7.156 C12.542 7.549 12.542 8.451 11.924 8.844 L6.537 12.272 C5.871 12.696 5 12.217 5 11.428 L5 4.572 C5 3.783 5.871 3.304 6.537 3.728 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: true,
  },
  plus: {
    shapes: [
      { tag: 'line', attrs: { x1: '8', y1: '2.75', x2: '8', y2: '13.25' } },
      { tag: 'line', attrs: { x1: '2.75', y1: '8', x2: '13.25', y2: '8' } },
    ],
  },
  refresh: {
    shapes: [
      { tag: 'path', attrs: { d: 'M13.75 8 A5.75 5.75 0 1 1 8 2.25 C9.6 2.25 11.1 2.9 12.25 4 L13.75 5.5' } },
      { tag: 'path', attrs: { d: 'M13.75 2.25 L13.75 5.5 L10.5 5.5' } },
    ],
  },
  search: {
    shapes: [
      { tag: 'circle', attrs: { cx: '7.25', cy: '7.25', r: '4.75' } },
      { tag: 'line', attrs: { x1: '10.65', y1: '10.65', x2: '13.75', y2: '13.75' } },
    ],
    tint: [
      {
        tag: 'circle',
        attrs: { cx: '7.25', cy: '7.25', r: '4.75', fill: 'currentColor', 'fill-opacity': '0.22', stroke: 'none' },
      },
    ],
    solid: false,
  },
  settings: {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M6.663 3.269 L6.631 2.646 C6.611 2.246 6.93 1.91 7.33 1.91 L8.67 1.91 C9.07 1.91 9.389 2.246 9.369 2.646 L9.337 3.269 C9.324 3.532 9.459 3.779 9.686 3.911 L10.698 4.495 C10.926 4.626 11.208 4.619 11.428 4.476 L11.953 4.137 C12.289 3.92 12.739 4.028 12.939 4.375 L13.609 5.535 C13.809 5.882 13.678 6.326 13.322 6.508 L12.766 6.793 C12.532 6.912 12.385 7.153 12.385 7.416 L12.385 8.584 C12.385 8.847 12.532 9.088 12.766 9.207 L13.322 9.492 C13.678 9.674 13.809 10.118 13.609 10.465 L12.939 11.625 C12.739 11.972 12.289 12.08 11.953 11.863 L11.428 11.524 C11.208 11.381 10.926 11.374 10.698 11.505 L9.686 12.089 C9.459 12.221 9.324 12.468 9.337 12.731 L9.369 13.354 C9.389 13.754 9.07 14.09 8.67 14.09 L7.33 14.09 C6.93 14.09 6.611 13.754 6.631 13.354 L6.663 12.731 C6.676 12.468 6.541 12.221 6.314 12.089 L5.302 11.505 C5.074 11.374 4.792 11.381 4.572 11.524 L4.047 11.863 C3.711 12.08 3.261 11.972 3.061 11.625 L2.391 10.465 C2.191 10.118 2.322 9.674 2.678 9.492 L3.234 9.207 C3.468 9.088 3.615 8.847 3.615 8.584 L3.615 7.416 C3.615 7.153 3.468 6.912 3.234 6.793 L2.678 6.508 C2.322 6.326 2.191 5.882 2.391 5.535 L3.061 4.375 C3.261 4.028 3.711 3.92 4.047 4.137 L4.572 4.476 C4.792 4.619 5.074 4.626 5.302 4.495 L6.314 3.911 C6.541 3.779 6.676 3.532 6.663 3.269 Z',
        },
      },
      { tag: 'circle', attrs: { cx: '8', cy: '8', r: '2' } },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M6.663 3.269 L6.631 2.646 C6.611 2.246 6.93 1.91 7.33 1.91 L8.67 1.91 C9.07 1.91 9.389 2.246 9.369 2.646 L9.337 3.269 C9.324 3.532 9.459 3.779 9.686 3.911 L10.698 4.495 C10.926 4.626 11.208 4.619 11.428 4.476 L11.953 4.137 C12.289 3.92 12.739 4.028 12.939 4.375 L13.609 5.535 C13.809 5.882 13.678 6.326 13.322 6.508 L12.766 6.793 C12.532 6.912 12.385 7.153 12.385 7.416 L12.385 8.584 C12.385 8.847 12.532 9.088 12.766 9.207 L13.322 9.492 C13.678 9.674 13.809 10.118 13.609 10.465 L12.939 11.625 C12.739 11.972 12.289 12.08 11.953 11.863 L11.428 11.524 C11.208 11.381 10.926 11.374 10.698 11.505 L9.686 12.089 C9.459 12.221 9.324 12.468 9.337 12.731 L9.369 13.354 C9.389 13.754 9.07 14.09 8.67 14.09 L7.33 14.09 C6.93 14.09 6.611 13.754 6.631 13.354 L6.663 12.731 C6.676 12.468 6.541 12.221 6.314 12.089 L5.302 11.505 C5.074 11.374 4.792 11.381 4.572 11.524 L4.047 11.863 C3.711 12.08 3.261 11.972 3.061 11.625 L2.391 10.465 C2.191 10.118 2.322 9.674 2.678 9.492 L3.234 9.207 C3.468 9.088 3.615 8.847 3.615 8.584 L3.615 7.416 C3.615 7.153 3.468 6.912 3.234 6.793 L2.678 6.508 C2.322 6.326 2.191 5.882 2.391 5.535 L3.061 4.375 C3.261 4.028 3.711 3.92 4.047 4.137 L4.572 4.476 C4.792 4.619 5.074 4.626 5.302 4.495 L6.314 3.911 C6.541 3.779 6.676 3.532 6.663 3.269 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  'shield-check': {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M5 2.5 L11 2.5 A2 2 0 0 1 13 4.5 L13 6.525 C13 8.02 13 9.805 8 14 C3 9.805 3 8.02 3 6.525 L3 4.5 A2 2 0 0 1 5 2.5 Z',
        },
      },
      { tag: 'path', attrs: { d: 'M5.5 7.75 L7.25 9.5 L10.5 6.25' } },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M5 2.5 L11 2.5 A2 2 0 0 1 13 4.5 L13 6.525 C13 8.02 13 9.805 8 14 C3 9.805 3 8.02 3 6.525 L3 4.5 A2 2 0 0 1 5 2.5 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  sliders: {
    shapes: [
      { tag: 'line', attrs: { x1: '2.25', y1: '4.75', x2: '7.75', y2: '4.75' } },
      { tag: 'circle', attrs: { cx: '9.75', cy: '4.75', r: '2' } },
      { tag: 'line', attrs: { x1: '11.75', y1: '4.75', x2: '13.75', y2: '4.75' } },
      { tag: 'line', attrs: { x1: '2.25', y1: '11.25', x2: '4.25', y2: '11.25' } },
      { tag: 'circle', attrs: { cx: '6.25', cy: '11.25', r: '2' } },
      { tag: 'line', attrs: { x1: '8.25', y1: '11.25', x2: '13.75', y2: '11.25' } },
    ],
    tint: [
      {
        tag: 'circle',
        attrs: { cx: '9.75', cy: '4.75', r: '2', fill: 'currentColor', 'fill-opacity': '0.22', stroke: 'none' },
      },
      {
        tag: 'circle',
        attrs: { cx: '6.25', cy: '11.25', r: '2', fill: 'currentColor', 'fill-opacity': '0.22', stroke: 'none' },
      },
    ],
    solid: false,
  },
  sparkle: {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M8.465 2.929 L9.688 6.03 C9.739 6.159 9.841 6.261 9.97 6.312 L13.071 7.535 C13.493 7.701 13.493 8.299 13.071 8.465 L9.97 9.688 C9.841 9.739 9.739 9.841 9.688 9.97 L8.465 13.071 C8.299 13.493 7.701 13.493 7.535 13.071 L6.312 9.97 C6.261 9.841 6.159 9.739 6.03 9.688 L2.929 8.465 C2.507 8.299 2.507 7.701 2.929 7.535 L6.03 6.312 C6.159 6.261 6.261 6.159 6.312 6.03 L7.535 2.929 C7.701 2.507 8.299 2.507 8.465 2.929 Z',
        },
      },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M8.465 2.929 L9.688 6.03 C9.739 6.159 9.841 6.261 9.97 6.312 L13.071 7.535 C13.493 7.701 13.493 8.299 13.071 8.465 L9.97 9.688 C9.841 9.739 9.739 9.841 9.688 9.97 L8.465 13.071 C8.299 13.493 7.701 13.493 7.535 13.071 L6.312 9.97 C6.261 9.841 6.159 9.739 6.03 9.688 L2.929 8.465 C2.507 8.299 2.507 7.701 2.929 7.535 L6.03 6.312 C6.159 6.261 6.261 6.159 6.312 6.03 L7.535 2.929 C7.701 2.507 8.299 2.507 8.465 2.929 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: true,
  },
  sync: {
    shapes: [
      { tag: 'path', attrs: { d: 'M2.25 8 A5.75 5.75 0 0 1 8 2.25 C9.6 2.25 11.1 2.9 12.25 4 L13.75 5.5' } },
      { tag: 'path', attrs: { d: 'M13.75 2.25 L13.75 5.5 L10.5 5.5' } },
      { tag: 'path', attrs: { d: 'M13.75 8 A5.75 5.75 0 0 1 8 13.75 C6.4 13.75 4.9 13.1 3.75 12 L2.25 10.5' } },
      { tag: 'path', attrs: { d: 'M2.25 13.75 L2.25 10.5 L5.5 10.5' } },
    ],
  },
  tag: {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M4.25 2.25 L7.172 2.25 C7.702 2.25 8.211 2.461 8.586 2.836 L12.336 6.586 C13.117 7.367 13.117 8.633 12.336 9.414 L9.414 12.336 C8.633 13.117 7.367 13.117 6.586 12.336 L2.836 8.586 C2.461 8.211 2.25 7.702 2.25 7.172 L2.25 4.25 C2.25 3.145 3.145 2.25 4.25 2.25 Z',
        },
      },
      { tag: 'circle', attrs: { cx: '5.5', cy: '5.5', r: '0.825', fill: 'currentColor', stroke: 'none' } },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M4.25 2.25 L7.172 2.25 C7.702 2.25 8.211 2.461 8.586 2.836 L12.336 6.586 C13.117 7.367 13.117 8.633 12.336 9.414 L9.414 12.336 C8.633 13.117 7.367 13.117 6.586 12.336 L2.836 8.586 C2.461 8.211 2.25 7.702 2.25 7.172 L2.25 4.25 C2.25 3.145 3.145 2.25 4.25 2.25 Z',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: true,
  },
  trash: {
    shapes: [
      {
        tag: 'path',
        attrs: {
          d: 'M3.5 4.25 L4.105 11.907 C4.187 12.948 5.055 13.75 6.098 13.75 L9.902 13.75 C10.945 13.75 11.813 12.948 11.895 11.907 L12.5 4.25',
        },
      },
      { tag: 'line', attrs: { x1: '2.25', y1: '4.25', x2: '13.75', y2: '4.25' } },
      {
        tag: 'path',
        attrs: { d: 'M6 4.25 L6 3.25 C6 2.698 6.448 2.25 7 2.25 L9 2.25 C9.552 2.25 10 2.698 10 3.25 L10 4.25' },
      },
      { tag: 'line', attrs: { x1: '6.75', y1: '7', x2: '6.75', y2: '11' } },
      { tag: 'line', attrs: { x1: '9.25', y1: '7', x2: '9.25', y2: '11' } },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M3.5 4.25 L4.105 11.907 C4.187 12.948 5.055 13.75 6.098 13.75 L9.902 13.75 C10.945 13.75 11.813 12.948 11.895 11.907 L12.5 4.25',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  'trending-up': {
    shapes: [
      { tag: 'path', attrs: { d: 'M1.75 12 L6 7.75 L8.75 10.5 L14 5.25' } },
      { tag: 'path', attrs: { d: 'M10.25 5.25 L14 5.25 L14 9' } },
    ],
  },
  unlock: {
    shapes: [
      { tag: 'path', attrs: { d: 'M5.25 7 V5 A2.75 2.75 0 0 1 10.38 3.63' } },
      { tag: 'rect', attrs: { x: '3', y: '7', width: '10', height: '7', rx: '2' } },
      { tag: 'line', attrs: { x1: '8', y1: '9.75', x2: '8', y2: '11.25' } },
    ],
    tint: [
      {
        tag: 'rect',
        attrs: {
          x: '3',
          y: '7',
          width: '10',
          height: '7',
          rx: '2',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
  user: {
    shapes: [
      { tag: 'circle', attrs: { cx: '8', cy: '5', r: '2.75' } },
      { tag: 'path', attrs: { d: 'M2.75 13.75 C3.3 11.15 5.4 9.5 8 9.5 C10.6 9.5 12.7 11.15 13.25 13.75' } },
    ],
    tint: [
      {
        tag: 'circle',
        attrs: { cx: '8', cy: '5', r: '2.75', fill: 'currentColor', 'fill-opacity': '0.22', stroke: 'none' },
      },
      {
        tag: 'path',
        attrs: {
          d: 'M2.75 13.75 C3.3 11.15 5.4 9.5 8 9.5 C10.6 9.5 12.7 11.15 13.25 13.75',
          fill: 'currentColor',
          'fill-opacity': '0.22',
          stroke: 'none',
        },
      },
    ],
    solid: true,
  },
  wifi: {
    shapes: [
      { tag: 'path', attrs: { d: 'M2.05 5.75 A9 9 0 0 1 13.95 5.75' } },
      { tag: 'path', attrs: { d: 'M3.53 8.5 A6 6 0 0 1 12.47 8.5' } },
      { tag: 'path', attrs: { d: 'M5.56 10.75 A3 3 0 0 1 10.44 10.75' } },
      { tag: 'circle', attrs: { cx: '8', cy: '12.5', r: '0.55', fill: 'currentColor', stroke: 'none' } },
    ],
    tint: [
      {
        tag: 'path',
        attrs: {
          d: 'M2.05 5.75 A9 9 0 0 1 13.95 5.75 L8 12.5 Z',
          fill: 'currentColor',
          'fill-opacity': '0.18',
          stroke: 'none',
        },
      },
    ],
    solid: false,
  },
} as const satisfies Record<string, IconDef>

export type IconName = keyof typeof defs

export const ICONS: Record<IconName, IconDef> = defs
