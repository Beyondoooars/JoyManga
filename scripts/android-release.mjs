import { execFileSync, spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { appendFileSync, readFileSync } from 'node:fs'
import { basename } from 'node:path'
import { androidVersionCode, nextVersion, updateVersion, versionParts } from './bump-version.mjs'

const PUBLISHER = 'Beyondoooars'
const PUBLISHER_ID = 101119019
const MAIN = 'refs/heads/main'
const TAG_PREFIX = 'refs/tags/'
const PACKAGE_VERSION_FILES = ['package.json', 'src-tauri/tauri.conf.json', 'src-tauri/Cargo.toml', 'src-tauri/Cargo.lock']
const VERSION_FILES = [...PACKAGE_VERSION_FILES, 'README.md']
const { GITHUB_REF: ref, GITHUB_SHA: eventSha, GITHUB_RUN_ID: runId } = process.env
const isMain = ref === MAIN
const isTag = ref?.startsWith(TAG_PREFIX)
const shaPattern = /^[0-9a-f]{40}$/
const gitCredential = ['-c', 'credential.helper=', '-c', 'credential.helper=!gh auth git-credential']

function git(args, env = process.env) {
  return execFileSync('git', args, { env, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] }).trim()
}

function isAncestor(older, newer) {
  const result = spawnSync('git', ['merge-base', '--is-ancestor', older, newer], { stdio: 'inherit' })
  if (result.status === 0) return true
  if (result.status === 1) return false
  throw new Error('无法校验 Git 提交祖先关系', { cause: result.error })
}

function checkoutVersion() {
  const [pkg, tauri, manifest, lock] = PACKAGE_VERSION_FILES.map(file => readFileSync(file, 'utf8'))
  const { version } = JSON.parse(pkg)
  androidVersionCode(version)
  if (JSON.parse(tauri).version !== version ||
      manifest.match(/^version = "([^"]+)"/m)?.[1] !== version ||
      lock.match(/^name = "joymanga"\r?\nversion = "([^"]+)"/m)?.[1] !== version) {
    throw new Error('package.json、Tauri 和 Cargo 的版本不一致')
  }
  return version
}

function compareVersions(left, right) {
  const leftParts = versionParts(left)
  const rightParts = versionParts(right)
  return leftParts[0] - rightParts[0] || leftParts[1] - rightParts[1] || leftParts[2] - rightParts[2]
}

function tagTarget(version) {
  const tag = `${TAG_PREFIX}v${version}`
  const peeled = `${tag}^{}`
  const refs = new Map(git(['ls-remote', 'origin', tag, peeled]).split('\n').filter(Boolean).map(line => {
    const [sha, name] = line.split('\t')
    return [name, sha]
  }))
  return refs.get(peeled) ?? refs.get(tag)
}

function requireTag(version, target) {
  if (tagTarget(version) !== target) throw new Error(`v${version} 的远端 tag 必须指向 ${target}`)
}

function mainState(source, target, version) {
  git(['fetch', '--no-tags', 'origin', MAIN])
  const main = git(['rev-parse', 'FETCH_HEAD'])
  const tagged = tagTarget(version)
  if (main === source) {
    if (tagged) throw new Error(`v${version} 的 tag 已存在，指向 ${tagged}`)
    return 'new'
  }
  if (isAncestor(target, main)) {
    if (tagged !== target) throw new Error(`已写回的版本提交与 v${version} 的 tag 不一致`)
    return 'retry'
  }
  if (tagged === target || !isAncestor(source, main)) {
    throw new Error('main 历史与事件或版本 tag 冲突，拒绝发布')
  }
  console.log(`main 已前进，跳过过时的事件提交 ${source}`)
  return 'skip'
}

function versionCommit(source, version) {
  git(['add', '--', ...VERSION_FILES])
  const tree = git(['write-tree'])
  // 同一 run 的重试使用相同父提交、文件树、身份和时间。
  const date = git(['show', '-s', '--format=%cI', source])
  const name = PUBLISHER
  const email = `${PUBLISHER_ID}+${PUBLISHER}@users.noreply.github.com`
  return git(['-c', 'commit.gpgSign=false', 'commit-tree', tree, '-p', source,
    '-m', `chore: 发布 v${version} [skip ci]`, '-m', `Release-Run: ${runId}`], {
    ...process.env, GIT_AUTHOR_NAME: name, GIT_AUTHOR_EMAIL: email, GIT_AUTHOR_DATE: date,
    GIT_COMMITTER_NAME: name, GIT_COMMITTER_EMAIL: email, GIT_COMMITTER_DATE: date,
  })
}

