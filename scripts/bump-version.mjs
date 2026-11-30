import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const rootDir = path.resolve(__dirname, '..')

export function versionParts(version) {
  if (typeof version !== 'string' || !/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(version)) {
    throw new Error(`无效的版本号 ${version}，需要 X.Y.Z`)
  }
  const parts = version.split('.').map(Number)
  if (!parts.every(Number.isSafeInteger)) throw new Error(`版本号超出整数范围 ${version}`)
  return parts
}

export function androidVersionCode(version) {
  const [major, minor, patch] = versionParts(version)
  const code = major * 1000000 + minor * 1000 + patch
  if (code > 2147483647) throw new Error(`Android versionCode 超出整数范围 ${version}`)
  return code
}

export function nextVersion(current, input) {
  const [major, minor, patch] = versionParts(current)
  const arg = input.trim().toLowerCase()
  if (arg === 'patch') return `${major}.${minor}.${patch + 1}`
  if (arg === 'minor') return `${major}.${minor + 1}.0`
  if (arg === 'major') return `${major + 1}.0.0`
  const version = arg.replace(/^v/, '')
  versionParts(version)
  return version
}

export function updateVersion(rootDir, targetVersion, { updateReadme = false } = {}) {
  // 1. 读取 package.json 获取当前版本
  const packageJsonPath = path.join(rootDir, 'package.json')
  const pkg = JSON.parse(fs.readFileSync(packageJsonPath, 'utf-8'))
  const currentVersion = pkg.version

  // 计算 Android versionCode: 与 Tauri CLI 保持一致（major * 1000000 + minor * 1000 + patch）
  const targetVersionCode = androidVersionCode(targetVersion)

  console.log(`[bump-version] 开始同步升级版本: v${currentVersion} -> v${targetVersion} (Android versionCode: ${targetVersionCode})`)

  // 3. 更新 package.json
  pkg.version = targetVersion
  fs.writeFileSync(packageJsonPath, JSON.stringify(pkg, null, 2) + '\n', 'utf-8')
  console.log(`  ✓ 更新 package.json: ${targetVersion}`)

  // 4. 更新 src-tauri/tauri.conf.json
  const tauriConfPath = path.join(rootDir, 'src-tauri', 'tauri.conf.json')
  if (fs.existsSync(tauriConfPath)) {
    const tauriConf = JSON.parse(fs.readFileSync(tauriConfPath, 'utf-8'))
    tauriConf.version = targetVersion
    fs.writeFileSync(tauriConfPath, JSON.stringify(tauriConf, null, 2) + '\n', 'utf-8')
    console.log(`  ✓ 更新 src-tauri/tauri.conf.json: ${targetVersion}`)
  }

  // 5. 更新 src-tauri/Cargo.toml
  const cargoTomlPath = path.join(rootDir, 'src-tauri', 'Cargo.toml')
  if (fs.existsSync(cargoTomlPath)) {
    let cargoContent = fs.readFileSync(cargoTomlPath, 'utf-8')
    cargoContent = cargoContent.replace(/^version = ".*?"/m, `version = "${targetVersion}"`)
    fs.writeFileSync(cargoTomlPath, cargoContent, 'utf-8')
    console.log(`  ✓ 更新 src-tauri/Cargo.toml: ${targetVersion}`)
  }

  // 5.1 同步 src-tauri/Cargo.lock 中本包的版本号
  // `cargo --locked`（`pnpm gen:bindings` 就带了这个参数）会校验 lock 与 Cargo.toml 是否一致，
  // 漏掉这一步会让版本升级后的 --locked 命令直接失败。
  const cargoLockPath = path.join(rootDir, 'src-tauri', 'Cargo.lock')
  if (fs.existsSync(cargoLockPath)) {
    let lockContent = fs.readFileSync(cargoLockPath, 'utf-8')
    lockContent = lockContent.replace(
      // 行尾随检出的 core.autocrlf 变化（本地 CRLF / CI LF），两种都要匹配
      /(\[\[package\]\]\r?\nname = "joymanga"\r?\nversion = ")[^"]*(")/,
      `$1${targetVersion}$2`,
    )
    fs.writeFileSync(cargoLockPath, lockContent, 'utf-8')
    console.log(`  ✓ 更新 src-tauri/Cargo.lock: ${targetVersion}`)
  }

  // 6. 更新 src-tauri/gen/android/app/tauri.properties
  const tauriPropPath = path.join(rootDir, 'src-tauri', 'gen', 'android', 'app', 'tauri.properties')
  if (fs.existsSync(tauriPropPath)) {
    let propContent = fs.readFileSync(tauriPropPath, 'utf-8')
    propContent = propContent.replace(/tauri\.android\.versionName=.*/, `tauri.android.versionName=${targetVersion}`)
    propContent = propContent.replace(/tauri\.android\.versionCode=.*/, `tauri.android.versionCode=${targetVersionCode}`)
    fs.writeFileSync(tauriPropPath, propContent, 'utf-8')
    console.log(`  ✓ 更新 src-tauri/gen/android/app/tauri.properties: versionName=${targetVersion}, versionCode=${targetVersionCode}`)
  }

  // 7. 更新 README.md 中的版本号和包名称
  const readmePath = path.join(rootDir, 'README.md')
  if (updateReadme && fs.existsSync(readmePath)) {
    let readme = fs.readFileSync(readmePath, 'utf-8')
    // 替换形如 Version-v0.2.1-ff69b4.svg
    readme = readme.replace(new RegExp(`Version-v${currentVersion.replace(/\./g, '\\.')}-`, 'g'), `Version-v${targetVersion}-`)
    // 替换形如 _v0.2.1_ 或 _0.2.1_
    readme = readme.replace(new RegExp(`_v${currentVersion.replace(/\./g, '\\.')}_`, 'g'), `_v${targetVersion}_`)
    readme = readme.replace(new RegExp(`_${currentVersion.replace(/\./g, '\\.')}_`, 'g'), `_${targetVersion}_`)
    // 替换形如 （v0.2.1）
    readme = readme.replace(new RegExp(`（v${currentVersion.replace(/\./g, '\\.')}）`, 'g'), `（v${targetVersion}）`)
    readme = readme.replace(new RegExp(`\\(v${currentVersion.replace(/\./g, '\\.')}\\)`, 'g'), `(v${targetVersion})`)
    readme = readme.replace(new RegExp(`alt="Version ${currentVersion.replace(/\./g, '\\.')}"`, 'g'), `alt="Version ${targetVersion}"`)
    fs.writeFileSync(readmePath, readme, 'utf-8')
    console.log(`  ✓ 更新 README.md`)
  }

  console.log(`\n🎉 全局版本已成功同步至 v${targetVersion}！`)
}

if (import.meta.main) {
  const current = JSON.parse(fs.readFileSync(path.join(rootDir, 'package.json'), 'utf8')).version
  updateVersion(rootDir, nextVersion(current, process.argv[2] || 'patch'), { updateReadme: true })
}
