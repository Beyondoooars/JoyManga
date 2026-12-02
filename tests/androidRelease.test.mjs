import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { execFile, execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { env, execPath } from 'node:process'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'

const releaseScript = fileURLToPath(new URL('../scripts/android-release.mjs', import.meta.url))
const releaseNotesScript = fileURLToPath(new URL('../scripts/release-notes.mjs', import.meta.url))
const exec = promisify(execFile)
const publisher = { login: 'Beyondoooars', id: 101119019 }
const main = 'refs/heads/main'
const tagRef = 'refs/tags/v1.2.4'
const apkName = 'joymanga-test.apk'
const apk = Buffer.from('synthetic verified APK')
const digestOf = bytes => `sha256:${createHash('sha256').update(bytes).digest('hex')}`
const readme = version => `<img src="https://img.shields.io/badge/Version-v${version}-test.svg" alt="Version ${version}" />\n\n项目介绍原样保留。\n`

function assertVersionTree(f, repo, target, version) {
  assert.deepEqual(f.git(repo, 'diff', '--name-only', f.source, target).split('\n'), [
    'README.md', 'package.json', 'src-tauri/Cargo.lock', 'src-tauri/Cargo.toml', 'src-tauri/tauri.conf.json',
  ])
  assert.equal(f.git(repo, 'show', `${target}:README.md`), readme(version).trim())
  for (const file of ['package.json', 'src-tauri/tauri.conf.json']) {
    assert.equal(JSON.parse(f.git(repo, 'show', `${target}:${file}`)).version, version)
  }
  for (const file of ['src-tauri/Cargo.toml', 'src-tauri/Cargo.lock']) {
    assert.equal(f.git(repo, 'show', `${target}:${file}`).split('\n').at(-1), `version = "${version}"`)
  }
}

async function fixture(t) {
  const dir = mkdtempSync(join(tmpdir(), 'joymanga-release-'))
  const remote = join(dir, 'remote.git')
  const seed = join(dir, 'seed')
  const gitEnv = { ...env, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: join(dir, 'gitconfig') }
  const git = (cwd, ...args) => execFileSync('git', args, { cwd, env: gitEnv, encoding: 'utf8', stdio: 'pipe' }).trim()
  git(dir, 'init', '--bare', '--initial-branch=main', remote)
  git(dir, 'init', '--initial-branch=main', seed)
  git(seed, 'config', 'user.name', 'Release Test')
  git(seed, 'config', 'user.email', 'release-test@example.invalid')
  git(seed, 'remote', 'add', 'origin', remote)
  mkdirSync(join(seed, 'src-tauri'))
  writeFileSync(join(seed, 'package.json'), '{"version":"1.2.3"}\n')
  writeFileSync(join(seed, 'src-tauri/tauri.conf.json'), '{"version":"1.2.3"}\n')
  writeFileSync(join(seed, 'src-tauri/Cargo.toml'), '[package]\nname = "joymanga"\nversion = "1.2.3"\n')
  writeFileSync(join(seed, 'src-tauri/Cargo.lock'), '[[package]]\nname = "joymanga"\nversion = "1.2.3"\n')
  writeFileSync(join(seed, 'README.md'), readme('1.2.3'))
  git(seed, 'add', '.')
  git(seed, 'commit', '-m', 'feat: release test')
  git(seed, 'push', 'origin', main)
  const source = git(seed, 'rev-parse', 'HEAD')
  const releases = []
  const writes = []
  const api = { calls: 0, writes, releases, before: undefined, user: publisher }
  const server = createServer(async (req, res) => {
    const prefix = '/repos/test/joymanga'
    const url = new URL(req.url, 'http://localhost')
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    const body = Buffer.concat(chunks)
    const reply = (status, result) => res.writeHead(status, { 'Content-Type': 'application/json' }).end(JSON.stringify(result))
    api.calls++
    if (req.headers.authorization !== 'Bearer synthetic-token') return reply(401, { message: 'wrong token' })
    const injected = await api.before?.(req.method, url.pathname)
    if (injected) return reply(injected, { message: 'synthetic failure' })
    if (url.pathname === '/user' && req.method === 'GET') return reply(200, api.user)
    if (req.method !== 'GET') writes.push([req.method, url.pathname])
    if (url.pathname === `${prefix}/releases/latest`) {
      const latest = releases.findLast(release => !release.draft && release.make_latest !== 'false')
      return latest ? reply(200, latest) : reply(404, { message: 'no releases' })
    }
    if (url.pathname === `${prefix}/releases`) {
      if (req.method === 'GET') {
        const page = Number(url.searchParams.get('page'))
        return reply(200, releases.slice((page - 1) * 100, page * 100))
      }
      const data = JSON.parse(body)
      if (releases.some(release => release.tag_name === data.tag_name)) return reply(422, { message: 'duplicate release' })
      const id = releases.length + 1
      const draft = { ...data, id, author: api.user, assets: [], upload_url: `http://127.0.0.1:${server.address().port}/upload/${id}{?name,label}` }
      releases.push(draft)
      return reply(201, draft)
    }
    if (req.method === 'DELETE' && url.pathname.startsWith(`${prefix}/releases/assets/`)) {
      const id = Number(url.pathname.split('/').at(-1))
      const owner = releases.find(release => release.assets?.some(asset => asset.id === id))
      if (!owner?.draft) return reply(404, { message: 'unknown draft asset' })
      owner.assets = owner.assets.filter(asset => asset.id !== id)
      return res.writeHead(204).end()
    }
    const id = Number(url.pathname.match(/\/(\d+)(?:\/assets)?$/)?.[1])
    const release = releases.find(item => item.id === id)
    if (!release) return reply(404, { message: 'unknown route' })
    if (req.method === 'GET' && url.pathname.endsWith('/assets')) return reply(200, release.assets)
    if (req.method === 'POST' && url.pathname.startsWith('/upload/')) {
      const name = url.searchParams.get('name')
      if (release.assets.some(asset => asset.name === name)) return reply(422, { message: 'duplicate asset' })
      const asset = { name, uploader: api.user, label: url.searchParams.get('label'), state: 'uploaded', digest: digestOf(body) }
      release.assets.push(asset)
      return reply(201, asset)
    }
    if (req.method === 'PATCH' && release.draft) {
      Object.assign(release, JSON.parse(body))
      return reply(200, release)
    }
    return reply(500, { message: 'unexpected API call' })
  })
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
  t.after(() => {
    server.close()
    rmSync(dir, { recursive: true, force: true })
  })

  function run(id, sha = source, ref = main, attempt = 1) {
    const cwd = join(dir, `run-${id}-attempt-${attempt}`)
    git(dir, 'clone', '--no-checkout', remote, cwd)
    git(cwd, 'checkout', '--detach', sha)
    const output = join(cwd, 'github-output')
    writeFileSync(output, '')
    writeFileSync(join(cwd, apkName), apk)
    writeFileSync(join(cwd, 'notes.md'), '* Example notes\n')
    const opts = { cwd, timeout: 20_000, env: {
      ...gitEnv,
      GITHUB_REF: ref, GITHUB_SHA: sha, GITHUB_RUN_ID: id, GITHUB_RUN_ATTEMPT: attempt, GITHUB_OUTPUT: output,
      GITHUB_REPOSITORY: 'test/joymanga', GH_TOKEN: 'synthetic-token', GITHUB_EVENT_NAME: 'push',
      GITHUB_API_URL: `http://127.0.0.1:${server.address().port}`,
    } }
    return {
      cwd,
      async prepare(bump = '') {
        await exec(execPath, [releaseScript, 'prepare', bump], opts)
        const lines = readFileSync(output, 'utf8').trim().split('\n')
        return Object.fromEntries(lines.map(line => line.split('=')))
      },
      checkPublisher(token = opts.env.GH_TOKEN) {
        return exec(execPath, [releaseScript, 'check-publisher'], { ...opts, env: { ...opts.env, GH_TOKEN: token } })
      },
      publish(plan) {
        return exec(execPath, [releaseScript, 'publish', plan.target, plan.version, apkName, 'notes.md'], opts)
      },
    }
  }

  function advance(parent = source, message = 'fix: newer source') {
    git(seed, 'fetch', 'origin', main)
    git(seed, 'checkout', '--detach', parent)
    git(seed, 'commit', '--allow-empty', '-m', message)
    git(seed, 'push', 'origin', `HEAD:${main}`)
    return git(seed, 'rev-parse', 'HEAD')
  }
  return { api, git, seed, remote, source, run, advance }
}

test('发布说明匹配历史改写后的旧标签，排除较新的无关标签和已发布改动', async t => {
  const f = await fixture(t)
  const { git, seed } = f
  git(seed, 'tag', 'v1.2.2', f.source)
  writeFileSync(join(seed, 'release-baseline.txt'), 'published\n')
  git(seed, 'add', 'release-baseline.txt')
  git(seed, 'commit', '-m', 'fix: 已在旧版发布')
  const published = git(seed, 'rev-parse', 'HEAD')
  git(seed, 'tag', '-am', 'old release', 'v1.2.3')
  git(seed, 'commit', '--amend', '--author=Beyondoooars <101119019+Beyondoooars@users.noreply.github.com>', '--no-edit')
  const rewritten = git(seed, 'rev-parse', 'HEAD')
  assert.notEqual(published, rewritten)
  assert.equal(git(seed, 'rev-parse', `${published}^{tree}`), git(seed, 'rev-parse', `${rewritten}^{tree}`))

  writeFileSync(join(seed, 'next.txt'), 'new\n')
  git(seed, 'add', 'next.txt')
  git(seed, 'commit', '-m', 'fix: 本次发布')
  git(seed, 'tag', 'v1.2.4', 'HEAD')
  git(seed, 'tag', 'v2.0.0', 'HEAD')
  const { stdout } = await exec(execPath, [releaseNotesScript, '1.2.4', 'notes.md'], { cwd: seed })
  assert.match(stdout, /对比 v1\.2\.3/)
  assert.match(stdout, new RegExp(rewritten.slice(0, 12)))
  assert.equal(readFileSync(join(seed, 'notes.md'), 'utf8'), '### 修复\n\n* 本次发布\n')
})

test('main 拒绝同版、降版、非正式版本和已有 tag', async t => {
  const f = await fixture(t)
  for (const [id, version] of ['1.2.3', '1.2.2', '1.2.4-preview', '1.02.4'].entries()) {
    await assert.rejects(f.run(id).prepare(version), /严格递增|无效的版本号/)
  }
  f.git(f.seed, 'tag', '-am', 'collision', 'v1.2.4')
  f.git(f.seed, 'push', 'origin', tagRef)
  await assert.rejects(f.run(6).prepare('1.2.4'), /tag 已存在/)
  assert.equal(f.git(f.remote, 'rev-parse', main), f.source)
  assert.equal(f.api.calls, 0)
})

test('候选分支沿用事件源码，可指定包版本且没有任何发布写入', async t => {
  const f = await fixture(t)
  const plan = await f.run(1, f.source, 'refs/heads/agent/review').prepare()
  assert.equal(plan.version, '1.2.3')
  assert.equal(plan.target, f.source)
  assert.equal(plan.buildTree, f.git(f.seed, 'rev-parse', 'HEAD^{tree}'))
  const candidate = f.run(2, f.source, 'refs/heads/milestone/review')
  const bumped = await candidate.prepare('minor')
  assert.equal(bumped.version, '1.3.0')
  assert.equal(f.git(candidate.cwd, 'rev-parse', 'HEAD'), f.source)
  assert.notEqual(bumped.buildTree, plan.buildTree)
  assert.equal(bumped.buildTree, f.git(candidate.cwd, 'write-tree'))
  assert.equal(JSON.parse(f.git(candidate.cwd, 'show', ':package.json')).version, '1.3.0')
  await assert.rejects(candidate.publish(bumped), /打包提交与发版目标不一致/)
  assert.equal(f.api.calls, 0)
})

test('两个同源 main run 竞争同一版本，只能有一个原子写入 main 和 tag', async t => {
  const f = await fixture(t)
  const runs = [f.run(1), f.run(2)]
  const plans = await Promise.all(runs.map(run => run.prepare()))
  assert.notEqual(plans[0].target, plans[1].target)
  for (const [index, plan] of plans.entries()) assertVersionTree(f, runs[index].cwd, plan.target, '1.2.4')
  assert.equal(f.git(runs[0].cwd, 'rev-parse', 'HEAD^{tree}'), f.git(runs[1].cwd, 'rev-parse', 'HEAD^{tree}'))
  let arrivals = 0
  let releaseBoth
  const bothArrived = new Promise(resolve => { releaseBoth = resolve })
  f.api.before = async (method, pathname) => {
    if (method !== 'GET' || !pathname.endsWith('/latest') || arrivals >= 2) return
    if (++arrivals === 2) releaseBoth()
    await bothArrived
  }
  const outcomes = await Promise.allSettled(runs.map((run, index) => run.publish(plans[index])))
  assert.equal(outcomes.filter(outcome => outcome.status === 'fulfilled').length, 1, outcomes.map(outcome => outcome.reason?.message).join('\n'))
  assert.match(outcomes.find(outcome => outcome.status === 'rejected').reason.message, /atomic|stale info/)
  const winner = plans[outcomes.findIndex(outcome => outcome.status === 'fulfilled')].target
  assert.equal(f.git(f.remote, 'rev-parse', main), winner)
  assert.equal(f.git(f.remote, 'rev-parse', tagRef), winner)
  assert.equal(f.git(f.remote, 'rev-parse', `${winner}^`), f.source)
  assertVersionTree(f, f.remote, winner, '1.2.4')
  assert.equal(f.api.releases.length, 1)
  assert.equal(f.api.releases[0].draft, false)
})

test('在预检后插入冲突 tag 时，原子推送也保留 main 原位', async t => {
  const f = await fixture(t)
  const run = f.run(1)
  const plan = await run.prepare()
  assertVersionTree(f, run.cwd, plan.target, '1.2.4')
  f.api.before = (method, pathname) => {
    if (method !== 'GET' || !pathname.endsWith('/latest')) return
    f.api.before = undefined
    f.git(f.seed, 'push', 'origin', `HEAD:${tagRef}`)
  }
  await assert.rejects(run.publish(plan), /atomic|stale info/)
  assert.equal(f.git(f.remote, 'rev-parse', main), f.source)
  assert.equal(f.git(f.remote, 'rev-parse', tagRef), f.source)
  assert.equal(f.git(f.remote, 'show', `${main}:README.md`), readme('1.2.3').trim())
  assert.deepEqual(f.api.writes, [])
})

test('迟到旧 run 和构建中变旧的 run 跳过，主分支历史分叉会拒绝', async t => {
  const f = await fixture(t)
  const run = f.run(1)
  const plan = await run.prepare()
  const newer = f.advance(f.source, 'feat: newer source\n\nRelease-Bump: minor')
  assert.equal((await f.run(2).prepare()).build, 'false')
  assert.match((await run.publish(plan)).stdout, /跳过过时/)
  assert.equal(f.api.calls, 0)
  const nextRun = f.run(3, newer)
  const next = await nextRun.prepare()
  assert.equal(next.version, '1.3.0')
  await nextRun.publish(next)
  assert.equal(f.git(f.remote, 'rev-parse', 'refs/tags/v1.3.0^'), newer)
  const calls = f.api.calls
  f.git(f.seed, 'checkout', '--detach', f.source)
  f.git(f.seed, 'commit', '--allow-empty', '-m', 'fork')
  f.git(f.seed, 'push', 'origin', '+HEAD:refs/heads/main')
  await assert.rejects(f.run(4, newer).prepare(), /历史与事件或版本 tag 冲突/)
  assert.equal(f.api.calls, calls)
})

test('回写后创建 Release 失败，同一 event SHA 和 run 可在 main 前进后补发', async t => {
  const f = await fixture(t)
  const first = f.run(1)
  const plan = await first.prepare()
  f.api.before = (method, pathname) => method === 'POST' && pathname.endsWith('/releases') ? 503 : undefined
  await assert.rejects(first.publish(plan), /HTTP 503/)
  assert.equal(f.git(f.remote, 'rev-parse', main), plan.target)
  assert.equal(f.git(f.remote, 'rev-parse', tagRef), plan.target)
  assertVersionTree(f, f.remote, plan.target, '1.2.4')
  const writtenTree = f.git(f.remote, 'rev-parse', `${tagRef}^{tree}`)
  assert.equal((await f.run(2).prepare()).build, 'false')
  const newer = f.advance(plan.target)
  f.api.releases.push({ id: 100, tag_name: 'v1.2.5', draft: false })
  f.api.before = undefined
  const again = f.run(1, f.source, main, 2)
  const retry = await again.prepare()
  assert.deepEqual(retry, plan)
  assert.equal(f.git(again.cwd, 'rev-parse', 'HEAD^{tree}'), writtenTree)
  await again.publish(retry)
  assert.equal(f.git(f.remote, 'rev-parse', main), newer)
  assert.equal(f.git(f.remote, 'rev-parse', tagRef), plan.target)
  assert.equal(f.api.releases[1].make_latest, 'false')
  assert.equal(f.api.releases[1].draft, false)
  assert.equal(f.api.releases[1].body, `* Example notes\n\n<!-- JoyManga Android ${plan.target} 1 ${digestOf(apk)} -->`)
})

test('已上传正确 APK 的草稿可重试发布，已发布的 APK 即使本次重建字节不同也原样复用', async t => {
  const f = await fixture(t)
  const first = f.run(1)
  const plan = await first.prepare()
  f.api.before = method => method === 'PATCH' ? 503 : undefined
  await assert.rejects(first.publish(plan), /HTTP 503/)
  const release = f.api.releases[0]
  assert.equal(release.draft, true)
  const asset = { ...release.assets[0] }
  assert.equal(asset.label, null)
  assert.equal(asset.name, apkName)

  f.api.before = undefined
  const again = f.run(1, f.source, main, 2)
  writeFileSync(join(again.cwd, apkName), 'different rebuilt APK')
  await again.publish(await again.prepare())
  assert.equal(release.draft, false)
  assert.deepEqual(release.assets, [asset])
  assert.deepEqual(f.api.writes.map(([method]) => method), ['POST', 'POST', 'PATCH'])

  const alreadyDone = f.run(1, f.source, main, 3)
  writeFileSync(join(alreadyDone.cwd, apkName), 'different rebuilt APK again')
  assert.match((await alreadyDone.publish(await alreadyDone.prepare())).stdout, /复用现有发布/)
  assert.equal(f.api.writes.length, 3)
  release.assets[0].digest = digestOf(Buffer.from('incompatible upload'))
  await assert.rejects(alreadyDone.publish(plan), /已有 APK.*归属或摘要不符/)
  assert.equal(f.api.writes.length, 3)
})

test('上传失败留下空占位时，只能由原 run 清理其草稿并续传', async t => {
  const f = await fixture(t)
  const run = f.run(1)
  const plan = await run.prepare()
  f.api.before = (method, pathname) => {
    if (method !== 'POST' || !pathname.startsWith('/upload/')) return
    f.api.releases[0].assets.push({ id: 11, name: apkName, state: 'starter', size: 0 })
    return 502
  }
  await assert.rejects(run.publish(plan), /HTTP 502/)
  f.api.before = undefined
  const release = f.api.releases[0]
  const owner = release.body
  release.body = owner.replace(' 1 sha256:', ' 2 sha256:')
  const again = f.run(1, f.source, main, 2)
  assert.deepEqual(await again.prepare(), plan)
  await assert.rejects(again.publish(plan), /已有 Release.*归属不符/)
  assert.deepEqual(f.api.writes.map(([method]) => method), ['POST'])
  assert.equal(release.assets[0].id, 11)
  release.body = owner
  writeFileSync(join(again.cwd, apkName), 'rebuilt')
  await again.publish(plan)
  assert.deepEqual(f.api.writes.map(([method]) => method), ['POST', 'DELETE', 'PATCH', 'POST', 'PATCH'])
  assert.equal(release.assets[0].digest, digestOf(Buffer.from('rebuilt')))
  assert.equal(release.draft, false)
})

test('打包前核对发布令牌、维护者身份和 Git 推送通道，保持远端不变', async t => {
  const f = await fixture(t)
  const run = f.run(1)
  await assert.rejects(run.checkPublisher(''), /缺少 RELEASE_PUBLISH_TOKEN/)
  assert.equal(f.api.calls, 0)
  f.api.user = { login: 'github-actions[bot]', id: 41898282 }
  await assert.rejects(run.checkPublisher(), /发布令牌必须属于/)
  f.api.user = publisher
  const { stdout } = await run.checkPublisher()
  assert.match(stdout, /已验证 Beyondoooars/)
  assert.deepEqual(f.api.writes, [])
  assert.equal(f.git(f.remote, 'rev-parse', main), f.source)
})

test('发布令牌身份不符时，main、tag 和 Release 均无写入', async t => {
  const f = await fixture(t)
  const run = f.run(1)
  const plan = await run.prepare()
  f.api.user = { login: 'github-actions[bot]', id: 41898282 }
  await assert.rejects(run.publish(plan), /发布令牌必须属于 Beyondoooars/)
  assert.equal(f.git(f.remote, 'rev-parse', main), f.source)
  assert.equal(f.git(f.remote, 'tag', '--list'), '')
  assert.deepEqual(f.api.writes, [])
})

test('版本提交归属发布账号，其 main 和 tag 回写不会再次发版', async t => {
  const f = await fixture(t)
  const run = f.run(1)
  const plan = await run.prepare()
  await run.publish(plan)
  const identity = `${publisher.login} <${publisher.id}+${publisher.login}@users.noreply.github.com>`
  assert.equal(f.git(f.remote, 'show', '-s', '--format=%an <%ae>|%cn <%ce>', plan.target), `${identity}|${identity}`)
  for (const [i, ref] of [main, tagRef].entries()) {
    assert.deepEqual(await f.run(i + 2, plan.target, ref).prepare(), { build: 'false' })
  }
})

test('已有错误 Release 阻止 main 回写，即使对应 tag 尚不存在', async t => {
  const f = await fixture(t)
  const run = f.run(1)
  const plan = await run.prepare()
  f.api.releases.push({ id: 1, tag_name: 'v1.2.4', target_commitish: f.source, draft: true })
  await assert.rejects(run.publish(plan), /已有 Release.*归属不符/)
  assert.equal(f.git(f.remote, 'rev-parse', main), f.source)
  assert.equal(f.git(f.remote, 'tag', '--list'), '')
  assert.deepEqual(f.api.writes, [])
})

test('main 版本高于事件版本但低于已发布最新版时拒绝回写', async t => {
  const f = await fixture(t)
  const run = f.run(1)
  const plan = await run.prepare('1.2.4')
  f.api.releases.push({ id: 1, tag_name: 'v1.2.5', draft: false })
  await assert.rejects(run.publish(plan), /必须高于最新 Release/)
  assert.equal(f.git(f.remote, 'rev-parse', main), f.source)
  assert.equal(f.git(f.remote, 'tag', '--list'), '')
  assert.deepEqual(f.api.writes, [])
})

test('历史 Release 只在 tag、目标和 APK 摘要一致时复用', async t => {
  const f = await fixture(t)
  const ref = 'refs/tags/v1.2.3'
  f.git(f.seed, 'push', 'origin', `HEAD:${ref}`)
  const run = f.run(1, f.source, ref)
  const plan = await run.prepare()
  const asset = { name: apkName, label: null, state: 'uploaded', digest: digestOf(apk) }
  const release = { id: 1, tag_name: 'v1.2.3', target_commitish: f.source, draft: false, assets: [asset] }
  f.api.releases.push(release)
  assert.match((await run.publish(plan)).stdout, /复用现有发布/)
  release.target_commitish = 'f'.repeat(40)
  await assert.rejects(run.publish(plan), /已有 Release.*归属不符/)
  release.target_commitish = f.source
  release.assets[0].digest = digestOf(Buffer.from('wrong asset'))
  await assert.rejects(run.publish(plan), /已有 APK.*归属或摘要不符/)
  assert.deepEqual(f.api.writes, [])
})

test('tag 必须匹配版本和实时指向，正确的 annotated tag 可发版', async t => {
  const f = await fixture(t)
  f.git(f.seed, 'tag', '-am', 'valid tag', 'v1.2.3')
  f.git(f.seed, 'tag', 'v1.2.4')
  f.git(f.seed, 'push', 'origin', 'refs/tags/v1.2.3', tagRef)
  await assert.rejects(f.run(1, f.source, tagRef).prepare('1.2.4'), /tag .*与包版本/)
  const correctRef = 'refs/tags/v1.2.3'
  const tagObject = f.git(f.seed, 'rev-parse', correctRef)
  const run = f.run(2, tagObject, correctRef)
  const plan = await run.prepare('major')
  assert.equal(plan.version, '1.2.3')
  assert.equal(plan.target, f.source)
  const newer = f.advance()
  f.git(f.seed, 'push', 'origin', `+${newer}:${correctRef}`)
  await assert.rejects(run.publish(plan), /远端 tag 必须指向/)
  assert.equal(f.api.calls, 0)
  f.git(f.seed, 'push', 'origin', `+${tagObject}:${correctRef}`)
  await run.publish(plan)
  assert.equal(f.api.releases[0].target_commitish, f.source)
  assert.equal(f.git(f.remote, 'rev-parse', main), newer)
})
