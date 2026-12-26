import type { Comic, GetFavoriteResult } from '../bindings.ts'

export interface NewChapter {
  id: number
  title: string
}

interface FavoriteBook {
  title: string
  chapters: number[]
  pending: NewChapter[]
}

export interface FavoriteUpdateSnapshot {
  version: 1
  checkedAt: number
  books: Record<string, FavoriteBook>
}

export function favoriteUpdateKey(uid: string, folderId: number): string {
  return `joymanga_favorite_updates_v1:${encodeURIComponent(uid)}:${folderId}`
}

export function favoriteChapterKey(comicId: string | number, chapterId: number): string {
  return `${comicId}:${chapterId}`
}

function validId(id: unknown): id is number {
  return typeof id === 'number' && Number.isSafeInteger(id) && id > 0
}

export function readFavoriteUpdates(raw: string | null): FavoriteUpdateSnapshot | null {
  if (raw === null) return null
  const data = JSON.parse(raw) as FavoriteUpdateSnapshot
  const invalid = () => new Error('收藏夹新话记录损坏，请重新建立基准。')
  if (
    !data ||
    data.version !== 1 ||
    !Number.isFinite(data.checkedAt) ||
    !data.books ||
    typeof data.books !== 'object' ||
    Array.isArray(data.books)
  )
    throw invalid()
  for (const [key, book] of Object.entries(data.books)) {
    if (
      !validId(Number(key)) ||
      String(Number(key)) !== key ||
      !book ||
      typeof book.title !== 'string' ||
      !Array.isArray(book.chapters) ||
      !book.chapters.every(validId) ||
      !Array.isArray(book.pending)
    )
      throw invalid()
    const chapterIds = new Set(book.chapters)
    if (chapterIds.size !== book.chapters.length) throw invalid()
    const pendingIds = new Set<number>()
    for (const item of book.pending) {
      if (!item || !chapterIds.has(item.id) || typeof item.title !== 'string' || pendingIds.has(item.id))
        throw invalid()
      pendingIds.add(item.id)
    }
  }
  return data
}

type FavoritePage = Pick<GetFavoriteResult, 'total' | 'count' | 'list'>
type ChapterListing = Pick<Comic, 'id' | 'name' | 'chapterInfos'>

export async function checkFavoriteUpdates(
  previous: FavoriteUpdateSnapshot | null,
  loadPage: (page: number) => Promise<FavoritePage>,
  loadBook: (id: number) => Promise<ChapterListing>,
  assertCurrent: () => void,
  report: (checked: number, total: number) => void,
): Promise<FavoriteUpdateSnapshot> {
  const ids = new Set<number>()
  let total = 0
  let pages = 1
  for (let page = 1; page <= pages; page++) {
    assertCurrent()
    const result = await loadPage(page)
    assertCurrent()
    if (
      !Number.isSafeInteger(result.total) ||
      result.total < 0 ||
      !Number.isSafeInteger(result.count) ||
      result.count < 0 ||
      (result.total > 0 && !result.count)
    )
      throw new Error('收藏分页信息不完整，请稍后重试。')
    if (page === 1) {
      total = result.total
      pages = total ? Math.ceil(total / result.count) : 1
    }
    if (result.total !== total || (total && !result.list.length)) throw new Error('收藏夹内容发生变化，请重新检查。')
    for (const entry of result.list) {
      if (!validId(entry.id)) throw new Error('收藏夹包含无效作品编号。')
      ids.add(entry.id)
    }
  }
  if (ids.size !== total) throw new Error('未取得完整收藏夹，请重新检查。')

  const books: FavoriteUpdateSnapshot['books'] = {}
  let checked = 0
  report(checked, total)
  for (const id of ids) {
    assertCurrent()
    const comic = await loadBook(id)
    assertCurrent()
    if (comic.id !== id || !comic.chapterInfos.length) throw new Error(`未取得作品 ${id} 的完整章节。`)
    const old = previous?.books[String(id)]
    const known = new Set(old?.chapters)
    const pendingIds = new Set(old?.pending.map((chapter) => chapter.id))
    const chapters = new Set<number>()
    const pending: NewChapter[] = []
    for (const item of comic.chapterInfos) {
      if (!validId(item.chapterId) || chapters.has(item.chapterId))
        throw new Error(`《${comic.name}》章节编号无效或重复。`)
      chapters.add(item.chapterId)
      if (pendingIds.has(item.chapterId) || (old && !known.has(item.chapterId))) {
        pending.push({ id: item.chapterId, title: item.chapterTitle })
      }
    }
    // 目录暂时缩短后重新出现的旧话仍是已见章节。
    for (const chapterId of chapters) known.add(chapterId)
    books[String(id)] = { title: comic.name, chapters: [...known], pending }
    report(++checked, total)
  }
  return { version: 1, checkedAt: Date.now(), books }
}