function prepare(source, input) {
  if (git(['rev-parse', 'HEAD']) !== source || git(['status', '--porcelain', '--untracked-files=no'])) {
    throw new Error('打包必须从干净的事件提交开始')
  }
  const current = checkoutVersion()
  // 用户令牌写回 main 和轻量标签时也会产生 push 事件。
  if (process.env.GITHUB_EVENT_NAME === 'push' && (isMain || ref === `${TAG_PREFIX}v${current}`) &&
      /^\d+$/.test(git(['show', '-s', '--format=%(trailers:key=Release-Run,valueonly)', source])) &&
      tagTarget(current) === source) return { build: false }
  let version = current
  let target = source
  if (isTag) {
    if (ref !== `${TAG_PREFIX}v${version}`) throw new Error(`tag ${ref} 与包版本 ${version} 不一致`)
    requireTag(version, source)
  } else if (isMain || input) {
    const trailer = git(['show', '-s', '--format=%(trailers:key=Release-Bump,valueonly)', source])
    version = nextVersion(current, input || trailer.split('\n').filter(value => /^(minor|major)$/.test(value)).at(-1) || 'patch')
    const versionCode = androidVersionCode(version)
    if (isMain && (compareVersions(version, current) <= 0 || versionCode <= androidVersionCode(current))) {
      throw new Error(`main 版本和 Android versionCode 必须从 ${current} 严格递增，收到 ${version}`)
    }
    updateVersion(process.cwd(), version, { updateReadme: true })
    if (checkoutVersion() !== version) throw new Error('未能同步全部包版本')
    if (isMain) {
      target = versionCommit(source, version)
      if (mainState(source, target, version) === 'skip') return { build: false }
      git(['checkout', '--detach', target])
    } else {
      // 候选的版本文件也属于 APK 输入，记录实际构建树，无需创建候选提交。
      git(['add', '--', ...VERSION_FILES])
    }
  }
  return { build: true, version, versionCode: androidVersionCode(version), target, buildTree: git(['write-tree']) }
}

function githubApi() {
  const base = `${process.env.GITHUB_API_URL}/repos/${process.env.GITHUB_REPOSITORY}`
  const token = process.env.GH_TOKEN
  if (!token) throw new Error('缺少 RELEASE_PUBLISH_TOKEN')
  return async (endpoint, method = 'GET', data) => {
    const upload = Buffer.isBuffer(data)
    const url = endpoint.startsWith('/') ? base + endpoint : endpoint
    const response = await fetch(url, {
      method,
      headers: {
        Accept: 'application/vnd.github+json',
        Authorization: `Bearer ${token}`,
        'Content-Type': upload ? 'application/vnd.android.package-archive' : 'application/json',
      },
      body: upload ? data : JSON.stringify(data),
      redirect: 'error',
      signal: AbortSignal.timeout(upload ? 180_000 : 30_000),
    })
    if (response.status === 204 || (response.status === 404 && endpoint === '/releases/latest')) return null
    if (!response.ok) {
      const detail = response.headers.get('content-type')?.includes('json') ? (await response.json()).message : response.statusText
      throw new Error(`GitHub Release API ${method} 请求失败 (HTTP ${response.status})：${detail}`)
    }
    return response.json()
  }
}

async function* list(api, endpoint) {
  for (let page = 1; ; page++) {
    const items = await api(`${endpoint}?per_page=100&page=${page}`)
    yield* items
    if (items.length < 100) return
  }
}

function isPublisher(user) {
  return user?.login === PUBLISHER && user.id === PUBLISHER_ID
}

async function publisherApi() {
  const api = githubApi()
  if (!isPublisher(await api(`${process.env.GITHUB_API_URL}/user`))) throw new Error(`发布令牌必须属于 ${PUBLISHER}`)
  return api
}

