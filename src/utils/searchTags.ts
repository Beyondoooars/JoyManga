import { normalizeForLanguage, type SearchLanguageSource } from './searchLanguage.ts'

export interface SearchContentTag {
  id: string
  label: string
}

const FULL_COLOR = { id: 'fullColor', label: '全彩' }
const FULL_COLOR_MARKER = /^(?:全彩(?:版)?|彩色版|(?:フル)?カラー|full[ -]?colou?r)$/
const TITLE_COLOR_SUFFIX = /[\s:](?:全彩(?:版)?|彩色版|フルカラー|full[ -]?colou?r)$/
const LANGUAGE_SUBCATEGORY_ID = /^(?:chinese|japanese|english|korean)$/
const LANGUAGE_SUBCATEGORY_TITLE = /^(?:汉化|中文|日语|日文|英文|英语|韩文|韩语)$/

/** 分类名来自搜索条目本身。标题只识别明确的色彩标记。 */
export function searchContentTags(source: SearchLanguageSource): SearchContentTag[] {
  const tags = new Map<string, SearchContentTag>()
  function addCategory(title: string | null | undefined) {
    const label = title?.trim()
    if (!label || !/\p{L}/u.test(label)) return
    const normalized = normalizeForLanguage(label)
    const tag = FULL_COLOR_MARKER.test(normalized) ? FULL_COLOR : { id: `category:${normalized}`, label }
    if (!tags.has(tag.id)) tags.set(tag.id, tag)
  }

  const name = normalizeForLanguage(source.name)
  if (FULL_COLOR_MARKER.test(name) || /^(?:全彩(?:版)?|彩色版)[\s:]/.test(name) || TITLE_COLOR_SUFFIX.test(name)) {
    tags.set(FULL_COLOR.id, FULL_COLOR)
  }
  for (const segment of name.matchAll(/\[([^\]]+)\]|\(([^)]+)\)/g)) {
    for (const token of (segment[1] ?? segment[2]).split(/[/|、,;+]/)) {
      const marker = token.trim()
      if (FULL_COLOR_MARKER.test(marker) || marker === '彩页') addCategory(marker)
    }
  }

  addCategory(source.category?.title)
  if (
    !LANGUAGE_SUBCATEGORY_ID.test(normalizeForLanguage(source.categorySub?.id)) &&
    !LANGUAGE_SUBCATEGORY_TITLE.test(normalizeForLanguage(source.categorySub?.title))
  ) {
    addCategory(source.categorySub?.title)
  }
  return [...tags.values()]
}
