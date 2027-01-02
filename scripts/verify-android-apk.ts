/**
 * 校验 Android APK 内的 ARM64 原生共享库（lib/arm64-v8a/*.so）：
 * 1. 仅允许包含 arm64-v8a ABI（拒绝混入其他架构的 .so）；
 * 2. 每个 .so 必须是合法的 Little-Endian AArch64 ELF64 共享对象；
 * 3. 每个 PT_LOAD 段的 p_align 必须是 >= 16 KiB 的 2 的幂，且 (p_vaddr - p_offset) % p_align === 0。
 */

import { Buffer } from 'node:buffer'
import { readFileSync } from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { inflateRawSync } from 'node:zlib'

const PAGE_SIZE = 16n * 1024n
const ELF64_HEADER_SIZE = 64
const ELF64_PHDR_SIZE = 56
const PT_LOAD = 1
const ET_DYN = 3
const EM_AARCH64 = 183

const EOCD_SIG = 0x06054b50
const ZIP64_LOCATOR_SIG = 0x07064b50
const ZIP64_EOCD_SIG = 0x06064b50
const CEN_SIG = 0x02014b50
const LOC_SIG = 0x04034b50

export interface ZipEntry {
  filename: string
  compressionMethod: number
  compressedSize: number
  uncompressedSize: number
  localHeaderOffset: number
  readData(): Buffer
}

export interface VerifiedLibraryResult {
  filename: string
  loadSegments: number
}

export interface CheckApkOptions {
  log?: ((message: string) => void) | null
}

function findEocd(buf: Buffer): number {
  const minOffset = Math.max(0, buf.length - 65557)
  for (let offset = buf.length - 22; offset >= minOffset; offset--) {
    if (buf.readUInt32LE(offset) !== EOCD_SIG) continue
    const commentLen = buf.readUInt16LE(offset + 20)
    if (offset + 22 + commentLen === buf.length) return offset
  }
  throw new Error('invalid ZIP archive: End of Central Directory not found')
}

function readZip64Extra(
  extra: Buffer,
  needUncompressed: boolean,
  needCompressed: boolean,
  needOffset: boolean,
): { uncompressedSize?: number; compressedSize?: number; localHeaderOffset?: number } {
  let cursor = 0
  while (cursor + 4 <= extra.length) {
    const headerId = extra.readUInt16LE(cursor)
    const dataSize = extra.readUInt16LE(cursor + 2)
    cursor += 4
    if (cursor + dataSize > extra.length) break
    if (headerId === 0x0001) {
      let pos = cursor
      const result: { uncompressedSize?: number; compressedSize?: number; localHeaderOffset?: number } = {}
      if (needUncompressed && pos + 8 <= cursor + dataSize) {
        result.uncompressedSize = Number(extra.readBigUInt64LE(pos))
        pos += 8
      }
      if (needCompressed && pos + 8 <= cursor + dataSize) {
        result.compressedSize = Number(extra.readBigUInt64LE(pos))
        pos += 8
      }
      if (needOffset && pos + 8 <= cursor + dataSize) {
        result.localHeaderOffset = Number(extra.readBigUInt64LE(pos))
      }
      return result
    }
    cursor += dataSize
  }
  return {}
}

/**
 * 解析 ZIP Buffer，返回条目列表（懒解压内容，仅按需提取 .so）。
 */
