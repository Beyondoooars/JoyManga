export type LibraryTagColorId = 'pink' | 'blue' | 'slate'

export interface LibraryTagColorSpec {
  id: LibraryTagColorId
  label: string
  dot: string
  text: string
  bg: string
  border: string
}

export const LIBRARY_TAG_COLORS: readonly LibraryTagColorSpec[] = [
  {
    id: 'pink',
    label: '樱粉',
    dot: 'var(--jm-brand)',
    text: 'var(--jm-brand)',
    bg: 'var(--jm-brand-soft)',
    border: 'var(--jm-brand-border)',
  },
  {
    id: 'blue',
    label: '晴蓝',
    dot: 'var(--jm-accent)',
    text: 'var(--jm-accent)',
    bg: 'var(--jm-accent-soft)',
    border: 'var(--jm-accent-border)',
  },
  {
    id: 'slate',
    label: '岩灰',
    dot: 'var(--jm-text-3)',
    text: 'var(--jm-text-2)',
    bg: 'var(--jm-sunken)',
    border: 'var(--jm-line-strong)',
  },
] as const

const COLOR_MAP = new Map<string, LibraryTagColorSpec>(LIBRARY_TAG_COLORS.map((spec) => [spec.id, spec]))

export function getLibraryTagColor(color: string): LibraryTagColorSpec {
  // 旧标签保留原始值，显示时沿用当前界面的三种颜色。
  const display = color === 'teal' ? 'blue' : color === 'purple' ? 'slate' : color === 'amber' ? 'pink' : color
  return COLOR_MAP.get(display) ?? LIBRARY_TAG_COLORS[0]
}

export function libraryTagPillStyle(color: string): Record<string, string> {
  const spec = getLibraryTagColor(color)
  return {
    '--tag-dot': spec.dot,
    '--tag-text': spec.text,
    '--tag-bg': spec.bg,
    '--tag-border': spec.border,
  }
}
