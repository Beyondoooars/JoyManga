#!/usr/bin/env bash
set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/android-toolchain.properties"
sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:?Android SDK is required}}
sdkmanager=
for dir in "$sdk"/cmdline-tools/*/bin "$sdk"/tools/bin; do
  if [[ -x "$dir/sdkmanager" ]]; then
    sdkmanager="$dir/sdkmanager"
    printf '%s\n' "$dir" "$sdk/platform-tools" >> "$GITHUB_PATH"
    break
  fi
done
if [[ -z "$sdkmanager" ]]; then
  echo "sdkmanager not found in $sdk" >&2
  exit 1
fi

ndk="$sdk/ndk/$NDK_VERSION"
build_tools="$sdk/build-tools/$BUILD_TOOLS_VERSION"
packages=("ndk;$NDK_VERSION")
if [[ ${1:-} == '--build' ]]; then
  # The app compiles against SDK 35 and the Tauri Android library uses SDK 36.
  packages+=('platforms;android-35' 'platforms;android-36' "build-tools;$BUILD_TOOLS_VERSION")
fi
"$sdkmanager" --sdk_root="$sdk" --licenses < <(yes) > /dev/null
"$sdkmanager" --sdk_root="$sdk" "${packages[@]}"

if ! grep -Eq "^Pkg\.Revision[[:space:]]*=[[:space:]]*${NDK_VERSION//./\\.}[[:space:]]*$" "$ndk/source.properties"; then
  echo "Expected NDK $NDK_VERSION in $ndk" >&2
  exit 1
fi
toolchain="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"
clang="$toolchain/aarch64-linux-android$MIN_SDK-clang"
{
  echo "ANDROID_HOME=$sdk"
  echo "ANDROID_SDK_ROOT=$sdk"
  echo "NDK_HOME=$ndk"
  echo "ANDROID_NDK_HOME=$ndk"
  echo "ANDROID_NDK_ROOT=$ndk"
  echo "ANDROID_BUILD_TOOLS=$build_tools"
  echo "CC_aarch64_linux_android=$clang"
  echo "AR_aarch64_linux_android=$toolchain/llvm-ar"
  echo "RANLIB_aarch64_linux_android=$toolchain/llvm-ranlib"
  echo "CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$clang"
} >> "$GITHUB_ENV"
