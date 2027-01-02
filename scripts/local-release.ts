import { Buffer } from 'node:buffer'
import { execFileSync, spawnSync, type CommonSpawnOptions } from 'node:child_process'
import { createHash } from 'node:crypto'
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { resolveAndroidToolchain } from './android-toolchain.ts'
import { androidVersionCode, compareSemver, nextVersion, updateVersion } from './bump-version.ts'
import {
  hasReleaseSigningCredentials,
  keystorePath,
  loadReleaseEnv,
  requireReleaseSigningCredentials,
} from './release-env.ts'
import { generateReleaseNotes } from './release-notes.ts'
import { resolveWindowsSpawn } from './run-command.ts'
import { checkApkFile } from './verify-android-apk.ts'

const root = process.cwd()
const publisher = { login: 'Beyondoooars', id: 101119019 }
const expectedRepository = 'Beyondoooars/JoyManga'
const versionFiles = [
  'package.json',
  'README.md',
  'src-tauri/tauri.conf.json',
  'src-tauri/Cargo.toml',
  'src-tauri/Cargo.lock',
]
const shaPattern = /^[0-9a-f]{40}$/
const digestPattern = /^sha256:[0-9a-f]{64}$/

const rawArgs = process.argv.slice(2)
const flags = new Set(rawArgs.filter((arg) => arg.startsWith('--')))
const positional = rawArgs.filter((arg) => !arg.startsWith('--'))
const command = positional[0] || 'release'
const input = positional[1] || 'patch'

const isDryRun = flags.has('--dry-run')
const isTestBuild = flags.has('--test')
const skipChecks = flags.has('--skip-checks')

const allowedFlags = new Set(['--dry-run', '--test', '--skip-checks'])
const unknownFlags = [...flags].filter((flag) => !allowedFlags.has(flag))
if (unknownFlags.length > 0) {
  throw new Error(`不支持的命令行参数：${unknownFlags.join(', ')}（仅允许 --dry-run、--test、--skip-checks）`)
}
if (
  (command === 'release' && (positional.length > 2 || isTestBuild)) ||
  (command !== 'release' && positional.length > 1) ||
  (command !== 'pack' && isTestBuild) ||
  (command !== 'release' && isDryRun)
) {
  throw new Error(
    '命令行参数组合无效。用法：node scripts/local-release.ts <pack [--test] | push | release [patch|minor|major|X.Y.Z|retry] [--dry-run] | check-publisher | refresh-contributors>',
  )
}

interface HttpStatusError extends Error {
  status?: number
}

interface GithubUser {
  login?: string
  id?: number
}

interface GithubReleaseAsset {
  name: string
  state?: string
  digest?: string
  label?: string | null
  uploader?: GithubUser
}

interface GithubRelease {
  id: number
  tag_name: string
  target_commitish: string
  name?: string
  body?: string
  draft: boolean
  prerelease: boolean
  html_url: string
  upload_url: string
  author?: GithubUser
}

type GithubApiCaller = (endpoint: string, method?: string, data?: unknown) => Promise<unknown>

function runOutput(program: string, args: readonly string[], options: CommonSpawnOptions = {}): string {
  const spec = resolveWindowsSpawn(program, args)
  return execFileSync(spec.file, spec.args, {
    cwd: root,
    encoding: 'utf8',
    windowsVerbatimArguments: spec.windowsVerbatimArguments,
    stdio: ['ignore', 'pipe', 'pipe'],
    ...options,
  }).trim()
}

function runInherit(program: string, args: readonly string[], options: CommonSpawnOptions = {}): void {
  const spec = resolveWindowsSpawn(program, args)
  execFileSync(spec.file, spec.args, {
    cwd: root,
    windowsVerbatimArguments: spec.windowsVerbatimArguments,
    stdio: 'inherit',
    ...options,
  })
}

function git(args: readonly string[], options: CommonSpawnOptions = {}): string {
  const out = execFileSync('git', args, {
    cwd: root,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
    ...options,
  })
  return (out ?? '').trim()
}

function isAncestor(older: string, newer: string): boolean {
  const result = spawnSync('git', ['merge-base', '--is-ancestor', older, newer], { cwd: root })
  if (result.status === 0) return true
  if (result.status === 1) return false
  throw new Error('无法校验 Git 提交祖先关系', { cause: result.error })
}

function remoteRepository(): string {
  const url = git(['config', '--get', 'remote.origin.url']).replace(/\.git$/, '')
  const match = url.match(/github\.com[:/]([^/]+\/[^/]+)$/i)
  if (!match) throw new Error('origin 必须指向 GitHub 仓库')
  return match[1]
}

function ensureExpectedRepo(): string {
  const repository = remoteRepository()
  if (repository !== expectedRepository) {
    throw new Error(`本地发布只允许 ${expectedRepository}，当前为 ${repository}`)
  }
  return repository
}

