import assert from 'node:assert/strict'
import test from 'node:test'
import {
  checkFavoriteUpdates,
  favoriteChapterKey,
  favoriteUpdateKey,
  readFavoriteUpdates,
} from '../src/utils/favoriteUpdates.ts'

const page = (ids, total = ids.length, count = 2) => ({ total, count, list: ids.map((id) => ({ id })) })
const book = (id, ids) => ({
  id,
  name: `书 ${id}`,
  chapterInfos: ids.map((chapterId) => ({ chapterId, chapterTitle: `话 ${chapterId}` })),
})
const check = (previous, pages, books, current = () => {}) =>
  checkFavoriteUpdates(
    previous,
    async (number) => pages[number - 1],
    async (id) => books[id],
    current,
    () => {},
  )

test('complete folder snapshots detect all new chapter IDs, including intermediate chapters', async () => {
  const pages = [page([5, 6], 3), page([7], 3)]
  const books = { 5: book(5, [51, 53]), 6: book(6, [61]), 7: book(7, [71]) }
  const baseline = await check(null, pages, books)
  assert.deepEqual(Object.keys(baseline.books), ['5', '6', '7'])
  assert.deepEqual(baseline.books[5].pending, [])
  const nextBooks = { ...books, 5: book(5, [51, 52, 53, 54]), 8: book(8, [81, 82]) }
  const nextPages = [page([5, 8], 3), page([7], 3)]
  const updated = await check(baseline, nextPages, nextBooks)
  assert.deepEqual(
    updated.books[5].pending.map((c) => c.id),
    [52, 54],
  )
  assert.deepEqual(updated.books[8].pending, [])
  assert.equal(updated.books[6], undefined)
  updated.books[5].pending.shift()
  const again = await check(readFavoriteUpdates(JSON.stringify(updated)), nextPages, nextBooks)
  assert.deepEqual(
    again.books[5].pending.map((c) => c.id),
    [54],
  )
})

test('incomplete pages, failed book details and changed accounts preserve the last successful baseline', async () => {
  const baseline = await check(null, [page([5])], { 5: book(5, [51]) })
  const original = JSON.stringify(baseline)
  await assert.rejects(check(baseline, [page([5, 6], 3), page([6], 3)], {}), /完整收藏夹/)
  await assert.rejects(check(baseline, [page([5])], { 5: book(9, [51]) }), /完整章节/)
  await assert.rejects(check(baseline, [page([5])], { 5: book(5, []) }), /完整章节/)
  let active = true
  await assert.rejects(
    checkFavoriteUpdates(
      baseline,
      async () => page([5]),
      async () => {
        active = false
        return book(5, [51, 52])
      },
      () => {
        if (!active) throw new Error('account changed')
      },
      () => {},
    ),
    /account changed/,
  )
  assert.equal(JSON.stringify(baseline), original)
  assert.notEqual(favoriteUpdateKey('1', 2), favoriteUpdateKey('2', 1))
  assert.notEqual(favoriteUpdateKey('1', 2), favoriteUpdateKey('1', 0))
  assert.throws(() => readFavoriteUpdates('{"version":1,"checkedAt":1,"books":{"1":{}}}'))
})

test('reappearing chapter IDs stay known and chapter selections identify their book', async () => {
  const pages = [page([5, 6])]
  const initial = { 5: book(5, [11, 12]), 6: book(6, [11, 19]) }
  const baseline = await check(null, pages, initial)
  const shorter = await check(baseline, pages, { ...initial, 5: book(5, [11]) })
  const restored = await check(shorter, pages, initial)
  assert.deepEqual(restored.books[5].pending, [])
  const selected = new Set([favoriteChapterKey(5, 11)])
  assert.equal(selected.has(favoriteChapterKey(6, 11)), false)
})
