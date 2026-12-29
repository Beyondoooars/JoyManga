import assert from 'node:assert/strict'
import { test } from 'node:test'
import { deflateRawSync } from 'node:zlib'
import { checkApkBuffer } from '../scripts/verify-android-apk.mjs'

function elf(segments, { machine = 183 } = {}) {
  const header = Buffer.alloc(64)
  Buffer.from([0x7f, 0x45, 0x4c, 0x46, 2, 1, 1]).copy(header, 0)
  header.writeUInt16LE(3, 16) // ET_DYN
  header.writeUInt16LE(machine, 18)
  header.writeUInt32LE(1, 20)
  header.writeBigUInt64LE(64n, 32) // e_phoff
  header.writeUInt16LE(64, 52) // e_ehsize
  header.writeUInt16LE(56, 54) // e_phentsize
  header.writeUInt16LE(segments.length, 56) // e_phnum

  const phdrs = segments.map(([segmentType, align, vaddr]) => {
    const phdr = Buffer.alloc(56)
    phdr.writeUInt32LE(segmentType, 0)
    phdr.writeUInt32LE(4, 4) // PF_R
    phdr.writeBigUInt64LE(0n, 8) // p_offset
    phdr.writeBigUInt64LE(BigInt(vaddr), 16) // p_vaddr
    phdr.writeBigUInt64LE(0n, 24)
    phdr.writeBigUInt64LE(0n, 32) // p_filesz
    phdr.writeBigUInt64LE(1n, 40) // p_memsz
    phdr.writeBigUInt64LE(BigInt(align), 48) // p_align
    return phdr
  })
  return Buffer.concat([header, ...phdrs])
}

function buildApk(entries, { compress = true } = {}) {
  const localParts = []
  const centralParts = []
  let offset = 0

  for (const [name, content] of Object.entries(entries)) {
    const nameBuf = Buffer.from(name, 'utf8')
    const raw = Buffer.isBuffer(content) ? content : Buffer.from(content)
    const payload = compress ? deflateRawSync(raw) : raw
    const method = compress ? 8 : 0

    const local = Buffer.alloc(30)
    local.writeUInt32LE(0x04034b50, 0)
    local.writeUInt16LE(20, 4)
    local.writeUInt16LE(method, 8)
    local.writeUInt32LE(payload.length, 18)
    local.writeUInt32LE(raw.length, 22)
    local.writeUInt16LE(nameBuf.length, 26)
    localParts.push(local, nameBuf, payload)

    const central = Buffer.alloc(46)
    central.writeUInt32LE(0x02014b50, 0)
    central.writeUInt16LE(20, 4)
    central.writeUInt16LE(20, 6)
    central.writeUInt16LE(method, 10)
    central.writeUInt32LE(payload.length, 20)
    central.writeUInt32LE(raw.length, 24)
    central.writeUInt16LE(nameBuf.length, 28)
    central.writeUInt32LE(offset, 42)
    centralParts.push(central, nameBuf)

    offset += local.length + nameBuf.length + payload.length
  }

  const centralDir = Buffer.concat(centralParts)
  const eocd = Buffer.alloc(22)
  eocd.writeUInt32LE(0x06054b50, 0)
  eocd.writeUInt16LE(Object.keys(entries).length, 8)
  eocd.writeUInt16LE(Object.keys(entries).length, 10)
  eocd.writeUInt32LE(centralDir.length, 12)
  eocd.writeUInt32LE(offset, 16)

  return Buffer.concat([...localParts, centralDir, eocd])
}

test('accepts all aligned arm64 libraries for both DEFLATE and STORE ZIP entries', () => {
  for (const compress of [true, false]) {
    const archive = buildApk(
      {
        'lib/arm64-v8a/libapp.so': elf([
          [1, 0x4000, 0],
          [1, 0x10000, 0x10000],
        ]),
        'lib/arm64-v8a/libdependency.so': elf([
          [4, 4, 0],
          [1, 0x4000, 0x4000],
        ]),
      },
      { compress },
    )
    const results = checkApkBuffer(archive, { log: null })
    assert.deepEqual(results, [
      { filename: 'lib/arm64-v8a/libapp.so', loadSegments: 2 },
      { filename: 'lib/arm64-v8a/libdependency.so', loadSegments: 1 },
    ])
  }
})

test('rejects under-aligned second PT_LOAD segment in second library', () => {
  const archive = buildApk({
    'lib/arm64-v8a/libapp.so': elf([[1, 0x4000, 0]]),
    'lib/arm64-v8a/libdependency.so': elf([
      [1, 0x4000, 0],
      [1, 0x1000, 0],
    ]),
  })
  assert.throws(() => checkApkBuffer(archive, { log: null }), /libdependency\.so: PT_LOAD\[1\] p_align=0x1000/)
})

test('rejects absent arm64 libraries, unexpected non-arm64 ABIs, or missing PT_LOAD segments', () => {
  assert.throws(() => checkApkBuffer(buildApk({ 'lib/x86_64/libapp.so': Buffer.alloc(0) }), { log: null }), /no arm64/)
  assert.throws(
    () =>
      checkApkBuffer(
        buildApk({
          'lib/arm64-v8a/libapp.so': elf([[1, 0x4000, 0]]),
          'lib/x86_64/libapp.so': elf([[1, 0x4000, 0]]),
        }),
        { log: null },
      ),
    /unexpected non-arm64 ABI/,
  )
  assert.throws(
    () => checkApkBuffer(buildApk({ 'lib/arm64-v8a/libapp.so': elf([[4, 4, 0]]) }), { log: null }),
    /no PT_LOAD segments/,
  )
})

test('rejects wrong architecture, truncated program header table, and invalid congruence', () => {
  const cases = [
    [elf([[1, 0x4000, 0]], { machine: 62 }), /AArch64/],
    [elf([[1, 0x4000, 0]]).subarray(0, -1), /program header table/],
    [elf([[1, 0x4000, 0x1000]]), /virtual address/],
  ]
  for (const [data, pattern] of cases) {
    assert.throws(() => checkApkBuffer(buildApk({ 'lib/arm64-v8a/libapp.so': data }), { log: null }), pattern)
  }
})