function ensureMainBranchAndCleanTree(): void {
  const branch = spawnSync('git', ['symbolic-ref', '--quiet', 'HEAD'], { cwd: root, encoding: 'utf8' })
  if (branch.status !== 0 || branch.stdout.trim() !== 'refs/heads/main') {
    throw new Error('本地打包推送与发布必须在 main 分支上执行')
  }
  if (git(['status', '--porcelain'])) {
    throw new Error('要求工作树干净，请先提交或清理未跟踪修改')
  }
}

function checkoutVersion(): { version: string; code: number } {
  const pkgPath = path.join(root, 'package.json')
  const version = (JSON.parse(readFileSync(pkgPath, 'utf8')) as { version: string }).version
  const code = androidVersionCode(version)

  const tauriConfPath = path.join(root, 'src-tauri/tauri.conf.json')
  if (
    existsSync(tauriConfPath) &&
    (JSON.parse(readFileSync(tauriConfPath, 'utf8')) as { version?: string }).version !== version
  ) {
    throw new Error('package.json 与 src-tauri/tauri.conf.json 的版本号不一致')
  }

  const cargoTomlPath = path.join(root, 'src-tauri/Cargo.toml')
  if (
    existsSync(cargoTomlPath) &&
    readFileSync(cargoTomlPath, 'utf8').match(/^version = "([^"]+)"/m)?.[1] !== version
  ) {
    throw new Error('package.json 与 src-tauri/Cargo.toml 的版本号不一致')
  }

  const cargoLockPath = path.join(root, 'src-tauri/Cargo.lock')
  if (
    existsSync(cargoLockPath) &&
    readFileSync(cargoLockPath, 'utf8').match(/^name = "joymanga"\r?\nversion = "([^"]+)"/m)?.[1] !== version
  ) {
    throw new Error('package.json 与 src-tauri/Cargo.lock 的版本号不一致')
  }

  const readmePath = path.join(root, 'README.md')
  if (existsSync(readmePath)) {
    const readme = readFileSync(readmePath, 'utf8')
    const badgeVersion = readme.match(/Version-v([0-9]+\.[0-9]+\.[0-9]+)-/)?.[1]
    const altVersion = readme.match(/alt="Version ([0-9]+\.[0-9]+\.[0-9]+)"/)?.[1]
    if ((badgeVersion && badgeVersion !== version) || (altVersion && altVersion !== version)) {
      throw new Error('package.json 与 README.md 的版本徽章不一致')
    }
  }

  return { version, code }
}

function parseLsRemoteTagTarget(raw: string, tag: string, peeled: string): string | undefined {
  if (!raw) return undefined
  const refs = new Map(
    raw
      .split('\n')
      .filter(Boolean)
      .map((line): [string, string] => {
        const [sha, ref] = line.split('\t')
        return [ref, sha]
      }),
  )
  return refs.get(peeled) ?? refs.get(tag)
}

function remoteTagTarget(version: string): string | undefined {
  const tag = `refs/tags/v${version}`
  const peeled = `${tag}^{}`
  const raw = git(['ls-remote', 'origin', tag, peeled])
  return parseLsRemoteTagTarget(raw, tag, peeled)
}

function remoteTagTargetSafe(version: string): string | undefined {
  const tag = `refs/tags/v${version}`
  const peeled = `${tag}^{}`
  const res = spawnSync('git', ['ls-remote', 'origin', tag, peeled], { cwd: root, encoding: 'utf8' })
  if (res.status !== 0) return undefined
  return parseLsRemoteTagTarget((res.stdout ?? '').trim(), tag, peeled)
}

function localTagExists(version: string): boolean {
  const res = spawnSync('git', ['rev-parse', '--verify', '--quiet', `refs/tags/v${version}`], { cwd: root })
  return res.status === 0
}

function jdkTool(name: string): string {
  const exe = process.platform === 'win32' ? `${name}.exe` : name
  return process.env.JAVA_HOME ? path.join(process.env.JAVA_HOME, 'bin', exe) : exe
}

function verifyKeystoreBeforeBuild(): { keystore: string; certSha256: string } {
  const { keystore, certSha256 } = requireReleaseSigningCredentials(root, process.env)
  const keytool = jdkTool('keytool')

  let out: string
  try {
    out = execFileSync(
      keytool,
      [
        '-list',
        '-v',
        '-keystore',
        keystore,
        '-alias',
        process.env.KEY_ALIAS ?? '',
        '-storepass:env',
        'KEYSTORE_PASSWORD',
      ],
      { cwd: root, env: process.env, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] },
    )
  } catch (error) {
    const stderr =
      typeof error === 'object' && error !== null && 'stderr' in error
        ? (error as { stderr?: Buffer | string }).stderr
        : undefined
    const detail =
      (Buffer.isBuffer(stderr) ? stderr.toString('utf8') : stderr)?.trim() ||
      (error instanceof Error ? error.message : String(error))
    throw new Error(
      `签名证书或密码预检失败（请核对 .env.release.local 中的 KEYSTORE_PASSWORD 与 KEY_ALIAS）：${detail}`,
      {
        cause: error,
      },
    )
  }

  const actual = out
    .match(/SHA256:\s*([0-9A-Fa-f:]+)/)?.[1]
    ?.replace(/:/g, '')
    .toLowerCase()
  if (!actual || actual !== certSha256) {
    throw new Error(`本地 release.keystore 证书指纹（${actual || '未知'}）与 ANDROID_CERT_SHA256 不一致`)
  }
  return { keystore, certSha256 }
}