async function checkPublisher() {
  await publisherApi()
  const main = git(['ls-remote', '--exit-code', 'origin', MAIN]).split('\t')[0]
  if (!shaPattern.test(main)) throw new Error('无法确定远端 main 提交')
  git(['fetch', '--no-tags', 'origin', main])
  // 校验与正式发布相同的认证通道，远端引用不写入。
  git([...gitCredential, 'push', '--dry-run', '--no-verify', '--no-follow-tags', 'origin', main + ':' + MAIN])
  console.log('已验证 Beyondoooars 发布身份和 Git 推送通道')
}

function receipt(target, digest) {
  return `<!-- JoyManga Android ${target} ${runId} ${digest} -->`
}

function readReceipt(body) {
  const lines = (body ?? '').split(/\r?\n/).filter(line => line.startsWith('<!-- JoyManga Android '))
  if (!lines.length) return null
  const match = /^<!-- JoyManga Android ([a-f0-9]{40}) (\d+) (sha256:[a-f0-9]{64}) -->$/.exec(lines[0])
  if (lines.length !== 1 || !match) throw new Error('已有 Release 的源码归属不符')
  return { target: match[1], run: match[2], digest: match[3] }
}

function verifyAsset(asset, name, target, digest, release) {
  if (asset.name !== name || asset.state !== 'uploaded' || !/^sha256:[a-f0-9]{64}$/.test(asset.digest)) {
    throw new Error(`已有 APK ${asset.name} 的名称、状态或摘要不符`)
  }
  const record = readReceipt(release.body)
  if (record) {
    if (asset.label || record.target !== target || record.digest !== asset.digest ||
        (release.draft && (record.run !== runId || !isPublisher(asset.uploader)))) {
      throw new Error(`已有 APK ${asset.name} 的源码归属或摘要不符`)
    }
    return
  }
  // 兼容旧版公开 Release 的展示标签。
  const prefix = `${name} · JoyManga Android `
  const hasLabel = asset.label?.startsWith(prefix)
  const provenance = hasLabel && /^([a-f0-9]{40}) (\d+) (sha256:[a-f0-9]{64})$/.exec(asset.label.slice(prefix.length))
  // 历史 Release 无归属标签时，只有字节相同的 APK 可以复用。
  if (provenance ? provenance[1] !== target || provenance[3] !== asset.digest || (release.draft && provenance[2] !== runId)
    : release.draft || hasLabel || asset.digest !== digest) {
    throw new Error(`已有 APK ${asset.name} 的源码归属或摘要不符`)
  }
}