export function readZipEntries(buf: Buffer): ZipEntry[] {
  if (!Buffer.isBuffer(buf) || buf.length < 22) {
    throw new Error('invalid ZIP archive: file too small')
  }
  const eocdOffset = findEocd(buf)
  let totalEntries = buf.readUInt16LE(eocdOffset + 10)
  let cdSize = buf.readUInt32LE(eocdOffset + 12)
  let cdOffset = buf.readUInt32LE(eocdOffset + 16)

  if (totalEntries === 0xffff || cdSize === 0xffffffff || cdOffset === 0xffffffff) {
    const locatorOffset = eocdOffset - 20
    if (locatorOffset < 0 || buf.readUInt32LE(locatorOffset) !== ZIP64_LOCATOR_SIG) {
      throw new Error('invalid ZIP64 archive: locator missing')
    }
    const zip64EocdOffset = Number(buf.readBigUInt64LE(locatorOffset + 8))
    if (
      zip64EocdOffset < 0 ||
      zip64EocdOffset + 56 > buf.length ||
      buf.readUInt32LE(zip64EocdOffset) !== ZIP64_EOCD_SIG
    ) {
      throw new Error('invalid ZIP64 archive: EOCD missing')
    }
    totalEntries = Number(buf.readBigUInt64LE(zip64EocdOffset + 32))
    cdSize = Number(buf.readBigUInt64LE(zip64EocdOffset + 40))
    cdOffset = Number(buf.readBigUInt64LE(zip64EocdOffset + 48))
  }

  if (cdOffset + cdSize > buf.length) {
    throw new Error('invalid ZIP archive: central directory out of bounds')
  }

  const entries: ZipEntry[] = []
  let cursor = cdOffset
  for (let i = 0; i < totalEntries; i++) {
    if (cursor + 46 > buf.length || buf.readUInt32LE(cursor) !== CEN_SIG) {
      throw new Error('invalid ZIP archive: corrupt central directory entry')
    }
    const compressionMethod = buf.readUInt16LE(cursor + 10)
    let compressedSize = buf.readUInt32LE(cursor + 20)
    let uncompressedSize = buf.readUInt32LE(cursor + 24)
    const nameLen = buf.readUInt16LE(cursor + 28)
    const extraLen = buf.readUInt16LE(cursor + 30)
    const commentLen = buf.readUInt16LE(cursor + 32)
    let localHeaderOffset = buf.readUInt32LE(cursor + 42)
    const nameStart = cursor + 46
    const extraStart = nameStart + nameLen
    const nextCursor = extraStart + extraLen + commentLen
    if (nextCursor > buf.length) {
      throw new Error('invalid ZIP archive: entry metadata truncated')
    }
    const filename = buf.subarray(nameStart, extraStart).toString('utf8')
    if (compressedSize === 0xffffffff || uncompressedSize === 0xffffffff || localHeaderOffset === 0xffffffff) {
      const z64 = readZip64Extra(
        buf.subarray(extraStart, extraStart + extraLen),
        uncompressedSize === 0xffffffff,
        compressedSize === 0xffffffff,
        localHeaderOffset === 0xffffffff,
      )
      if (z64.uncompressedSize !== undefined) uncompressedSize = z64.uncompressedSize
      if (z64.compressedSize !== undefined) compressedSize = z64.compressedSize
      if (z64.localHeaderOffset !== undefined) localHeaderOffset = z64.localHeaderOffset
    }

    entries.push({
      filename,
      compressionMethod,
      compressedSize,
      uncompressedSize,
      localHeaderOffset,
      readData() {
        if (localHeaderOffset + 30 > buf.length || buf.readUInt32LE(localHeaderOffset) !== LOC_SIG) {
          throw new Error(`${filename}: invalid local file header`)
        }
        const localNameLen = buf.readUInt16LE(localHeaderOffset + 26)
        const localExtraLen = buf.readUInt16LE(localHeaderOffset + 28)
        const dataStart = localHeaderOffset + 30 + localNameLen + localExtraLen
        const dataEnd = dataStart + compressedSize
        if (dataEnd > buf.length) {
          throw new Error(`${filename}: compressed payload truncated`)
        }
        const raw = buf.subarray(dataStart, dataEnd)
        if (compressionMethod === 0) return raw
        if (compressionMethod === 8) return inflateRawSync(raw)
        throw new Error(`${filename}: unsupported ZIP compression method ${compressionMethod}`)
      },
    })
    cursor = nextCursor
  }

  return entries
}

