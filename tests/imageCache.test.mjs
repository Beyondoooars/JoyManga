import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  extractAvatarRelativePath,
  imageUrlFor,
  onlineAvatarProxyUrlFor,
  onlineCoverProxyUrlFor,
} from '../src/utils/imageCache.ts'

test('路径整体按 UTF-8 百分号编码，只保留 URL 非保留字符', () => {
  // 分隔符也编码，避免路径里的 `..`、空格、中文被 URL 解析层改写
  assert.equal(
    imageUrlFor('/storage/emulated/0/JoyManga/a-b_c.jpg'),
    'http://jmimg.localhost/%2Fstorage%2Femulated%2F0%2FJoyManga%2Fa-b_c.jpg',
  )
  assert.equal(
    imageUrlFor('/storage/emulated/0/漫画 第1话/001.jpg'),
    'http://jmimg.localhost/%2Fstorage%2Femulated%2F0%2F%E6%BC%AB%E7%94%BB%20%E7%AC%AC1%E8%AF%9D%2F001.jpg',
  )
})

test('CBZ 的「归档路径|条目名」中的竖线被编码，避免被 URL 解析改写', () => {
  const url = imageUrlFor('/storage/a.cbz|第1话/001.jpg')
  assert.equal(url, 'http://jmimg.localhost/%2Fstorage%2Fa.cbz%7C%E7%AC%AC1%E8%AF%9D%2F001.jpg')
  assert.ok(!url.includes('|'))
})

test('重试令牌只以查询参数形式出现，便于换 URL 绕过缓存', () => {
  assert.equal(imageUrlFor('page-1'), 'http://jmimg.localhost/page-1')
  assert.equal(imageUrlFor('page-1', 2), 'http://jmimg.localhost/page-1?retry=2')
  assert.equal(onlineCoverProxyUrlFor(350234), 'http://jmimg.localhost/__online_cover__%2F350234')
  assert.equal(onlineCoverProxyUrlFor(350234, 3), 'http://jmimg.localhost/__online_cover__%2F350234?retry=3')
})

test('在线头像相对路径提取与 jmimg 代理地址构造防御越界路径', () => {
  assert.equal(
    extractAvatarRelativePath('https://cdn-msp2.jmapiproxy2.cc/media/users/12345_avatar.jpg?v=2'),
    '12345_avatar.jpg',
  )
  assert.equal(extractAvatarRelativePath('sub/user-99.webp'), 'sub/user-99.webp')
  assert.equal(extractAvatarRelativePath('nopic-Male.gif'), 'nopic-Male.gif')
  assert.equal(extractAvatarRelativePath('../secret.png'), null)
  assert.equal(extractAvatarRelativePath(''), null)
  assert.equal(extractAvatarRelativePath(undefined), null)
  assert.equal(
    onlineAvatarProxyUrlFor('sub/user-99.webp', 1),
    'http://jmimg.localhost/__online_avatar__%2Fsub%2Fuser-99.webp?retry=1',
  )
})
