const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const ps = require('../dist/main/profile-safety.js')

function tmpDir() {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'aiquad-profile-safety-'))
}

test('readJsonObject distinguishes missing / invalid / valid', () => {
  const dir = tmpDir()
  try {
    const missing = ps.readJsonObject(path.join(dir, 'missing.json'))
    assert.equal(missing.exists, false)
    assert.equal(missing.ok, true)

    const bad = path.join(dir, 'bad.json')
    fs.writeFileSync(bad, '{ not json', 'utf8')
    const invalid = ps.readJsonObject(bad)
    assert.equal(invalid.exists, true)
    assert.equal(invalid.ok, false)
    assert.equal(invalid.value, null)

    const good = path.join(dir, 'good.json')
    fs.writeFileSync(good, JSON.stringify({ a: 1 }), 'utf8')
    const valid = ps.readJsonObject(good)
    assert.equal(valid.ok, true)
    assert.deepEqual(valid.value, { a: 1 })
  }
  finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('mergeLocalState preserves os_crypt and unknown fields', () => {
  const input = {
    os_crypt: { encrypted_key: 'secret-key-placeholder' },
    profile: { profiles_order: ['Profile 1'] },
    unknown: { keep: true },
  }
  const out = ps.mergeLocalState(input)
  assert.strictEqual(out.os_crypt, input.os_crypt)
  assert.deepEqual(out.unknown, { keep: true })
  assert.deepEqual(out.profile.profiles_order, ['Profile 1'])
  assert.equal(out.profile.picker_shown, true)
  assert.equal(out.browser.first_run_finished, true)
  assert.equal(input.profile.picker_shown, undefined)
})

test('mergePreferences preserves unknown fields and disables translate', () => {
  const input = { foo: 1, translate: { enabled: true, keep: 2 } }
  const out = ps.mergePreferences(input)
  assert.equal(out.foo, 1)
  assert.equal(out.translate.enabled, false)
  assert.equal(out.translate.keep, 2)
  assert.equal(out.profile.exit_type, 'Normal')
})

test('writeJsonAtomic replaces target and leaves no temp file', () => {
  const dir = tmpDir()
  try {
    const file = path.join(dir, 'Local State')
    fs.writeFileSync(file, '{"old":true}', 'utf8')
    ps.writeJsonAtomic(file, { ok: true })
    assert.deepEqual(JSON.parse(fs.readFileSync(file, 'utf8')), { ok: true })
    const leftovers = fs.readdirSync(dir).filter((n) => n.endsWith('.tmp'))
    assert.deepEqual(leftovers, [])
  }
  finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('commandLineUserDataDir handles quoted and unquoted paths', () => {
  assert.equal(ps.commandLineUserDataDir('chrome.exe --user-data-dir=C:\\a\\b --new-window'), 'C:\\a\\b')
  assert.equal(ps.commandLineUserDataDir('chrome.exe --user-data-dir="C:\\a b\\c"'), 'C:\\a b\\c')
  assert.equal(ps.commandLineUserDataDir('chrome.exe --no-first-run'), null)
})

test('hasOsCrypt only accepts object-shaped os_crypt', () => {
  assert.equal(ps.hasOsCrypt({ os_crypt: { encrypted_key: 'x' } }), true)
  assert.equal(ps.hasOsCrypt({ os_crypt: null }), false)
  assert.equal(ps.hasOsCrypt({ os_crypt: [] }), false)
})