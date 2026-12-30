const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { collectDiagnostics, formatDiagnostics } = require('../dist/main/diagnostics.js')

function input(root, profilePids) {
  return {
    version: '0.4.17',
    electron: '44.3.0',
    node: '22',
    chrome: '158',
    userData: path.dirname(root),
    profilesRoot: root,
    browser: { name: 'Chrome', version: '158', exePath: 'C:\\Chrome\\chrome.exe' },
    config: {
      sharedSession: true,
      layout: '1',
      hibernateBackground: false,
      keepBackgroundActive: true,
      paneCleanup: true,
      paneCleanupDelayMin: 10,
      cacheCleanup: 'auto',
    },
    profilePids,
  }
}

test('collectDiagnostics reports os_crypt and cookie health without cookie values', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'aiquad-diag-'))
  const root = path.join(dir, 'profiles')
  const shared = path.join(root, 'shared')
  try {
    fs.mkdirSync(path.join(shared, 'Default', 'Network'), { recursive: true })
    fs.writeFileSync(path.join(shared, 'Local State'), JSON.stringify({ os_crypt: { encrypted_key: 'SUPER_SECRET_VALUE_123' } }), 'utf8')
    fs.writeFileSync(path.join(shared, 'Default', 'Network', 'Cookies'), 'not-a-real-db', 'utf8')
    fs.writeFileSync(path.join(shared, 'Default', 'Preferences'), '{}', 'utf8')
    const report = collectDiagnostics(input(root, () => [123]))
    assert.equal(report.profiles.length, 1)
    assert.equal(report.profiles[0].hasOsCrypt, true)
    assert.equal(report.profiles[0].cookiesExists, true)
    assert.deepEqual(report.profiles[0].browserPids, [123])
    const text = formatDiagnostics(report)
    assert.match(text, /os_crypt=true/)
    assert.doesNotMatch(text, /SUPER_SECRET_VALUE_123/)
  }
  finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('collectDiagnostics warns on invalid Local State', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'aiquad-diag-'))
  const root = path.join(dir, 'profiles')
  const shared = path.join(root, 'shared')
  try {
    fs.mkdirSync(path.join(shared, 'Default', 'Network'), { recursive: true })
    fs.writeFileSync(path.join(shared, 'Local State'), '{ broken', 'utf8')
    fs.writeFileSync(path.join(shared, 'Default', 'Network', 'Cookies'), '', 'utf8')
    const report = collectDiagnostics(input(root))
    assert.equal(report.profiles[0].localStateOk, false)
    assert.ok(report.notes.some((n) => n.includes('Local State')))
  }
  finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})