function runPreflightChecks(): void {
  console.log('[local-release] 1/2 运行前端、校验脚本与主机 Rust 全量门禁 (pnpm check)...')
  runInherit('pnpm', ['check'])

  console.log('[local-release] 2/2 运行 Android ARM64 目标 Clippy 检查...')
  const { env } = resolveAndroidToolchain(process.env)
  runInherit(
    'cargo',
    ['clippy', '--manifest-path', 'src-tauri/Cargo.toml', '--target', 'aarch64-linux-android', '--', '-D', 'warnings'],
    { env },
  )
}

function runAndroidJvmUnitTests(): void {
  console.log('[local-release] 运行 Android Kotlin JVM 单元测试...')
  const { env } = resolveAndroidToolchain(process.env)
  const gradlew = process.platform === 'win32' ? 'gradlew.bat' : './gradlew'
  runInherit(gradlew, [':app:testArm64DebugUnitTest', '-Pkotlin.incremental=false', '--no-daemon'], {
    cwd: path.join(root, 'src-tauri', 'gen', 'android'),
    env,
  })
}

function buildLocalApk(version: string, { testMode = false }: { testMode?: boolean } = {}): string {
  const buildEnv = {
    ...process.env,
    APP_VERSION_NAME: version,
    APP_VERSION_CODE: String(androidVersionCode(version)),
  }
  if (testMode) {
    runInherit('pnpm', ['build:android:test'], { env: buildEnv })
    const debugApk = path.join(root, 'src-tauri/gen/android/app/build/outputs/apk/arm64/debug/app-arm64-debug.apk')
    if (!existsSync(debugApk)) throw new Error('未找到测试构建产物 app-arm64-debug.apk')
    return debugApk
  }

  requireReleaseSigningCredentials(root, buildEnv)
  runInherit('pnpm', ['build:android'], { env: buildEnv })
  const directory = path.join(root, 'src-tauri/gen/android/app/build/outputs/apk')
  const apks: string[] = []
  function visit(current: string): void {
    if (!existsSync(current)) return
    for (const entry of readdirSync(current, { withFileTypes: true })) {
      const candidate = path.join(current, entry.name)
      if (entry.isDirectory()) visit(candidate)
      else if (
        entry.name.toLowerCase().endsWith('.apk') &&
        entry.name.toLowerCase().includes('release') &&
        !entry.name.toLowerCase().includes('unsigned')
      ) {
        apks.push(candidate)
      }
    }
  }
  visit(directory)
  if (apks.length !== 1) throw new Error(`期望唯一的已签名 Release APK，实际找到 ${apks.length} 个`)
  const expectedPath = path.join(directory, 'arm64/release/app-arm64-release.apk')
  if (realpathSync(apks[0]) !== realpathSync(expectedPath)) {
    throw new Error('签名 APK 路径不是预期的 arm64/release/app-arm64-release.apk')
  }
  return apks[0]
}

