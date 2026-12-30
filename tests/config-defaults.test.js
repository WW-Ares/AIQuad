const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { ConfigStore, defaultConfig } = require('../dist/main/config.js')

test('defaultConfig keeps background active for backwards-compatible behavior', () => {
  const cfg = defaultConfig()
  assert.equal(cfg.keepBackgroundActive, true)
  assert.equal(cfg.sharedSession, true)
  assert.equal(cfg.hibernateBackground, false)
})

test('old config without keepBackgroundActive defaults to true', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'aiquad-config-'))
  try {
    fs.writeFileSync(path.join(dir, 'config.json'), JSON.stringify({
      version: 8,
      layout: '1',
      panes: [
        { id: 'p1', aiId: 'chatgpt' },
        { id: 'p2', aiId: 'gemini' },
        { id: 'p3', aiId: 'deepseek' },
        { id: 'p4', aiId: 'doubao' },
      ],
    }), 'utf8')
    const store = new ConfigStore(dir)
    assert.equal(store.get().keepBackgroundActive, true)
  }
  finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('keepBackgroundActive false survives normalize', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'aiquad-config-'))
  try {
    fs.writeFileSync(path.join(dir, 'config.json'), JSON.stringify({
      version: 8,
      keepBackgroundActive: false,
    }), 'utf8')
    const store = new ConfigStore(dir)
    assert.equal(store.get().keepBackgroundActive, false)
  }
  finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})