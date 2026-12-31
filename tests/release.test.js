import test from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const read = (file) => fs.readFileSync(path.join(root, file), 'utf8')

test('发布版本在 Cargo / Tauri / package.json 中保持一致', () => {
  const pkg = JSON.parse(read('package.json'))
  const tauri = JSON.parse(read('src-tauri/tauri.conf.json'))
  const cargo = read('Cargo.toml').match(/^version\s*=\s*"([^"]+)"/m)?.[1]
  assert.match(pkg.version, /^0\.5\.\d+$/)
  assert.equal(tauri.version, pkg.version)
  assert.equal(cargo, pkg.version)
})

test('主线已移除 Electron 运行时与依赖', () => {
  const pkg = JSON.parse(read('package.json'))
  const deps = { ...(pkg.dependencies || {}), ...(pkg.devDependencies || {}) }
  assert.equal(deps.electron, undefined)
  assert.equal(deps['electron-builder'], undefined)
  assert.equal(deps['electron-updater'], undefined)
  assert.equal(deps.koffi, undefined)
  assert.equal(fs.existsSync(path.join(root, 'src/main')), false)
  assert.equal(fs.existsSync(path.join(root, 'src/preload')), false)
})

test('许可证、更新签名和 NSIS 迁移 hook 已配置', () => {
  const tauri = JSON.parse(read('src-tauri/tauri.conf.json'))
  assert.equal(tauri.bundle.license, 'GPL-2.0')
  assert.equal(tauri.bundle.licenseFile, '../LICENSE')
  assert.equal(tauri.bundle.createUpdaterArtifacts, true)
  assert.ok(tauri.plugins.updater.pubkey.length > 20)
  assert.ok(tauri.plugins.updater.endpoints.every((url) => url.startsWith('https://')))
  assert.match(read('src-tauri/nsis/installer-hooks.nsh'), /Uninstall AIQuad\.exe/)
  assert.match(read('src-tauri/nsis/installer-hooks.nsh'), /RMDir \/r "\$INSTDIR\\resources"/)
})

test('渲染层桥接与设置窗口自绘标题栏文件齐全', () => {
  const bridge = read('src/renderer/bridge.js')
  assert.match(bridge, /getConfig:/)
  assert.match(bridge, /settingsWindowAction:/)
  assert.match(bridge, /classList\.add\('tauri-shell'\)/)
  const html = read('src/renderer/settings.html')
  assert.match(html, /tauri-window-chrome\.js/)
  assert.match(html, /st-win-close/)
  assert.equal(fs.existsSync(path.join(root, 'src/renderer/tauri-window-chrome.js')), true)
  const settings = read('src/renderer/settings.js')
  assert.match(settings, /Tauri 2 \/ Rust/)
  assert.doesNotMatch(settings, /Electron|koffi|electron-updater/)
})

test('Tauri 已接入 updater 插件与 Rust 更新命令', () => {
  const cargo = read('src-tauri/Cargo.toml')
  const lib = read('src-tauri/src/lib.rs')
  assert.match(cargo, /tauri-plugin-updater = "=2\.11\.0"/)
  assert.match(lib, /tauri_plugin_updater::Builder::new\(\)\.build\(\)/)
  assert.match(lib, /download_and_install/)
  assert.match(lib, /"update-status"/)
})