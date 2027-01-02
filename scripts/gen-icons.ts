/**
 * 生成 Android 应用图标，并清理 tauri icon 默认附带生成的无关平台资产（iOS / macOS / Windows UWP）。
 *
 * 保留最小必需集：
 * - 5 个母版输入（icon-manifest.json、app-icon.svg、android-background/foreground/monochrome.png）
 * - icon.ico（Windows 主机运行 cargo test/clippy 时 tauri-build 必需）
 * - 32x32.png（Android/Unix 编译期 tauri::generate_context! 必需的单个 PNG）
 * - src-tauri/gen/android/app/src/main/res/mipmap-*（Android 运行期图标）
 */

import { execFileSync } from 'node:child_process'
import { existsSync, rmSync } from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { resolveWindowsSpawn } from './run-command.ts'

const root = process.cwd()
const iconsDir = path.join(root, 'src-tauri', 'icons')
const spec = resolveWindowsSpawn('pnpm', [
  'exec',
  'tauri',
  'icon',
  'src-tauri/icons/icon-manifest.json',
  '-o',
  'src-tauri/icons',
])

execFileSync(spec.file, spec.args, {
  cwd: root,
  stdio: 'inherit',
  windowsVerbatimArguments: spec.windowsVerbatimArguments,
})

const unusedOutputs = [
  'ios',
  'icon.icns',
  'icon.png',
  '64x64.png',
  '128x128.png',
  '128x128@2x.png',
  'Square30x30Logo.png',
  'Square44x44Logo.png',
  'Square71x71Logo.png',
  'Square89x89Logo.png',
  'Square107x107Logo.png',
  'Square142x142Logo.png',
  'Square150x150Logo.png',
  'Square284x284Logo.png',
  'Square310x310Logo.png',
  'StoreLogo.png',
]

for (const name of unusedOutputs) {
  const target = path.join(iconsDir, name)
  if (existsSync(target)) {
    rmSync(target, { recursive: true, force: true })
  }
}

console.log('[gen:icons] 已生成 Android 图标并清理非必需平台图标资产')
