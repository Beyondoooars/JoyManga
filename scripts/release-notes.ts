import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import process, { type ProcessEnv } from 'node:process'
import { versionParts } from './bump-version.ts'

/**
 * 生成 Release 正文：把上一个版本 tag 到本次发布之间的提交，自动整理为：
 * 1. 面向用户的分类更新简介（「新功能 / 修复 / 优化 / 其他」）
 * 2. 本次包含的 Commit 明细列表（短哈希 + 提交标题）与版本对比链接
 *
 * 用法：node scripts/release-notes.ts <版本号> [输出文件]
 */

const SECTIONS: ReadonlyArray<{ title: string; types: readonly string[] }> = [
  { title: '新功能', types: ['feat'] },
  { title: '修复', types: ['fix', 'hotfix'] },
  { title: '优化', types: ['perf', 'refactor', 'style', 'build'] },
  { title: '其他', types: ['chore', 'docs', 'ci', 'test', 'revert'] },
]

export interface PreviousRelease {
  tag: string
  commit: string
}

export interface CommitEntry {
  shortSha: string
  subject: string
}

export interface ReleaseNotesResult {
  markdown: string
  from: PreviousRelease | null
  commits: CommitEntry[]
}

function describe(subject: string): string {
  return subject.replace(/^[a-z]+(?:\([^)]*\))?!?:\s*/i, '').trim()
}

function typeOf(subject: string): string {
  const match = subject.match(/^([a-z]+)(?:\([^)]*\))?!?:/i)
  return match ? match[1].toLowerCase() : ''
}

function isReleaseBumpCommit(subject: string): boolean {
  return /^chore(?:\(release\))?:\s*发布\s*v\d+\.\d+\.\d+/i.test(subject)
}

/** 旧发布标签保留原提交，改写作者后按相同文件树和提交说明找到主线副本。 */
export function findPreviousRelease(
  rootDir: string,
  targetVersion: string,
  { headRef = 'HEAD', gitEnv = process.env }: { headRef?: string; gitEnv?: ProcessEnv } = {},
): PreviousRelease | null {
  const current = versionParts(targetVersion)
  const git = (args: readonly string[]): string =>
    execFileSync('git', args, { cwd: rootDir, env: gitEnv, encoding: 'utf8' }).trim()

  const rawHistory = git(['log', '--first-parent', '--format=%H%x09%T%x09%s', headRef])
  if (!rawHistory) return null
  const history = rawHistory.split('\n').map((line) => line.split('\t', 3))
  const byCommit = new Set(history.map(([commit]) => commit))
  const rawTags = git(['tag', '--list', 'v*', '--sort=-version:refname'])
  if (!rawTags) return null

  for (const tag of rawTags.split('\n').filter(Boolean)) {
    if (!/^v(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/.test(tag)) continue
    const [major, minor, patch] = versionParts(tag.slice(1))
    const order = major - current[0] || minor - current[1] || patch - current[2]
    if (order >= 0) continue
    const [commit, tree, subject] = git(['show', '-s', '--format=%H%x09%T%x09%s', `refs/tags/${tag}^{commit}`]).split(
      '\t',
      3,
    )
    if (byCommit.has(commit)) return { tag, commit }
    const equivalent = history.find(
      ([, candidateTree, candidateSubject]) => candidateTree === tree && candidateSubject === subject,
    )
    if (equivalent) return { tag, commit: equivalent[0] }
  }
  return null
}

export function generateReleaseNotes(
  rootDir: string,
  rawVersion: string,
  {
    repository = 'Beyondoooars/JoyManga',
    headRef = 'HEAD',
    gitEnv = process.env,
  }: { repository?: string; headRef?: string; gitEnv?: ProcessEnv } = {},
): ReleaseNotesResult {
  const version = String(rawVersion || '')
    .trim()
    .replace(/^v/, '')
  versionParts(version)
  const git = (args: readonly string[]): string =>
    execFileSync('git', args, { cwd: rootDir, env: gitEnv, encoding: 'utf8' }).trim()

  const from = findPreviousRelease(rootDir, version, { headRef, gitEnv })
  const range = from ? [`${from.commit}..${headRef}`] : [headRef, '--max-count=20']
  const logOutput = git(['log', ...range, '--no-merges', '--pretty=format:%h%x09%s'])
  const commits: CommitEntry[] = logOutput
    ? logOutput
        .split('\n')
        .map((line) => line.trim())
        .filter(Boolean)
        .map((line) => {
          const [shortSha, ...rest] = line.split('\t')
          return { shortSha, subject: rest.join('\t').trim() }
        })
        .filter((entry) => Boolean(entry.subject) && !isReleaseBumpCommit(entry.subject))
    : []

  const grouped = new Map<string, string[]>(SECTIONS.map((section) => [section.title, []]))
  const seen = new Set<string>()

  for (const { subject } of commits) {
    const text = describe(subject)
    if (!text || seen.has(text)) continue
    seen.add(text)
    const type = typeOf(subject)
    const section = SECTIONS.find((item) => item.types.includes(type))
    grouped.get(section ? section.title : '其他')?.push(text)
  }

  const lines: string[] = []
  for (const section of SECTIONS) {
    const items = grouped.get(section.title) ?? []
    if (!items.length) continue
    lines.push(`### ${section.title}`, '')
    for (const item of items.slice(0, 30)) lines.push(`* ${item}`)
    lines.push('')
  }

  if (!lines.length) {
    lines.push('本次发布以构建与发布流程调整为主。', '')
  }

  if (commits.length) {
    lines.push('### 提交记录', '')
    for (const { shortSha, subject } of commits.slice(0, 40)) {
      lines.push(`* \`${shortSha}\` ${subject}`)
    }
    lines.push('')
  }

  if (repository) {
    if (from) {
      lines.push(`**Full Changelog**: https://github.com/${repository}/compare/${from.tag}...v${version}`, '')
    } else {
      lines.push(`**Full Changelog**: https://github.com/${repository}/commits/v${version}`, '')
    }
  }

  return {
    markdown: lines.join('\n').trimEnd() + '\n',
    from,
    commits,
  }
}

if (import.meta.main) {
  const rootDir = process.cwd()
  const version = (process.argv[2] || '').trim().replace(/^v/, '')
  const outPath = path.resolve(rootDir, process.argv[3] || 'release-notes.md')
  const { markdown, from } = generateReleaseNotes(rootDir, version)
  fs.mkdirSync(path.dirname(outPath), { recursive: true })
  fs.writeFileSync(outPath, markdown, 'utf8')
  console.log(
    `[release-notes] 已生成 ${outPath}${from ? `（对比 ${from.tag}，${from.commit.slice(0, 12)}）` : '（无历史 tag，取最近提交）'}`,
  )
}
