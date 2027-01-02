// Ambient declarations for Node.js built-in modules used by scripts/*.ts.
// Avoids adding @types/node to frozen pnpm-lock.yaml while preserving vite.config.ts's
// @ts-expect-error directive on global `process`.

interface ImportMeta {
  readonly url: string
  readonly main?: boolean
}

declare module 'globals' {
  type GlobalMap = Record<string, boolean | 'readonly' | 'writable' | 'off'>
  const globals: {
    readonly browser: GlobalMap
    readonly node: GlobalMap
    readonly serviceworker: GlobalMap
    readonly [key: string]: GlobalMap
  }
  export default globals
}

declare module 'node:buffer' {
  export type BufferEncoding = 'utf8' | 'utf-8' | 'hex' | 'base64' | 'ascii' | 'latin1' | 'binary'

  export interface Buffer extends Uint8Array {
    writeUInt16LE(value: number, offset?: number): number
    writeUInt32LE(value: number, offset?: number): number
    writeBigUInt64LE(value: bigint, offset?: number): number
    readUInt16LE(offset?: number): number
    readUInt32LE(offset?: number): number
    readBigUInt64LE(offset?: number): bigint
    subarray(start?: number, end?: number): Buffer
    toString(encoding?: BufferEncoding, start?: number, end?: number): string
    copy(target: Uint8Array, targetStart?: number, sourceStart?: number, sourceEnd?: number): number
  }

  export interface BufferConstructor {
    alloc(size: number, fill?: number | string): Buffer
    from(data: string, encoding?: BufferEncoding): Buffer
    from(data: ArrayLike<number> | ArrayBufferView | ArrayBuffer): Buffer
    concat(list: readonly Uint8Array[], totalLength?: number): Buffer
    isBuffer(obj: unknown): obj is Buffer
  }

  export const Buffer: BufferConstructor
}

declare module 'node:process' {
  export type ProcessEnv = Record<string, string | undefined>

  export interface WritableOutput {
    write(chunk: Uint8Array | string): boolean
  }

  export interface ProcessObject {
    readonly argv: string[]
    readonly env: ProcessEnv
    readonly execPath: string
    readonly pid: number
    readonly platform: string
    readonly stdout: WritableOutput
    readonly stderr: WritableOutput
    cwd(): string
    exit(code?: number): never
  }

  export const argv: string[]
  export const env: ProcessEnv
  export const execPath: string
  export const pid: number
  export const platform: string
  export const stdout: WritableOutput
  export const stderr: WritableOutput
  export function cwd(): string
  export function exit(code?: number): never

  const process: ProcessObject
  export default process
}

declare module 'node:path' {
  export function basename(p: string, suffix?: string): string
  export function dirname(p: string): string
  export function extname(p: string): string
  export function isAbsolute(p: string): boolean
  export function join(...paths: string[]): string
  export function relative(from: string, to: string): string
  export function resolve(...paths: string[]): string
  export const sep: string
  const path: {
    basename: typeof basename
    dirname: typeof dirname
    extname: typeof extname
    isAbsolute: typeof isAbsolute
    join: typeof join
    relative: typeof relative
    resolve: typeof resolve
    sep: string
  }
  export default path
}

declare module 'node:url' {
  export function fileURLToPath(url: string | URL): string
}

declare module 'node:util' {
  export function parseEnv(content: string): Record<string, string | undefined>
  export function promisify<T extends (...args: never[]) => unknown>(fn: T): (...args: unknown[]) => Promise<unknown>
}

declare module 'node:fs' {
  import type { Buffer, BufferEncoding } from 'node:buffer'

  export interface Dirent {
    readonly name: string
    isDirectory(): boolean
    isFile(): boolean
    isSymbolicLink(): boolean
  }

  export function copyFileSync(src: string | URL, dest: string | URL, mode?: number): void
  export function existsSync(path: string | URL): boolean
  export function mkdirSync(path: string | URL, options?: { recursive?: boolean }): string | undefined
  export function readFileSync(path: string | URL): Buffer
  export function readFileSync(path: string | URL, encoding: BufferEncoding): string
  export function readdirSync(path: string | URL): string[]
  export function readdirSync(path: string | URL, options: { withFileTypes: true }): Dirent[]
  export function realpathSync(path: string | URL): string
  export function rmSync(path: string | URL, options?: { recursive?: boolean; force?: boolean }): void
  export function writeFileSync(path: string | URL, data: string | Uint8Array, encoding?: BufferEncoding): void

  const fs: {
    copyFileSync: typeof copyFileSync
    existsSync: typeof existsSync
    mkdirSync: typeof mkdirSync
    readFileSync: typeof readFileSync
    readdirSync: typeof readdirSync
    realpathSync: typeof realpathSync
    rmSync: typeof rmSync
    writeFileSync: typeof writeFileSync
  }
  export default fs
}

declare module 'node:fs/promises' {
  export interface Stats {
    isFile(): boolean
    isDirectory(): boolean
    isSymbolicLink(): boolean
  }

  export function copyFile(src: string | URL, dest: string | URL, mode?: number): Promise<void>
  export function lstat(path: string | URL): Promise<Stats>
  export function mkdir(path: string | URL, options?: { recursive?: boolean }): Promise<string | undefined>
  export function realpath(path: string | URL): Promise<string>
  export function unlink(path: string | URL): Promise<void>
}

declare module 'node:child_process' {
  import type { Buffer, BufferEncoding } from 'node:buffer'
  import type { ProcessEnv } from 'node:process'

  export type StdioOption = 'pipe' | 'ignore' | 'inherit'

  export interface CommonSpawnOptions {
    cwd?: string
    env?: ProcessEnv
    shell?: boolean | string
    stdio?: StdioOption | readonly StdioOption[]
    windowsHide?: boolean
    windowsVerbatimArguments?: boolean
  }

  export interface ReadableChunkStream {
    on(event: 'data', listener: (chunk: Buffer) => void): this
  }

  export interface ChildProcess {
    readonly stdout: ReadableChunkStream
    readonly stderr: ReadableChunkStream
    on(event: 'error', listener: (err: Error) => void): this
    on(event: 'close', listener: (code: number | null) => void): this
  }

  export interface SpawnSyncReturns<T> {
    readonly pid: number
    readonly stdout: T
    readonly stderr: T
    readonly status: number | null
    readonly signal: string | null
    readonly error?: Error
  }

  export function spawn(command: string, args: readonly string[], options?: CommonSpawnOptions): ChildProcess

  export function execFileSync(
    file: string,
    args: readonly string[],
    options: CommonSpawnOptions & { encoding: BufferEncoding },
  ): string
  export function execFileSync(file: string, args?: readonly string[], options?: CommonSpawnOptions): Buffer

  export function spawnSync(
    command: string,
    args: readonly string[],
    options: CommonSpawnOptions & { encoding: BufferEncoding },
  ): SpawnSyncReturns<string>
  export function spawnSync(
    command: string,
    args?: readonly string[],
    options?: CommonSpawnOptions,
  ): SpawnSyncReturns<Buffer>
}

declare module 'node:crypto' {
  import type { Buffer } from 'node:buffer'

  export interface Hash {
    update(data: string | Uint8Array | Buffer): Hash
    digest(encoding: 'hex' | 'base64'): string
  }

  export function createHash(algorithm: string): Hash
}

declare module 'node:zlib' {
  import type { Buffer } from 'node:buffer'

  export function inflateRawSync(buf: Buffer | Uint8Array): Buffer
  export function deflateRawSync(buf: Buffer | Uint8Array): Buffer
}
