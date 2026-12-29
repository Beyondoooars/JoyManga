export type LibraryTagColorId = 'pink' | 'blue' | 'teal' | 'amber' | 'purple' | 'slate'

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
    dot: '#fb7299',
    text: '#c93b6b',
    bg: '#fff0f4',
    border: 'rgba(251, 114, 153, 0.3)',
  },
  {
    id: 'blue',
    label: '晴蓝',
    dot: '#00aeec',
    text: '#0284b8',
    bg: '#eef9fe',
    border: 'rgba(0, 174, 236, 0.3)',
  },
  {
    id: 'teal',
    label: '青绿',
    dot: '#0d9488',
    text: '#0f766e',
    bg: '#edfbf8',
    border: 'rgba(13, 148, 136, 0.28)',
  },
  {
    id: 'amber',
    label: '琥珀',
    dot: '#d97706',
    text: '#b45309',
    bg: '#fef7ea',
    border: 'rgba(217, 119, 6, 0.28)',
  },
  {
    id: 'purple',
    label: '堇紫',
    dot: '#7c3aed',
    text: '#6d28d9',
    bg: '#f5f0ff',
    border: 'rgba(124, 58, 237, 0.28)',
  },
  {
    id: 'slate',
    label: '岩灰',
    dot: '#64748b',
    text: '#475569',
    bg: '#f1f4f8',
    border: 'rgba(100, 116, 139, 0.28)',
  },
] as const

const COLOR_MAP = new Map<string, LibraryTagColorSpec>(LIBRARY_TAG_COLORS.map((spec) => [spec.id, spec]))

export function getLibraryTagColor(color: string): LibraryTagColorSpec {
  return COLOR_MAP.get(color) ?? LIBRARY_TAG_COLORS[0]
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
