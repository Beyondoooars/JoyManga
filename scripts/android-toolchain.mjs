import { readFileSync } from 'node:fs'
import path from 'node:path'
import { parseEnv } from 'node:util'

const { NDK_VERSION, BUILD_TOOLS_VERSION, MIN_SDK } = parseEnv(
  readFileSync(new URL('./android-toolchain.properties', import.meta.url), 'utf8'),
)

export function resolveAndroidToolchain(env = process.env) {
  const { platform } = process
  const host = { win32: 'windows-x86_64', linux: 'linux-x86_64', darwin: 'darwin-x86_64' }[platform]
  if (!host) throw new Error(`不支持的 Android 构建平台 ${platform}`)

  const windowsSdk =
    platform === 'win32' && env.LOCALAPPDATA ? path.join(env.LOCALAPPDATA, 'Android', 'Sdk') : undefined
  const sdk = env.ANDROID_HOME || env.ANDROID_SDK_ROOT || windowsSdk
  if (!sdk) throw new Error('请将 ANDROID_HOME 指向 Android SDK')

  const ndk = path.join(sdk, 'ndk', NDK_VERSION)
  let properties
  try {
    properties = readFileSync(path.join(ndk, 'source.properties'), 'utf8')
  } catch (error) {
    if (error.code !== 'ENOENT') throw error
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
