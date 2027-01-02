import { test } from 'node:test'
import assert from 'node:assert/strict'
import { EventEmitter } from 'node:events'
import { PassThrough } from 'node:stream'
import { setImmediate } from 'node:timers'
import { createRun, quoteWindowsCmdArg, resolveWindowsSpawn } from '../scripts/run-command.ts'

test('run waits for close and retains stderr emitted after exit', async () => {
  const child = new EventEmitter()
  child.stdout = new PassThrough()
  child.stderr = new PassThrough()
  const run = createRun({
    spawnFn: () => child,
    stdout: { write: () => true },
    stderr: { write: () => true },
    env: {},
    platform: 'linux',
  })
  let settled = false
  const running = run('tool', [], '/work').then((result) => {
    settled = true
    return result
  })

  child.stdout.write('early stdout')
  child.emit('exit', 1)
  await new Promise((resolve) => setImmediate(resolve))
  assert.equal(settled, false)

  child.stderr.write('late stderr')
  child.emit('close', 1)
  const result = await running
  assert.equal(result.code, 1)
  assert.match(result.output, /early stdout[\s\S]*late stderr/)
})

test('resolveWindowsSpawn avoids shell:true on Windows while safely quoting spaced batch paths and direct .exe binaries', () => {
  const exeSpec = resolveWindowsSpawn(
    'C:\\Users\\Guan Fangzhen\\Sdk\\build-tools\\35.0.0\\zipalign.exe',
    ['-c', '-P', '16', 'D:\\My Builds\\app release.apk'],
    'win32',
    'C:\\Windows\\System32\\cmd.exe',
  )
  assert.equal(exeSpec.file, 'C:\\Users\\Guan Fangzhen\\Sdk\\build-tools\\35.0.0\\zipalign.exe')
  assert.deepEqual(exeSpec.args, ['-c', '-P', '16', 'D:\\My Builds\\app release.apk'])
  assert.equal(exeSpec.windowsVerbatimArguments, false)

  const batSpec = resolveWindowsSpawn(
    'C:\\Users\\Guan Fangzhen\\Sdk\\build-tools\\35.0.0\\apksigner.bat',
    ['verify', '--print-certs', 'D:\\My Builds\\app release 100%.apk'],
    'win32',
    'C:\\Windows\\System32\\cmd.exe',
  )
  assert.equal(batSpec.file, 'C:\\Windows\\System32\\cmd.exe')
  assert.equal(batSpec.windowsVerbatimArguments, true)
  assert.deepEqual(batSpec.args, [
    '/d',
    '/s',
    '/c',
    '""C:\\Users\\Guan Fangzhen\\Sdk\\build-tools\\35.0.0\\apksigner.bat" verify --print-certs "D:\\My Builds\\app release 100%%.apk""',
  ])
  assert.equal(quoteWindowsCmdArg('plain-flag'), 'plain-flag')
})