async function publish(source, target, version, apkPath, notesPath) {
  if (!shaPattern.test(target) || git(['rev-parse', 'HEAD']) !== target || checkoutVersion() !== version ||
      (isMain
        ? git(['rev-parse', 'HEAD^']) !== source || git(['show', '-s', '--format=%(trailers:key=Release-Run,valueonly)', target]) !== runId
        : !isTag || target !== source || ref !== `${TAG_PREFIX}v${version}`)) {
    throw new Error('打包提交与发版目标不一致')
  }
  const state = isMain ? mainState(source, target, version) : 'tag'
  if (state === 'skip') return
  if (isTag) requireTag(version, target)

  const api = await publisherApi()
  const tag = `v${version}`
  const apk = readFileSync(apkPath)
  const name = basename(apkPath)
  const digest = `sha256:${createHash('sha256').update(apk).digest('hex')}`
  const marker = receipt(target, digest)
  const notes = readFileSync(notesPath, 'utf8')
  let release
  for await (const existing of list(api, '/releases')) {
    if (existing.tag_name !== tag) continue
    if (release) throw new Error(`${tag} 有多条 Release 记录`)
    release = existing
  }
  if (release) {
    const record = readReceipt(release.body)
    if (state === 'new' || release.prerelease || (shaPattern.test(release.target_commitish) && release.target_commitish !== target) ||
        (release.draft && (!isPublisher(release.author) || record?.target !== target || record?.run !== runId))) {
      throw new Error(`已有 Release ${tag} 的源码归属不符`)
    }
    let asset
    for await (const existing of list(api, `/releases/${release.id}/assets`)) {
      if (!existing.name.toLowerCase().endsWith('.apk')) continue
      if (asset) throw new Error(`${tag} 有多个 APK 资产`)
      asset = existing
    }
    // GitHub 上传失败可能留下零字节 starter。仅在本 run 的草稿内清除此占位。
    if (release.draft && asset?.name === name && asset.state === 'starter' && asset.size === 0) {
      requireTag(version, target)
      await api(`/releases/assets/${asset.id}`, 'DELETE')
      asset = undefined
    }
    if (asset) verifyAsset(asset, name, target, digest, release)
    if (!release.draft) {
      if (!asset) throw new Error(`已发布的 Release ${tag} 缺少可核验的 APK`)
      requireTag(version, target)
      console.log(`已验证 Release ${tag} 和 APK，复用现有发布`)
      return
    }
    if (asset) return publishDraft(api, release, version, target, notes, receipt(target, asset.digest))
  }

  if (state === 'new') {
    const latest = await api('/releases/latest')
    if (latest && compareVersions(version, latest.tag_name.replace(/^v/, '')) <= 0) {
      throw new Error(`main 版本 ${tag} 必须高于最新 Release ${latest.tag_name}`)
    }
    // target 直接继承 source。两个 lease 固定 main 的起点，并预留尚不存在的版本 tag。
    const tagRef = `${TAG_PREFIX}${tag}`
    git([...gitCredential, 'push', '--atomic', '--no-follow-tags', `--force-with-lease=${MAIN}:${source}`,
      `--force-with-lease=${tagRef}:`, 'origin', `${target}:${MAIN}`, `${target}:${tagRef}`])
  }
  requireTag(version, target)
  if (!release) {
    release = await api('/releases', 'POST', {
      tag_name: tag, target_commitish: target, name: `JoyManga ${tag}`, body: marker, draft: true, prerelease: false,
    })
  } else if (release.body !== marker) {
    // 空草稿可在重建后上传新字节。先持久化摘要，上传中断后即可核对。
    release = await api(`/releases/${release.id}`, 'PATCH', { body: marker })
  }
  if (!release.draft || !isPublisher(release.author) || release.tag_name !== tag || release.body !== marker) {
    throw new Error(`GitHub 返回的 Release 草稿归属不符 ${tag}`)
  }
  const upload = new URL(release.upload_url.split('{')[0])
  upload.search = new URLSearchParams({ name })
  const asset = await api(upload.href, 'POST', apk)
  verifyAsset(asset, name, target, digest, release)
  if (asset.digest !== digest) throw new Error(`上传的 APK 摘要不符 ${tag}`)
  await publishDraft(api, release, version, target, notes, marker)
}

async function publishDraft(api, release, version, target, notes, marker) {
  const latest = await api('/releases/latest')
  const makeLatest = !latest || compareVersions(version, latest.tag_name.replace(/^v/, '')) > 0
  requireTag(version, target)
  const body = `${notes.trimEnd()}\n\n${marker}`
  const published = await api(`/releases/${release.id}`, 'PATCH', {
    target_commitish: target, body, draft: false, prerelease: false, make_latest: String(makeLatest),
  })
  if (published.draft || published.prerelease || !isPublisher(published.author) || published.body !== body || published.tag_name !== `v${version}`) {
    throw new Error('发布后的 Release 状态不符')
  }
  requireTag(version, target)
}

const [command, ...args] = process.argv.slice(2)
if (!shaPattern.test(eventSha) || !ref || !/^\d+$/.test(runId)) throw new Error('缺少 GitHub 事件元数据')
const source = git(['rev-parse', `${eventSha}^{commit}`])
if (command === 'prepare') {
  const plan = prepare(source, args[0])
  appendFileSync(process.env.GITHUB_OUTPUT, Object.entries(plan).map(([key, value]) => `${key}=${value}\n`).join(''), 'utf8')
} else if (command === 'check-publisher') {
  await checkPublisher()
} else if (command === 'publish') {
  await publish(source, ...args)
} else {
  throw new Error('用法: android-release.mjs prepare [bump] / check-publisher / publish <sha> <version> <apk> <notes>')
}
