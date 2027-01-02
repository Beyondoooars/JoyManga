import { readFileSync } from 'node:fs'
import path from 'node:path'
import process, { type ProcessEnv } from 'node:process'
import { parseEnv } from 'node:util'

const parsedToolchain = parseEnv(readFileSync(new URL('./android-toolchain.properties', import.meta.url), 'utf8'))
const NDK_VERSION = parsedToolchain.NDK_VERSION ?? ''
const BUILD_TOOLS_VERSION = parsedToolchain.BUILD_TOOLS_VERSION ?? ''
const MIN_SDK = parsedToolchain.MIN_SDK ?? '24'

export interface ResolvedAndroidToolchain {
  sdk: string
  ndk: string
  buildToolsDir: string
  env: ProcessEnv
  llvmStrip: string
}

function isErrnoWithCode(error: unknown, code: string): boolean {
  return typeof error === 'object' && error !== null && 'code' in error && (error as { code?: unknown }).code === code
}

export function resolveAndroidToolchain(env: ProcessEnv = process.env): ResolvedAndroidToolchain {
  const { platform } = process
  const hostMap: Record<string, string | undefined> = {
    win32: 'windows-x86_64',
    linux: 'linux-x86_64',
    darwin: 'darwin-x86_64',
  }
  const host = hostMap[platform]
  if (!host) throw new Error(`不支持的 Android 构建平台 ${platform}`)

  const windowsSdk =
    platform === 'win32' && env.LOCALAPPDATA ? path.join(env.LOCALAPPDATA, 'Android', 'Sdk') : undefined
  const sdk = env.ANDROID_HOME || env.ANDROID_SDK_ROOT || windowsSdk
  if (!sdk) throw new Error('请将 ANDROID_HOME 指向 Android SDK')

  const ndk = path.join(sdk, 'ndk', NDK_VERSION)
  let properties: string
  try {
    properties = readFileSync(path.join(ndk, 'source.properties'), 'utf8')
  } catch (error) {
    if (!isErrnoWithCode(error, 'ENOENT')) throw error
    throw new Error(`缺少 Android NDK ${NDK_VERSION}，请在 ${sdk} 安装 sdkmanager "ndk;${NDK_VERSION}"`, {
      cause: error,
    })
  }
  if (properties.match(/^Pkg\.Revision[ \t]*=[ \t]*(\S+)[ \t]*\r?$/m)?.[1] !== NDK_VERSION) {
    throw new Error(`Android NDK 版本与 ${NDK_VERSION} 不符，请检查 ${ndk}/source.properties`)
  }

  const llvmBin = path.join(ndk, 'toolchains', 'llvm', 'prebuilt', host, 'bin')
  const cmdExt = platform === 'win32' ? '.cmd' : ''
  const exeExt = platform === 'win32' ? '.exe' : ''
  const api = MIN_SDK || '24'
  const clang = path.join(llvmBin, `aarch64-linux-android${api}-clang${cmdExt}`)
  const clangxx = path.join(llvmBin, `aarch64-linux-android${api}-clang++${cmdExt}`)

  return {
    sdk,
    ndk,
    buildToolsDir: path.join(sdk, 'build-tools', BUILD_TOOLS_VERSION),
    env: {
      ...env,
      ANDROID_HOME: sdk,
      ANDROID_SDK_ROOT: sdk,
      NDK_HOME: ndk,
      ANDROID_NDK_HOME: ndk,
      ANDROID_NDK_ROOT: ndk,
      CC_aarch64_linux_android: clang,
      CXX_aarch64_linux_android: clangxx,
      AR_aarch64_linux_android: path.join(llvmBin, `llvm-ar${exeExt}`),
      RANLIB_aarch64_linux_android: path.join(llvmBin, `llvm-ranlib${exeExt}`),
      CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER: clang,
    },
    llvmStrip: path.join(llvmBin, `llvm-strip${exeExt}`),
  }
}
