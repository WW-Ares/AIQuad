const test = require('node:test')
const assert = require('node:assert/strict')
const w32 = require('../dist/main/win32.js')

test('listProcesses includes the current node process', () => {
  const list = w32.listProcesses()
  assert.ok(Array.isArray(list))
  assert.ok(list.length > 0, 'process list should not be empty')
  const me = list.find((p) => p.pid === process.pid)
  assert.ok(me, `current pid ${process.pid} should be in snapshot`)
  assert.match(me.exe, /^(node|electron)\.exe$/i)
})