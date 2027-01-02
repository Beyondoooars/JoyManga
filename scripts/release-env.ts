import { spawnSync } from 'node:child_process'
import { existsSync, readFileSync } from 'node:fs'
import path from 'node:path'
import process, { type ProcessEnv } from 'node:process'
import { parseEnv } from 'node:util'

const RELEASE_ENV_FILE = '.env.release.local'
const SIGNING_KEYS = ['KEYSTORE_PASSWORD', 'KEY_ALIAS', 'KEY_PASSWORD', 'ANDROID_CERT_SHA256'] as const

export function assertSecretsUntracked(rootDir: string, gitEnv: ProcessEnv = process.env): void {
  const check = spawnSync(
    'git',
    [
      'ls-files',
      '--',
      RELEASE_ENV_FILE,
      '.env',
      '.env.*',
      ':(exclude).env.release.example',
      '*.keystore',
      '*.jks',
      'src-tauri/gen/android/app/release.keystore',
    ],
    { cwd: rootDir, env: gitEnv, encoding: 'utf8' },
  )
  if (check.status === 0) {
    const tracked = (check.stdout || '').trim()
    if (tracked) {
      throw new Error(`检测到敏感凭据或签名文件被 Git 跟踪，已中止操作：${tracked.split(/\r?\n/).join(', ')}`)
    }
  }
}

export function loadReleaseEnv(
  rootDir: string,
  targetEnv: ProcessEnv = process.env,
): { loaded: boolean; filePath: string } {
  assertSecretsUntracked(rootDir, targetEnv)
  const filePath = path.join(rootDir, RELEASE_ENV_FILE)
  if (!existsSync(filePath)) return { loaded: false, filePath }
  const parsed = parseEnv(readFileSync(filePath, 'utf8'))
  for (const [key, value] of Object.entries(parsed)) {
    if ((targetEnv[key] === undefined || targetEnv[key] === '') && value !== undefined && value !== '') {
      targetEnv[key] = value
    }
  }
  return { loaded: true, filePath }
}

export function keystorePath(rootDir: string): string {
  return path.join(rootDir, 'src-tauri', 'gen', 'android', 'app', 'release.keystore')
}

export function normalizeCertSha256(raw: string | undefined | null): string {
  const cleaned = String(raw ?? '')
    .replace(/[:\s]/g, '')
    .toLowerCase()
  if (!/^[0-9a-f]{64}$/.test(cleaned)) {
    throw new Error('ANDROID_CERT_SHA256 必须是 64 位十六进制 SHA-256 指纹（支持带或不带冒号）')
  }
  return cleaned
}

export function hasReleaseSigningCredentials(rootDir: string, env: ProcessEnv = process.env): boolean {
  if (!existsSync(keystorePath(rootDir))) return false
  return SIGNING_KEYS.every((key) => Boolean(env[key]?.trim()))
}

export function requireReleaseSigningCredentials(
  rootDir: string,
  env: ProcessEnv = process.env,
): { keystore: string; certSha256: string } {
  const ks = keystorePath(rootDir)
  if (!existsSync(ks)) {
    throw new Error(`缺少正式签名证书文件：${ks}`)
  }
  const missing = SIGNING_KEYS.filter((key) => !env[key]?.trim())
  if (missing.length) {
    throw new Error(
      `缺少正式签名凭据（${missing.join(', ')}）。请将 .env.release.example 复制为 .env.release.local 并填入实际值，或使用 --test 构建调试签名测试包。`,
    )
  }
  return {
    keystore: ks,
    certSha256: normalizeCertSha256(env.ANDROID_CERT_SHA256),
  }
}
