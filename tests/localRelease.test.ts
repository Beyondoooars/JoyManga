import assert from 'node:assert/strict'
import { execFile, execFileSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { env, execPath } from 'node:process'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'

const execFileAsync = promisify(execFile)
import { androidVersionCode, compareSemver, nextVersion } from '../scripts/bump-version.ts'
import { loadReleaseEnv, normalizeCertSha256 } from '../scripts/release-env.ts'
import { generateReleaseNotes } from '../scripts/release-notes.ts'

const script = fileURLToPath(new URL('../scripts/local-release.ts', import.meta.url))

function gitFixture(t) {
  const directory = mkdtempSync(path.join(tmpdir(), 'joymanga-local-release-'))
  const remote = path.join(directory, 'remote.git')
  const local = path.join(directory, 'local')
  const gitEnv = { ...env, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: path.join(directory, 'gitconfig') }
  const git = (cwd, ...args) => execFileSync('git', args, { cwd, env: gitEnv, encoding: 'utf8', stdio: 'pipe' }).trim()
  git(directory, 'init', '--bare', '--initial-branch=main', remote)
  git(directory, 'init', '--initial-branch=main', local)
  git(local, 'config', 'user.name', 'Beyondoooars')
  git(local, 'config', 'user.email', '101119019+Beyondoooars@users.noreply.github.com')
  git(local, 'remote', 'add', 'origin', remote)
  git(local, 'config', 'remote.origin.url', 'git@github.com:Beyondoooars/JoyManga.git')
  git(local, 'config', 'remote.origin.pushurl', remote)
  writeFileSync(path.join(local, '.gitignore'), '*.local\n*.keystore\n')
  writeFileSync(path.join(local, 'package.json'), '{"version":"0.3.29"}\n')
  git(local, 'add', '.gitignore', 'package.json')
  git(local, 'commit', '-m', 'chore: 发布 v0.3.29')
  git(local, 'tag', 'v0.3.29')
  git(local, 'push', 'origin', 'HEAD:main', 'refs/tags/v0.3.29:refs/tags/v0.3.29')
  t.after(() => rmSync(directory, { recursive: true, force: true }))
  return { directory, local, remote, git, gitEnv }
}

test('semver iteration rules and versionCode collision guard', () => {
  assert.equal(nextVersion('0.3.29', 'patch'), '0.3.30')
  assert.equal(nextVersion('0.3.29', 'minor'), '0.4.0')
  assert.equal(nextVersion('0.3.29', 'major'), '1.0.0')
  assert.equal(nextVersion('0.3.29', 'v0.4.2'), '0.4.2')
  assert.equal(androidVersionCode('0.3.30'), 3030)
  assert.equal(androidVersionCode('1.2.3'), 1002003)
  assert.ok(compareSemver('0.3.30', '0.3.29') > 0)
  assert.throws(() => androidVersionCode('0.3.1000'), /不能达到 1000/)
  assert.throws(() => androidVersionCode('0.1000.0'), /不能达到 1000/)
})

test('generateReleaseNotes includes categorized summary, commit records, and compare link', (t) => {
  const f = gitFixture(t)
  writeFileSync(path.join(f.local, 'a.txt'), 'icon')
  f.git(f.local, 'add', 'a.txt')
  f.git(f.local, 'commit', '-m', 'feat(frontend): 全量替换图标为 IconMCP 内联矢量图标')
  const featSha = f.git(f.local, 'rev-parse', '--short', 'HEAD')

  writeFileSync(path.join(f.local, 'b.txt'), 'fix')
  f.git(f.local, 'add', 'b.txt')
  f.git(f.local, 'commit', '-m', 'fix(build): 收敛为本地签名打包与版本发布流程')
  const fixSha = f.git(f.local, 'rev-parse', '--short', 'HEAD')

  const { markdown, from, commits } = generateReleaseNotes(f.local, '0.3.30', { gitEnv: f.gitEnv })
  assert.equal(from?.tag, 'v0.3.29')
  assert.equal(commits.length, 2)
  assert.match(markdown, /### 新功能\n\n\* 全量替换图标为 IconMCP 内联矢量图标/)
  assert.match(markdown, /### 修复\n\n\* 收敛为本地签名打包与版本发布流程/)
  assert.match(markdown, /### 提交记录/)
  assert.ok(markdown.includes(`* \`${featSha}\` feat(frontend): 全量替换图标为 IconMCP 内联矢量图标`))
  assert.ok(markdown.includes(`* \`${fixSha}\` fix(build): 收敛为本地签名打包与版本发布流程`))
  assert.ok(markdown.includes('**Full Changelog**: https://github.com/Beyondoooars/JoyManga/compare/v0.3.29...v0.3.30'))
})

test('dry-run previews version bump and notes without modifying working tree or refs', (t) => {
  const f = gitFixture(t)
  writeFileSync(path.join(f.local, 'note.txt'), 'hello')
  f.git(f.local, 'add', 'note.txt')
  f.git(f.local, 'commit', '-m', 'feat: 新增本地一键打包能力')

  const stdout = execFileSync(execPath, [script, 'release', 'patch', '--dry-run'], {
    cwd: f.local,
    env: f.gitEnv,
    encoding: 'utf8',
  })
  assert.match(stdout, /0\.3\.29 -> 0\.3\.30 \(versionCode: 3030\)/)
  assert.match(stdout, /新增本地一键打包能力/)
  assert.match(stdout, /### 提交记录/)
  assert.equal(JSON.parse(readFileSync(path.join(f.local, 'package.json'), 'utf8')).version, '0.3.29')
  assert.equal(f.git(f.local, 'status', '--porcelain'), '')
  assert.equal(f.git(f.remote, 'for-each-ref', '--format=%(refname)', 'refs/tags'), 'refs/tags/v0.3.29')
})

test('rejects dirty working tree, non-main branch, or non-increasing version', (t) => {
  const f = gitFixture(t)
  writeFileSync(path.join(f.local, 'package.json'), '{"version":"0.3.30"}\n')
  assert.throws(
    () => execFileSync(execPath, [script, 'release', '--dry-run'], { cwd: f.local, env: f.gitEnv, stdio: 'pipe' }),
    /工作树干净/,
  )
  f.git(f.local, 'checkout', '--', 'package.json')

  assert.throws(
    () =>
      execFileSync(execPath, [script, 'release', '0.3.29', '--dry-run'], {
        cwd: f.local,
        env: f.gitEnv,
        stdio: 'pipe',
      }),
    /必须高于当前版本/,
  )

  f.git(f.local, 'checkout', '-b', 'temp-branch')
  assert.throws(
    () => execFileSync(execPath, [script, 'release', '--dry-run'], { cwd: f.local, env: f.gitEnv, stdio: 'pipe' }),
    /必须在 main 分支上执行/,
  )
})

test('loadReleaseEnv loads ignored .env.release.local and blocks tracked secret files', (t) => {
  const f = gitFixture(t)
  writeFileSync(
    path.join(f.local, '.env.release.local'),
    'KEY_ALIAS=joymanga\nANDROID_CERT_SHA256=AA:BB:' + '00'.repeat(30) + '\n',
  )
  const targetEnv = { ...f.gitEnv }
  delete targetEnv.KEY_ALIAS
  delete targetEnv.ANDROID_CERT_SHA256
  const loaded = loadReleaseEnv(f.local, targetEnv)
  assert.equal(loaded.loaded, true)
  assert.equal(targetEnv.KEY_ALIAS, 'joymanga')
  assert.equal(normalizeCertSha256(targetEnv.ANDROID_CERT_SHA256), 'aabb' + '00'.repeat(30))

  // Force-add secret file to simulate accidental git add -f
  f.git(f.local, 'add', '-f', '.env.release.local')
  assert.throws(() => loadReleaseEnv(f.local, targetEnv), /敏感凭据或签名文件被 Git 跟踪/)
})

test('publisher identity rejects github-actions[bot] token before any repository writes', async (t) => {
  const f = gitFixture(t)
  const requests = []
  const server = createServer((request, response) => {
    requests.push({ method: request.method, url: request.url })
    response
      .writeHead(200, { 'Content-Type': 'application/json' })
      .end(JSON.stringify({ login: 'github-actions[bot]', id: 41898282 }))
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(() => server.close())
  const address = `http://127.0.0.1:${server.address().port}`
  await assert.rejects(
    () =>
      execFileAsync(execPath, [script, 'check-publisher'], {
        cwd: f.local,
        env: { ...f.gitEnv, GH_TOKEN: 'synthetic-token', GITHUB_API_URL: address, NO_PROXY: '127.0.0.1' },
      }),
    /发布令牌必须属于维护者 Beyondoooars/,
  )
  assert.deepEqual(requests, [{ method: 'GET', url: '/user' }])
})

test('refresh-contributors toggles default branch and cleans up temporary remote branch', async (t) => {
  const f = gitFixture(t)
  f.git(f.local, 'config', 'remote.origin.fetch', '+refs/heads/*:refs/remotes/origin/*')
  // Allow fetch from local bare repo while keeping github.com URL check satisfied via pushurl/insteadOf
  const bareUrl = f.remote.replace(/\\/g, '/')
  f.git(f.local, 'config', `url.${bareUrl}.insteadOf`, 'git@github.com:Beyondoooars/JoyManga.git')

  const calls = []
  const server = createServer(async (request, response) => {
    const chunks = []
    for await (const chunk of request) chunks.push(chunk)
    const body = chunks.length ? JSON.parse(chunks.map((c) => c.toString()).join('')) : null
    calls.push({ method: request.method, url: request.url, body })
    if (request.url === '/user') {
      response
        .writeHead(200, { 'Content-Type': 'application/json' })
        .end(JSON.stringify({ login: 'Beyondoooars', id: 101119019 }))
    } else if (request.url === '/repos/Beyondoooars/JoyManga' && request.method === 'PATCH') {
      response
        .writeHead(200, { 'Content-Type': 'application/json' })
        .end(JSON.stringify({ default_branch: body.default_branch }))
    } else if (request.url === '/repos/Beyondoooars/JoyManga/stats/contributors') {
      response.writeHead(202).end()
    } else {
      response.writeHead(404).end()
    }
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(() => server.close())
  const address = `http://127.0.0.1:${server.address().port}`

  await execFileAsync(execPath, [script, 'refresh-contributors'], {
    cwd: f.local,
    env: { ...f.gitEnv, GH_TOKEN: 'owner-token', GITHUB_API_URL: address, NO_PROXY: '127.0.0.1' },
  })

  assert.deepEqual(
    calls.map((c) => [c.method, c.url, c.body?.default_branch]),
    [
      ['GET', '/user', undefined],
      ['PATCH', '/repos/Beyondoooars/JoyManga', 'temp-contributors-refresh'],
      ['PATCH', '/repos/Beyondoooars/JoyManga', 'main'],
      ['GET', '/repos/Beyondoooars/JoyManga/stats/contributors', undefined],
    ],
  )
  // Temporary branch must be cleaned up on remote
  assert.equal(f.git(f.remote, 'for-each-ref', '--format=%(refname)', 'refs/heads'), 'refs/heads/main')
})

test('rejects unknown CLI flags or invalid command-flag combinations before doing any work', (t) => {
  const f = gitFixture(t)
  assert.throws(
    () =>
      execFileSync(execPath, [script, 'release', 'patch', '--dryrun'], { cwd: f.local, env: f.gitEnv, stdio: 'pipe' }),
    /不支持的命令行参数：--dryrun/,
  )
  assert.throws(
    () => execFileSync(execPath, [script, 'pack', '--tests'], { cwd: f.local, env: f.gitEnv, stdio: 'pipe' }),
    /不支持的命令行参数：--tests/,
  )
  assert.throws(
    () => execFileSync(execPath, [script, 'release', '--test'], { cwd: f.local, env: f.gitEnv, stdio: 'pipe' }),
    /命令行参数组合无效/,
  )
})

test('checkoutVersion rejects mismatched README.md version badge before releasing', (t) => {
  const f = gitFixture(t)
  writeFileSync(
    path.join(f.local, 'README.md'),
    '<img src="https://img.shields.io/badge/Version-v0.3.28-ff69b4.svg" alt="Version 0.3.28" />\n',
  )
  f.git(f.local, 'add', 'README.md')
  f.git(f.local, 'commit', '-m', 'docs: mismatched badge')

  assert.throws(
    () =>
      execFileSync(execPath, [script, 'release', 'patch', '--dry-run'], { cwd: f.local, env: f.gitEnv, stdio: 'pipe' }),
    /README\.md 的版本徽章不一致/,
  )

  writeFileSync(
    path.join(f.local, 'README.md'),
    '<img src="https://img.shields.io/badge/Version-v0.3.29-ff69b4.svg" alt="Version 0.3.29" />\n',
  )
  f.git(f.local, 'add', 'README.md')
  f.git(f.local, 'commit', '-m', 'docs: align badge')

  const stdout = execFileSync(execPath, [script, 'release', 'patch', '--dry-run'], {
    cwd: f.local,
    env: f.gitEnv,
    encoding: 'utf8',
  })
  assert.match(stdout, /0\.3\.29 -> 0\.3\.30/)
})
