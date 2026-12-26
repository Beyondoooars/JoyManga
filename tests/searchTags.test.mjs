import { test } from 'node:test'
import assert from 'node:assert/strict'
import { searchContentTags } from '../src/utils/searchTags.ts'

function labels(source) {
  return searchContentTags(source).map(({ label }) => label)
}

test('uses supplied category labels and explicit color markers in titles', () => {
  assert.deepEqual(
    labels({
      name: '【漢化／全綵】山间旅行',
      category: { id: 'adventure', title: ' 冒险 ' },
      categorySub: { id: 'fantasy', title: '奇幻' },
    }),
    ['全彩', '冒险', '奇幻'],
  )
  assert.deepEqual(labels({ name: '全彩 山间旅行', categorySub: { id: 'chinese', title: '汉化' } }), ['全彩'])
  assert.deepEqual(labels({ name: '全彩：山间旅行' }), ['全彩'])
  assert.deepEqual(labels({ name: 'Some Story Full Color' }), ['全彩'])
  assert.deepEqual(labels({ name: '山间旅行【Ｆｕｌｌ　Ｃｏｌｏｒ】', category: { title: '彩色版' } }), ['全彩'])
  assert.deepEqual(labels({ name: '山间旅行[彩页]' }), ['彩页'])
})

test('authors, punctuation, opaque IDs and arbitrary title brackets do not become content tags', () => {
  assert.deepEqual(
    labels({
      name: '【全彩工作室】【Full Color Studio】【小林】【奇幻】山间旅行',
      author: '全彩',
      category: { id: 'adventure', title: ' —。 ' },
      categorySub: { id: 'fantasy', title: null },
    }),
    [],
  )
})
