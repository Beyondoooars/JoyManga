import { Buffer } from 'node:buffer'
import { spawn, type CommonSpawnOptions, type ChildProcess } from 'node:child_process'
import process, { type ProcessEnv, type WritableOutput } from 'node:process'

export interface ResolvedSpawnSpec {
  file: string
  args: string[]
  windowsVerbatimArguments: boolean
}

export function quoteWindowsCmdArg(arg: string): string {
  if (arg.length > 0 && !/[\s"&()<>^|%]/.test(arg)) {
    return arg
  }
  const escaped = arg
    .replace(/(\\*)"/g, '$1$1\\"')
    .replace(/(\\*)$/, '$1$1')
    .replace(/%/g, '%%')
  return `"${escaped}"`
}

/**
 * Windows 下非 .exe/.com 程序（如 pnpm.cmd、gradlew.bat、apksigner.bat）直接通过
 * cmd.exe /d /s /c "<已转义命令>" + windowsVerbatimArguments 启动，不传 shell: true，
 * 彻底消除 Node 26 DEP0190 告警并安全处理含空格路径（如 C:\Users\Guan Fangzhen\...）。
 */
export function resolveWindowsSpawn(
  program: string,
  args: readonly string[],
  platform: string = process.platform,
  comSpec: string = process.env.ComSpec || 'cmd.exe',
): ResolvedSpawnSpec {
  if (platform !== 'win32' || /\.(exe|com)$/i.test(program)) {
    return { file: program, args: [...args], windowsVerbatimArguments: false }
  }
  const commandLine = [quoteWindowsCmdArg(program), ...args.map(quoteWindowsCmdArg)].join(' ')
  return {
    file: comSpec,
    args: ['/d', '/s', '/c', `"${commandLine}"`],
    windowsVerbatimArguments: true,
  }
}

export interface RunResult {
  code: number
  output: string
}

export type SpawnFunction = (command: string, args: readonly string[], options?: CommonSpawnOptions) => ChildProcess

export interface CreateRunOptions {
  spawnFn?: SpawnFunction
  stdout?: WritableOutput
  stderr?: WritableOutput
  env?: ProcessEnv
  platform?: string
}

export function createRun({
  spawnFn = spawn,
  stdout = process.stdout,
  stderr = process.stderr,
  env = process.env,
  platform = process.platform,
}: CreateRunOptions = {}): (program: string, args: readonly string[], cwd?: string) => Promise<RunResult> {
  return function run(program: string, args: readonly string[], cwd?: string): Promise<RunResult> {
    return new Promise((resolve, reject) => {
      const limit = 4 * 1024 * 1024
      const chunks: Buffer[] = []
      let length = 0
      const resolved = resolveWindowsSpawn(program, args, platform, env.ComSpec || process.env.ComSpec || 'cmd.exe')
      const child = spawnFn(resolved.file, resolved.args, {
        cwd,
        env,
        windowsHide: true,
        windowsVerbatimArguments: resolved.windowsVerbatimArguments,
        stdio: ['inherit', 'pipe', 'pipe'],
      })
      // 只保留最后 4MB，边收边丢，避免长构建日志反复拼接整串（O(n²)）。
      const record =
        (stream: WritableOutput) =>
        (chunk: Buffer): void => {
          stream.write(chunk)
          chunks.push(chunk)
          length += chunk.length
          while (length > limit && chunks.length > 0) {
            const excess = length - limit
            if (chunks[0].length <= excess) {
              const removed = chunks.shift()
              if (removed) length -= removed.length
            } else {
              chunks[0] = chunks[0].subarray(excess)
              length -= excess
            }
          }
        }
      child.stdout.on('data', record(stdout))
      child.stderr.on('data', record(stderr))
      child.on('error', reject)
      child.on('close', (code) =>
        resolve({
          code: code ?? 1,
          output: Buffer.concat(chunks).toString('utf8'),
        }),
      )
    })
  }
}