function verifyAndCollectApk(
  apkPath: string,
  version: string,
  { testMode = false }: { testMode?: boolean } = {},
): { artifact: string; outName: string; digest: string } {
  const { buildToolsDir } = resolveAndroidToolchain(process.env)
  const tool = (name: string): string =>
    path.join(buildToolsDir, process.platform === 'win32' ? `${name}${name === 'apksigner' ? '.bat' : '.exe'}` : name)

  checkApkFile(apkPath)

  if (!testMode) {
    const { certSha256 } = requireReleaseSigningCredentials(root, process.env)
    const apksignerJar = path.join(buildToolsDir, 'lib', 'apksigner.jar')
    const javaBin = jdkTool('java')
    const signature = existsSync(apksignerJar)
      ? runOutput(javaBin, ['-jar', apksignerJar, 'verify', '--print-certs', apkPath])
      : runOutput(tool('apksigner'), ['verify', '--print-certs', apkPath])
    const actual = signature
      .match(/Signer #1 certificate SHA-256 digest:\s*([0-9a-f:]+)/i)?.[1]
      ?.replace(/:/g, '')
      .toLowerCase()
    if (!actual || actual !== certSha256) {
      throw new Error('APK 签名证书 SHA-256 摘要与 ANDROID_CERT_SHA256 不符')
    }
  }

  runInherit(tool('zipalign'), ['-c', '-P', '16', '-v', '4', apkPath])

  const badging = runOutput(tool('aapt'), ['dump', 'badging', apkPath])
  const expectedCode = androidVersionCode(version)
  if (!badging.includes(`package: name='com.joymanga.app' versionCode='${expectedCode}' versionName='${version}'`)) {
    throw new Error(`APK 包元数据不匹配（期望 com.joymanga.app v${version} / code ${expectedCode}）`)
  }
  if (!/^native-code:\s*'arm64-v8a'\s*$/m.test(badging)) {
    throw new Error('APK 原生库架构异常（必须且仅允许 arm64-v8a）')
  }

  const outDir = path.join(root, 'dist-apk')
  mkdirSync(outDir, { recursive: true })
  const outName = testMode ? 'joymanga-arm64-v8a-test.apk' : 'joymanga-arm64-v8a.apk'
  const artifact = path.join(outDir, outName)
  copyFileSync(apkPath, artifact)
  const hex = createHash('sha256').update(readFileSync(artifact)).digest('hex')
  const digest = `sha256:${hex}`
  writeFileSync(path.join(outDir, 'SHA256SUMS'), `${hex}  ${outName}\n`, 'utf8')
  console.log(`[local-release] ✓ APK 校验通过并已归集至 dist-apk/${outName} (${digest})`)
  return { artifact, outName, digest }
}

function receipt(target: string, buildStamp: string, digest: string): string {
  // 中间字段保持纯十进制数字，100% 向下兼容已安装 v0.3.29 及旧版手机端更新弹窗的正则剥离
  return `<!-- JoyManga Android ${target} ${buildStamp} ${digest} -->`
}

function readReceipt(body: string | undefined): { target: string; buildStamp: string; digest: string } | null {
  const lines = (body ?? '').split(/\r?\n/).filter((line) => line.startsWith('<!-- JoyManga Android '))
  if (!lines.length) return null
  const match = /^<!-- JoyManga Android ([0-9a-f]{40}) (\d+) (sha256:[0-9a-f]{64}) -->$/.exec(lines[0])
  if (lines.length !== 1 || !match) throw new Error('已有 Release 的源码归属标记格式不符')
  return { target: match[1], buildStamp: match[2], digest: match[3] }
}

function githubApi(repository: string): GithubApiCaller {
  const token = process.env.GH_TOKEN || process.env.GITHUB_TOKEN
  if (!token) throw new Error('访问 GitHub API 需要配置 GH_TOKEN（请在 .env.release.local 中填写）')
  const apiRoot = process.env.GITHUB_API_URL || 'https://api.github.com'
  const base = `${apiRoot}/repos/${repository}`
  const expectedOrigin = new URL(apiRoot).origin

  return async (endpoint: string, method = 'GET', data?: unknown): Promise<unknown> => {
    const upload = Buffer.isBuffer(data)
    const url = endpoint.startsWith('http') ? endpoint : base + endpoint
    if (!upload && new URL(url).origin !== expectedOrigin) {
      throw new Error('拒绝将发布请求发送到非预期主机')
    }
    const bodyPayload: BodyInit | undefined = upload
      ? (data as unknown as BodyInit)
      : data === undefined
        ? undefined
        : JSON.stringify(data)
    const response = await fetch(url, {
      method,
      headers: {
        Accept: 'application/vnd.github+json',
        Authorization: `Bearer ${token}`,
        ...(data !== undefined
          ? { 'Content-Type': upload ? 'application/vnd.android.package-archive' : 'application/json' }
          : {}),
      },
      body: bodyPayload,
      redirect: 'error',
      signal: AbortSignal.timeout(upload ? 300_000 : 30_000),
    })
    if (response.status === 204 || (response.status === 404 && endpoint === '/releases/latest')) return null
    if (response.status === 202) return { accepted: true }
    if (!response.ok) {
      const detail = response.headers.get('content-type')?.includes('json')
        ? ((await response.json()) as { message?: string }).message
        : response.statusText
      const err: HttpStatusError = new Error(
        `GitHub API ${method} ${endpoint} 失败 (HTTP ${response.status})：${detail}`,
      )
      err.status = response.status
      throw err
    }
    return response.json()
  }
}

async function* paginate<T>(api: GithubApiCaller, endpoint: string): AsyncGenerator<T> {
  for (let page = 1; ; page++) {
    const items = await api(`${endpoint}?per_page=100&page=${page}`)
    if (!Array.isArray(items)) throw new Error('GitHub 分页响应不是数组')
    yield* items as T[]
    if (items.length < 100) return
  }
}

async function publisherApi(repository: string): Promise<GithubApiCaller> {
  const api = githubApi(repository)
  const apiRoot = process.env.GITHUB_API_URL || 'https://api.github.com'
  const user = (await api(`${apiRoot}/user`)) as GithubUser | null
  if (user?.login !== publisher.login || user.id !== publisher.id) {
    throw new Error(`发布令牌必须属于维护者 ${publisher.login} (id=${publisher.id})，当前为 ${user?.login || '未知'}`)
  }
  return api
}

function createVersionCommit(source: string, version: string, buildStamp: string): string {
  const existingFiles = versionFiles.filter((file) => existsSync(path.join(root, file)))
  git(['add', '--', ...existingFiles])
  const tree = git(['write-tree'])
  const authorIdentity = `${publisher.id}+${publisher.login}@users.noreply.github.com`
  return git(
    [
      '-c',
      'commit.gpgSign=false',
      'commit-tree',
      tree,
      '-p',
      source,
      '-m',
      `chore: 发布 v${version}`,
      '-m',
      `Release-Version: ${version}\nRelease-Build: ${buildStamp}`,
    ],
    {
      env: {
        ...process.env,
        GIT_AUTHOR_NAME: publisher.login,
        GIT_AUTHOR_EMAIL: authorIdentity,
        GIT_COMMITTER_NAME: publisher.login,
        GIT_COMMITTER_EMAIL: authorIdentity,
      },
    },
  )
}

function verifyReleaseAsset(
  asset: GithubReleaseAsset | null,
  target: string,
  buildStamp: string,
  digest: string,
  release: GithubRelease,
): void {
  if (
    !asset ||
    asset.name !== 'joymanga-arm64-v8a.apk' ||
    asset.state !== 'uploaded' ||
    !asset.digest ||
    !digestPattern.test(asset.digest)
  ) {
    throw new Error('远端 APK 资产的名称、上传状态或摘要不合法')
  }
  const record = readReceipt(release.body)
  if (
    !record ||
    asset.label ||
    record.target !== target ||
    record.digest !== asset.digest ||
    asset.digest !== digest ||
    (release.draft && record.buildStamp !== buildStamp) ||
    (release.draft && (asset.uploader?.login !== publisher.login || asset.uploader?.id !== publisher.id))
  ) {
    throw new Error('远端已有 APK 的源码归属、上传者或 SHA-256 摘要不符，拒绝覆盖')
  }
}

async function publishToGithub({
  api,
  remoteMain,
  target,
  version,
  buildStamp,
  apkPath,
  digest,
  notes,
  needsGitPush,
}: {
  api: GithubApiCaller
  remoteMain: string
  target: string
  version: string
  buildStamp: string
  apkPath: string
  digest: string
  notes: string
  needsGitPush: boolean
}): Promise<string> {
  const tag = `v${version}`
  if (needsGitPush) {
    const createdLocalTag = !localTagExists(version)
    if (createdLocalTag) {
      git(['tag', tag, target])
    }
    try {
      git(
        [
          'push',
          '--atomic',
          '--no-follow-tags',
          `--force-with-lease=refs/heads/main:${remoteMain}`,
          `--force-with-lease=refs/tags/${tag}:`,
          'origin',
          `${target}:refs/heads/main`,
          `refs/tags/${tag}:refs/tags/${tag}`,
        ],
        { env: { ...process.env, SKIP_CHECK: '1' }, stdio: 'inherit' },
      )
    } catch (error) {
      if (createdLocalTag && !remoteTagTargetSafe(version)) {
        spawnSync('git', ['tag', '-d', tag], { cwd: root })
      }
      throw error
    }
  }

  if (remoteTagTarget(version) !== target) {
    throw new Error(`远端标签 ${tag} 未指向预期的版本提交 ${target}`)
  }

  let release: GithubRelease | null = null
  for await (const existing of paginate<GithubRelease>(api, '/releases')) {
    if (existing.tag_name !== tag) continue
    if (release) throw new Error(`远端存在多条 ${tag} Release 记录`)
    release = existing
  }

  const marker = receipt(target, buildStamp, digest)
  if (release) {
    const record = readReceipt(release.body)
    if (
      release.prerelease ||
      (shaPattern.test(release.target_commitish) && release.target_commitish !== target) ||
      (release.draft &&
        (release.author?.login !== publisher.login ||
          release.author?.id !== publisher.id ||
          record?.target !== target ||
          record?.buildStamp !== buildStamp))
    ) {
      throw new Error(`已有 Release ${tag} 的源码归属不符，拒绝覆盖`)
    }
  }

  if (!release) {
    release = (await api('/releases', 'POST', {
      tag_name: tag,
      target_commitish: target,
      name: `JoyManga ${tag}`,
      body: marker,
      draft: true,
      prerelease: false,
    })) as GithubRelease
  } else if (release.draft && release.body !== marker) {
    release = (await api(`/releases/${release.id}`, 'PATCH', {
      target_commitish: target,
      body: marker,
    })) as GithubRelease
  }

  let asset: GithubReleaseAsset | null = null
  for await (const existing of paginate<GithubReleaseAsset>(api, `/releases/${release.id}/assets`)) {
    if (!existing.name.toLowerCase().endsWith('.apk')) continue
    if (asset) throw new Error(`Release ${tag} 包含多个 APK 附件`)
    asset = existing
  }
  if (asset) verifyReleaseAsset(asset, target, buildStamp, digest, release)

  if (!release.draft) {
    if (!asset) throw new Error(`已公开的 Release ${tag} 缺少 APK 附件`)
    console.log(`[local-release] 已核验现有 Release ${tag} 与 APK 摘要一致`)
    return release.html_url
  }

  if (!asset) {
    console.log(`[local-release] 正在上传 joymanga-arm64-v8a.apk 至 Release ${tag} 草稿...`)
    const uploadUrl = new URL(release.upload_url.split('{')[0])
    uploadUrl.search = new URLSearchParams({ name: 'joymanga-arm64-v8a.apk' }).toString()
    asset = (await api(uploadUrl.href, 'POST', readFileSync(apkPath))) as GithubReleaseAsset
    verifyReleaseAsset(asset, target, buildStamp, digest, release)
  }

  const latest = (await api('/releases/latest')) as GithubRelease | null
  const makeLatest = !latest || compareSemver(version, latest.tag_name.replace(/^v/, '')) > 0
  const fullBody = `${notes.trimEnd()}\n\n${marker}`
  const published = (await api(`/releases/${release.id}`, 'PATCH', {
    target_commitish: target,
    name: `JoyManga ${tag}`,
    body: fullBody,
    draft: false,
    prerelease: false,
    make_latest: String(makeLatest),
  })) as GithubRelease

  if (
    published.draft ||
    published.prerelease ||
    published.author?.login !== publisher.login ||
    published.author?.id !== publisher.id ||
    published.tag_name !== tag
  ) {
    throw new Error('公开后的 Release 状态校验未通过')
  }
  if (remoteTagTarget(version) !== target) {
    throw new Error(`发布后复核失败：远端标签 ${tag} 不再指向 ${target}`)
  }
  return published.html_url
}

async function handleCheckPublisher(): Promise<void> {
  const repository = ensureExpectedRepo()
  loadReleaseEnv(root)
  const ks = keystorePath(root)
  if (hasReleaseSigningCredentials(root)) {
    verifyKeystoreBeforeBuild()
    console.log('[local-release] ✓ 本地正式签名证书密码、别名与 SHA-256 指纹核验通过')
  } else if (existsSync(ks) && process.env.KEYSTORE_PASSWORD?.trim()) {
    const keytool = jdkTool('keytool')
    const out = execFileSync(keytool, ['-list', '-v', '-keystore', ks, '-storepass:env', 'KEYSTORE_PASSWORD'], {
      cwd: root,
      env: process.env,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    const aliases = [...out.matchAll(/^Alias name:\s*(.+)$/gm)].map((m) => m[1].trim())
    const digests = [...out.matchAll(/SHA256:\s*([0-9A-Fa-f:]+)/g)].map((m) => m[1].replace(/:/g, '').toLowerCase())
    console.log(`[local-release] 已读取 release.keystore 信息，请补充填入 .env.release.local：`)
    if (aliases.length) console.log(`  KEY_ALIAS=${aliases.join(' / ')}`)
    if (digests.length) console.log(`  ANDROID_CERT_SHA256=${digests[0]}`)
  } else {
    console.log(
      '[local-release] 提示：尚未在 .env.release.local 填写 KEYSTORE_PASSWORD（仅校验 GitHub 发布者身份与推送通道）',
    )
  }
  await publisherApi(repository)
  git(['push', '--dry-run', '--no-verify', '--no-follow-tags', 'origin', 'HEAD:refs/heads/main'])
  console.log(`[local-release] ✓ 已验证 ${publisher.login} 发布身份与 GitHub 推送权限`)
}

function handlePack(): void {
  loadReleaseEnv(root)
  const { version } = checkoutVersion()
  if (!isTestBuild) {
    verifyKeystoreBeforeBuild()
  }
  if (!skipChecks) {
    runPreflightChecks()
  }
  const builtApk = buildLocalApk(version, { testMode: isTestBuild })
  runAndroidJvmUnitTests()
  const verified = verifyAndCollectApk(builtApk, version, { testMode: isTestBuild })
  const head = git(['rev-parse', 'HEAD'])
  writeFileSync(
    path.join(root, 'dist-apk', 'build-info.txt'),
    `mode=${isTestBuild ? 'test-debug-signed' : 'release-signed'}\nversion=${version}\ncommit=${head}\ndigest=${verified.digest}\n`,
    'utf8',
  )
  console.log(`[local-release] 🎉 本地打包与校验全部完成：${verified.artifact}`)
}

function handlePushMain(): void {
  ensureExpectedRepo()
  loadReleaseEnv(root)
  ensureMainBranchAndCleanTree()
  checkoutVersion()

  git(['fetch', '--no-tags', 'origin', 'refs/heads/main'])
  const remoteMain = git(['rev-parse', 'FETCH_HEAD'])
  const head = git(['rev-parse', 'HEAD'])
  if (remoteMain === head) {
    console.log('[local-release] origin/main 已与本地 main 完全一致，无需推送')
    return
  }
  if (!isAncestor(remoteMain, head)) {
    throw new Error('origin/main 包含本地尚未合并的提交，请先执行 git pull --rebase origin main')
  }
  if (!skipChecks) {
    runPreflightChecks()
  }
  git(
    ['push', '--no-follow-tags', `--force-with-lease=refs/heads/main:${remoteMain}`, 'origin', 'HEAD:refs/heads/main'],
    {
      env: { ...process.env, SKIP_CHECK: '1' },
      stdio: 'inherit',
    },
  )
  console.log(`[local-release] ✓ 已将 main (${head.slice(0, 7)}) 推送至 GitHub`)
}

async function handleRelease(): Promise<void> {
  const repository = ensureExpectedRepo()
  loadReleaseEnv(root)
  ensureMainBranchAndCleanTree()

  const isRetry = input === 'retry' || shaPattern.test(input)
  if (!isRetry) {
    const current = checkoutVersion()
    const targetVersion = nextVersion(current.version, input)
    if (compareSemver(targetVersion, current.version) <= 0) {
      throw new Error(`新版本号 ${targetVersion} 必须高于当前版本 ${current.version}`)
    }
    const targetCode = androidVersionCode(targetVersion)
    const { markdown: previewNotes } = generateReleaseNotes(root, targetVersion, { repository })

    console.log(`本地发布计划：${current.version} -> ${targetVersion} (versionCode: ${targetCode})`)
    if (isDryRun) {
      console.log('\n--- 自动生成的 Release 简介与 Commit 预览 ---\n')
      console.log(previewNotes.trimEnd())
      return
    }

    if (localTagExists(targetVersion) || remoteTagTarget(targetVersion)) {
      throw new Error(`标签 v${targetVersion} 已存在，拒绝覆盖历史版本`)
    }

    verifyKeystoreBeforeBuild()
    const api = await publisherApi(repository)
    const latest = (await api('/releases/latest')) as GithubRelease | null
    if (latest && compareSemver(targetVersion, latest.tag_name.replace(/^v/, '')) <= 0) {
      throw new Error(`目标版本 v${targetVersion} 必须高于线上最新 Release ${latest.tag_name}`)
    }

    git(['fetch', '--no-tags', 'origin', 'refs/heads/main'])
    const remoteMain = git(['rev-parse', 'FETCH_HEAD'])
    const source = git(['rev-parse', 'HEAD^{commit}'])
    if (!isAncestor(remoteMain, source)) {
      throw new Error('origin/main 已前进或发生分叉，请先同步远端 main 后再发布')
    }

    if (!skipChecks) {
      runPreflightChecks()
    }

    const buildStamp = String(Date.now())
    let target: string
    let verified: { artifact: string; outName: string; digest: string }
    let notes: string

    try {
      updateVersion(root, targetVersion, { updateReadme: true })
      checkoutVersion()
      target = createVersionCommit(source, targetVersion, buildStamp)
      git(['reset', '--hard', target])

      notes = generateReleaseNotes(root, targetVersion, { repository, headRef: target }).markdown
      const outDir = path.join(root, 'dist-apk')
      mkdirSync(outDir, { recursive: true })
      writeFileSync(path.join(outDir, 'release-notes.md'), notes, 'utf8')

      const builtApk = buildLocalApk(targetVersion, { testMode: false })
      runAndroidJvmUnitTests()
      verified = verifyAndCollectApk(builtApk, targetVersion, { testMode: false })
      writeFileSync(
        path.join(outDir, 'build-info.txt'),
        `version=${targetVersion}\nsource=${source}\nversion_commit=${target}\nbuild_tree=${git(['write-tree'])}\nbuild_stamp=${buildStamp}\ndigest=${verified.digest}\n`,
        'utf8',
      )
    } catch (error) {
      console.error('[local-release] 推送前打包或校验失败，正在自动回滚本地未推送的版本提交...')
      git(['reset', '--hard', source])
      updateVersion(root, current.version, { updateReadme: false })
      git(['reset', '--hard', source])
      throw error
    }

    const url = await publishToGithub({
      api,
      remoteMain,
      target,
      version: targetVersion,
      buildStamp,
      apkPath: verified.artifact,
      digest: verified.digest,
      notes,
      needsGitPush: true,
    })
    console.log(`[local-release] 🎉 已正式发布 Release：${url}`)
    return
  }

  // 重试本地已创建的版本提交（兼容 git push 网络中断补推与 Release 附件断点续传两种恢复场景）
  const target = git(['rev-parse', 'HEAD^{commit}'])
  if (shaPattern.test(input) && input !== target) {
    throw new Error('重试指定的提交 SHA 必须是当前 main 的 HEAD 提交')
  }
  const version = git(['show', '-s', '--format=%(trailers:key=Release-Version,valueonly)', target]).trim()
  const buildStamp = git(['show', '-s', '--format=%(trailers:key=Release-Build,valueonly)', target]).trim()
  if (!version || !/^\d+$/.test(buildStamp)) {
    throw new Error('当前 HEAD 不是带有 Release-Version 与 Release-Build 标记的本地发布提交，无法执行 retry')
  }
  if (checkoutVersion().version !== version) {
    throw new Error('HEAD 提交标记的版本号与工作区版本文件不一致')
  }

  git(['fetch', '--no-tags', 'origin', 'refs/heads/main'])
  const remoteMain = git(['rev-parse', 'FETCH_HEAD'])
  const remoteTag = remoteTagTarget(version)
  const alreadyPushed = isAncestor(target, remoteMain) && remoteTag === target
  const pendingPush = !alreadyPushed && isAncestor(remoteMain, target) && (!remoteTag || remoteTag === target)
  if (!alreadyPushed && !pendingPush) {
    throw new Error('retry 仅用于本地版本提交尚未推送远端、或已推送远端但 Release 上传未完成的恢复场景')
  }

  verifyKeystoreBeforeBuild()
  const api = await publisherApi(repository)
  const existingArtifact = path.join(root, 'dist-apk', 'joymanga-arm64-v8a.apk')
  const apkToVerify = existsSync(existingArtifact) ? existingArtifact : buildLocalApk(version, { testMode: false })
  const verified = verifyAndCollectApk(apkToVerify, version, { testMode: false })
  const notes = generateReleaseNotes(root, version, { repository, headRef: target }).markdown
  writeFileSync(path.join(root, 'dist-apk', 'release-notes.md'), notes, 'utf8')

  const url = await publishToGithub({
    api,
    remoteMain,
    target,
    version,
    buildStamp,
    apkPath: verified.artifact,
    digest: verified.digest,
    notes,
    needsGitPush: pendingPush,
  })
  console.log(`[local-release] 🎉 重试发布完成：${url}`)
}

async function handleRefreshContributors(): Promise<void> {
  const repository = ensureExpectedRepo()
  loadReleaseEnv(root)
  const api = await publisherApi(repository)

  git(['fetch', '--no-tags', 'origin', 'refs/heads/main'])
  const remoteMain = git(['rev-parse', 'FETCH_HEAD'])
  const botCommits = git(['log', remoteMain, '--author=github-actions', '--oneline'])
  if (botCommits) {
    throw new Error(`远端 main 分支仍存在 github-actions 提交：\n${botCommits}`)
  }

  const tempBranch = 'temp-contributors-refresh'
  console.log(`[local-release] 推送临时分支 ${tempBranch} (${remoteMain.slice(0, 7)}) 以触发 GitHub 贡献者缓存刷新...`)
  git(['push', '--no-verify', '--no-follow-tags', 'origin', `${remoteMain}:refs/heads/${tempBranch}`])

  let switched = false
  try {
    await api('', 'PATCH', { default_branch: tempBranch })
    switched = true
    await new Promise((resolve) => setTimeout(resolve, 1500))
    await api('', 'PATCH', { default_branch: 'main' })
    switched = false
    await api('/stats/contributors')
    console.log(
      '[local-release] ✓ 已完成默认分支切换刷新并触发 GitHub 后台重算贡献者列表（网页侧边栏通常在几分钟内更新）',
    )
  } catch (error) {
    const status =
      typeof error === 'object' && error !== null && 'status' in error ? (error as HttpStatusError).status : undefined
    if (status === 403 || status === 404) {
      console.warn(
        '[local-release] 当前 GH_TOKEN 未授予 Administration: Read and write 权限，无法通过 API 自动切换默认分支。\n' +
          '请在 GitHub 网页仓库 Settings -> General -> Default branch 中，先将默认分支临时切到其他分支再切回 main，或为令牌补充 Administration 权限后重跑本命令。',
      )
    } else {
      throw error
    }
  } finally {
    if (switched) {
      await api('', 'PATCH', { default_branch: 'main' }).catch((restoreError: unknown) => {
        console.error(
          '[local-release] 警告：自动切回默认分支 main 失败，请立即在 GitHub Settings 中切回 main：',
          restoreError,
        )
      })
    }
    spawnSync('git', ['push', '--no-verify', 'origin', '--delete', tempBranch], { cwd: root, stdio: 'inherit' })
  }
}

if (command === 'check-publisher') {
  await handleCheckPublisher()
} else if (command === 'pack') {
  handlePack()
} else if (command === 'push') {
  handlePushMain()
} else if (command === 'release') {
  await handleRelease()
} else if (command === 'refresh-contributors') {
  await handleRefreshContributors()
} else {
  throw new Error(
    '用法：node scripts/local-release.ts <pack [--test] | push | release [patch|minor|major|X.Y.Z|retry] [--dry-run] | check-publisher | refresh-contributors>',
  )
}
