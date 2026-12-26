import assert from 'node:assert/strict'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { platform } from 'node:process'
import { test } from 'node:test'
import { parseEnv } from 'node:util'
import { resolveAndroidToolchain } from '../scripts/android-toolchain.mjs'

const { NDK_VERSION } = parseEnv(
  readFileSync(new URL('../scripts/android-toolchain.properties', import.meta.url), 'utf8'),
)
const oldVersion = '26.3.11579264'

function temporaryDirectory(t) {
  const directory = mkdtempSync(path.join(tmpdir(), 'joymanga-sdk-'))
  t.after(() => rmSync(directory, { recursive: true }))
  return directory
}

function writeNdk(sdk, directory, version = directory) {
  const ndk = path.join(sdk, 'ndk', directory)
  mkdirSync(ndk, { recursive: true })
  writeFileSync(path.join(ndk, 'source.properties'), `Pkg.Revision = ${version}\n`)
  return ndk
}

test('selects the pinned side-by-side NDK for the build process', (t) => {
  const sdk = temporaryDirectory(t)
  const oldNdk = writeNdk(sdk, oldVersion)
  const ndk = writeNdk(sdk, NDK_VERSION)
  const environment = Object.freeze({
    ANDROID_SDK_ROOT: sdk,
    NDK_HOME: oldNdk,
    ANDROID_NDK_HOME: oldNdk,
    ANDROID_NDK_ROOT: oldNdk,
  })

  const { env, llvmStrip } = resolveAndroidToolchain(environment)
  assert.equal(env.ANDROID_HOME, sdk)
  assert.equal(env.ANDROID_SDK_ROOT, sdk)
  for (const key of ['NDK_HOME', 'ANDROID_NDK_HOME', 'ANDROID_NDK_ROOT']) {
    assert.equal(env[key], ndk)
    assert.equal(environment[key], oldNdk)
  }
  const host = { win32: 'windows-x86_64', linux: 'linux-x86_64', darwin: 'darwin-x86_64' }[platform]
  assert.equal(
    llvmStrip,
    path.join(
      ndk,
      'toolchains',
      'llvm',
      'prebuilt',
      host,
      'bin',
      platform === 'win32' ? 'llvm-strip.exe' : 'llvm-strip',
    ),
  )
})

test('rejects a missing or mismatched pinned NDK despite an older installation', (t) => {
  const sdk = temporaryDirectory(t)
  const env = { ANDROID_HOME: sdk, NDK_HOME: writeNdk(sdk, oldVersion) }
  assert.throws(() => resolveAndroidToolchain(env), /缺少 Android NDK/)
  writeNdk(sdk, NDK_VERSION, oldVersion)
  assert.throws(() => resolveAndroidToolchain(env), /Android NDK 版本与 .+ 不符/)
})

test('uses the Windows SDK under LOCALAPPDATA when SDK variables are absent', { skip: platform !== 'win32' }, (t) => {
  const localAppData = temporaryDirectory(t)
  const sdk = path.join(localAppData, 'Android', 'Sdk')
  const ndk = writeNdk(sdk, NDK_VERSION)
  assert.equal(resolveAndroidToolchain({ LOCALAPPDATA: localAppData }).env.NDK_HOME, ndk)
})