export function checkLoadSegments(library: Buffer): number {
  const size = BigInt(library.length)
  if (library.length < ELF64_HEADER_SIZE) {
    throw new Error('truncated ELF header')
  }
  const magicOk =
    library[0] === 0x7f &&
    library[1] === 0x45 &&
    library[2] === 0x4c &&
    library[3] === 0x46 &&
    library[4] === 2 && // ELFCLASS64
    library[5] === 1 && // ELFDATA2LSB
    library[6] === 1 // EV_CURRENT
  const elfType = library.readUInt16LE(16)
  const machine = library.readUInt16LE(18)
  const version = library.readUInt32LE(20)
  if (!magicOk || elfType !== ET_DYN || machine !== EM_AARCH64 || version !== 1) {
    throw new Error('expected a little-endian AArch64 shared object')
  }

  const phoff = library.readBigUInt64LE(32)
  const phentsize = library.readUInt16LE(54)
  const phnum = library.readUInt16LE(56)
  if (
    phentsize !== ELF64_PHDR_SIZE ||
    phoff < BigInt(ELF64_HEADER_SIZE) ||
    phoff + BigInt(phentsize) * BigInt(phnum) > size
  ) {
    throw new Error('invalid ELF program header table')
  }

  let count = 0
  for (let index = 0; index < phnum; index++) {
    const pos = Number(phoff + BigInt(index * phentsize))
    if (pos + ELF64_PHDR_SIZE > library.length) {
      throw new Error('truncated ELF program header')
    }
    const segmentType = library.readUInt32LE(pos)
    if (segmentType !== PT_LOAD) continue
    const offset = library.readBigUInt64LE(pos + 8)
    const vaddr = library.readBigUInt64LE(pos + 16)
    const filesz = library.readBigUInt64LE(pos + 32)
    const align = library.readBigUInt64LE(pos + 48)
    count += 1
    if (align < PAGE_SIZE || (align & (align - 1n)) !== 0n) {
      throw new Error(
        `PT_LOAD[${index}] p_align=0x${align.toString(16)}, expected a power of two >= 0x${PAGE_SIZE.toString(16)}`,
      )
    }
    const diff = vaddr >= offset ? vaddr - offset : offset - vaddr
    if (diff % align !== 0n || offset + filesz > size) {
      throw new Error(`PT_LOAD[${index}] has invalid file offset or virtual address`)
    }
  }
  if (count === 0) {
    throw new Error('no PT_LOAD segments')
  }
  return count
}

export function checkApkBuffer(buffer: Buffer, { log = console.log }: CheckApkOptions = {}): VerifiedLibraryResult[] {
  const entries = readZipEntries(buffer)
  const libraries = entries.filter(
    (entry) => entry.filename.startsWith('lib/arm64-v8a/') && entry.filename.endsWith('.so'),
  )
  if (libraries.length === 0) {
    throw new Error('no arm64 shared libraries in APK')
  }
  const unexpectedAbis = [
    ...new Set(
      entries
        .filter(
          (entry) =>
            entry.filename.startsWith('lib/') &&
            entry.filename.endsWith('.so') &&
            !entry.filename.startsWith('lib/arm64-v8a/') &&
            entry.filename.split('/').length >= 3,
        )
        .map((entry) => entry.filename.split('/')[1]),
    ),
  ].sort()
  if (unexpectedAbis.length > 0) {
    throw new Error(`unexpected non-arm64 ABI directories in APK: ${unexpectedAbis.join(', ')}`)
  }

  const results: VerifiedLibraryResult[] = []
  for (const entry of libraries) {
    const data = entry.readData()
    let count: number
    try {
      count = checkLoadSegments(data)
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error)
      throw new Error(`${entry.filename}: ${detail}`, { cause: error })
    }
    results.push({ filename: entry.filename, loadSegments: count })
    log?.(`${entry.filename}: ${count} PT_LOAD segments, aligned for 16 KiB`)
  }
  return results
}

export function checkApkFile(apkPath: string, options?: CheckApkOptions): VerifiedLibraryResult[] {
  return checkApkBuffer(readFileSync(apkPath), options)
}

const isMain = Boolean(process.argv[1]) && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
if (isMain) {
  const apkArg = process.argv[2]
  if (!apkArg) {
    console.error('usage: node scripts/verify-android-apk.ts <apk-path>')
    process.exit(1)
  }
  try {
    checkApkFile(apkArg)
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error)
    console.error(`${apkArg}: ${detail}`)
    process.exit(1)
  }
}
