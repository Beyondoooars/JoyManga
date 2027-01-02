import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const rootDir = path.resolve(__dirname, '..')

export type VersionTuple = [number, number, number]

export function versionParts(version: string): VersionTuple {
  if (typeof version !== 'string' || !/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(version)) {
    throw new Error(`无效的版本号 ${version}，需要 X.Y.Z`)
  }
  const parts = version.split('.').map(Number)
  if (parts.length !== 3 || !parts.every(Number.isSafeInteger)) {
    throw new Error(`版本号超出整数范围 ${version}`)
  }
  return [parts[0], parts[1], parts[2]]
}

export function compareSemver(left: string, right: string): number {
  const [aMaj, aMin, aPat] = versionParts(left)
  const [bMaj, bMin, bPat] = versionParts(right)
  return aMaj - bMaj || aMin - bMin || aPat - bPat
}

export function androidVersionCode(version: string): number {
  const [major, minor, patch] = versionParts(version)
  if (minor >= 1000 || patch >= 1000) {
    throw new Error(
      `版本号 ${version} 的次版本号或修订号不能达到 1000（避免 Android versionCode 进位碰撞），请进位升级`,
    )
  }
  const code = major * 1000000 + minor * 1000 + patch
  if (code <= 0 || code > 2147483647) throw new Error(`Android versionCode 超出有效整数范围 ${version}`)
  return code
}

export function nextVersion(current: string, input: string): string {
  const [major, minor, patch] = versionParts(current)
  const arg = input.trim().toLowerCase()
  let candidate: string
  if (arg === 'patch') candidate = `${major}.${minor}.${patch + 1}`
  else if (arg === 'minor') candidate = `${major}.${minor + 1}.0`
  else if (arg === 'major') candidate = `${major + 1}.0.0`
  else candidate = arg.replace(/^v/, '')
  androidVersionCode(candidate)
  return candidate
}

export function updateVersion(
  targetRootDir: string,
  targetVersion: string,
  { updateReadme = false }: { updateReadme?: boolean } = {},
): void {
  const packageJsonPath = path.join(targetRootDir, 'package.json')
  const pkg = JSON.parse(fs.readFileSync(packageJsonPath, 'utf-8')) as { version: string }
  const currentVersion = pkg.version
  const targetVersionCode = androidVersionCode(targetVersion)

  console.log(
    `[bump-version] 开始同步升级版本: v${currentVersion} -> v${targetVersion} (Android versionCode: ${targetVersionCode})`,
  )

  pkg.version = targetVersion
  fs.writeFileSync(packageJsonPath, JSON.stringify(pkg, null, 2) + '\n', 'utf-8')
  console.log(`  ✓ 更新 package.json: ${targetVersion}`)

  const tauriConfPath = path.join(targetRootDir, 'src-tauri', 'tauri.conf.json')
  if (fs.existsSync(tauriConfPath)) {
    const tauriConf = JSON.parse(fs.readFileSync(tauriConfPath, 'utf-8')) as { version: string }
    tauriConf.version = targetVersion
    fs.writeFileSync(tauriConfPath, JSON.stringify(tauriConf, null, 2) + '\n', 'utf-8')
    console.log(`  ✓ 更新 src-tauri/tauri.conf.json: ${targetVersion}`)
  }

  const cargoTomlPath = path.join(targetRootDir, 'src-tauri', 'Cargo.toml')
  if (fs.existsSync(cargoTomlPath)) {
    let cargoContent = fs.readFileSync(cargoTomlPath, 'utf-8')
    cargoContent = cargoContent.replace(/^version = ".*?"/m, `version = "${targetVersion}"`)
    fs.writeFileSync(cargoTomlPath, cargoContent, 'utf-8')
    console.log(`  ✓ 更新 src-tauri/Cargo.toml: ${targetVersion}`)
  }

  const cargoLockPath = path.join(targetRootDir, 'src-tauri', 'Cargo.lock')
  if (fs.existsSync(cargoLockPath)) {
    let lockContent = fs.readFileSync(cargoLockPath, 'utf-8')
    lockContent = lockContent.replace(
      /(\[\[package\]\]\r?\nname = "joymanga"\r?\nversion = ")[^"]*(")/,
      `$1${targetVersion}$2`,
    )
    fs.writeFileSync(cargoLockPath, lockContent, 'utf-8')
    console.log(`  ✓ 更新 src-tauri/Cargo.lock: ${targetVersion}`)
  }

  const tauriPropPath = path.join(targetRootDir, 'src-tauri', 'gen', 'android', 'app', 'tauri.properties')
  if (fs.existsSync(tauriPropPath)) {
    let propContent = fs.readFileSync(tauriPropPath, 'utf-8')
    propContent = propContent.replace(/tauri\.android\.versionName=.*/, `tauri.android.versionName=${targetVersion}`)
    propContent = propContent.replace(
      /tauri\.android\.versionCode=.*/,
      `tauri.android.versionCode=${targetVersionCode}`,
    )
    fs.writeFileSync(tauriPropPath, propContent, 'utf-8')
    console.log(
      `  ✓ 更新 src-tauri/gen/android/app/tauri.properties: versionName=${targetVersion}, versionCode=${targetVersionCode}`,
    )
  }

  const readmePath = path.join(targetRootDir, 'README.md')
  if (updateReadme && fs.existsSync(readmePath)) {
    let readme = fs.readFileSync(readmePath, 'utf-8')
    const escaped = currentVersion.replace(/\./g, '\\.')
    readme = readme.replace(new RegExp(`Version-v${escaped}-`, 'g'), `Version-v${targetVersion}-`)
    readme = readme.replace(new RegExp(`_v${escaped}_`, 'g'), `_v${targetVersion}_`)
    readme = readme.replace(new RegExp(`_${escaped}_`, 'g'), `_${targetVersion}_`)
    readme = readme.replace(new RegExp(`（v${escaped}）`, 'g'), `（v${targetVersion}）`)
    readme = readme.replace(new RegExp(`\\(v${escaped}\\)`, 'g'), `(v${targetVersion})`)
    readme = readme.replace(new RegExp(`alt="Version ${escaped}"`, 'g'), `alt="Version ${targetVersion}"`)
    fs.writeFileSync(readmePath, readme, 'utf-8')
    console.log(`  ✓ 更新 README.md`)
  }

  console.log(`\n🎉 全局版本已成功同步至 v${targetVersion}！`)
}

if (import.meta.main) {
  const current = (JSON.parse(fs.readFileSync(path.join(rootDir, 'package.json'), 'utf8')) as { version: string })
    .version
  updateVersion(rootDir, nextVersion(current, process.argv[2] || 'patch'), { updateReadme: true })
}
