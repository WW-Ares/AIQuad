import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')

export function readVersionFile(file) {
  return fs.readFileSync(path.join(root, file), 'utf8')
}

export function releaseConfig() {
  const pkg = JSON.parse(readVersionFile('package.json'))
  const tauri = JSON.parse(readVersionFile('src-tauri/tauri.conf.json'))
  const cargo = readVersionFile('Cargo.toml')
  const cargoVersion = cargo.match(/^version\s*=\s*"([^"]+)"/m)?.[1]
  return { pkgVersion: pkg.version, tauri, cargoVersion }
}

export function checkRelease() {
  const { pkgVersion, tauri, cargoVersion } = releaseConfig()
  const errors = []
  if (!pkgVersion) errors.push('package.json 缺少 version')
  if (!cargoVersion) errors.push('Cargo.toml 缺少 workspace version')
  if (!tauri.version) errors.push('tauri.conf.json 缺少 version')
  if (pkgVersion !== tauri.version || tauri.version !== cargoVersion) {
    errors.push(`版本不一致：package=${pkgVersion} tauri=${tauri.version} cargo=${cargoVersion}`)
  }
  const licenseFile = tauri.bundle?.licenseFile
  if (!licenseFile) {
    errors.push('tauri.conf.json 缺少 bundle.licenseFile')
  } else if (!fs.existsSync(path.resolve(root, 'src-tauri', licenseFile))) {
    errors.push(`许可证文件不存在：${licenseFile}`)
  }
  if (tauri.bundle?.createUpdaterArtifacts !== true) {
    errors.push('尚未开启 bundle.createUpdaterArtifacts')
  }
  const updater = tauri.plugins?.updater
  if (!updater?.pubkey) errors.push('plugins.updater.pubkey 为空')
  const endpoints = Array.isArray(updater?.endpoints) ? updater.endpoints : []
  if (!endpoints.length || endpoints.some((url) => !url.startsWith('https://'))) {
    errors.push('plugins.updater.endpoints 必须是 HTTPS 地址')
  }
  const hook = path.join(root, 'src-tauri', 'nsis', 'installer-hooks.nsh')
  if (!fs.existsSync(hook)) errors.push('缺少 NSIS Electron 迁移清理 hook')
  if (!fs.existsSync(path.join(root, 'src', 'renderer', 'tauri-window-chrome.js'))) {
    errors.push('缺少设置窗口自绘标题栏脚本')
  }
  if (fs.existsSync(path.join(root, 'src', 'main')) || fs.existsSync(path.join(root, 'src', 'preload'))) {
    errors.push('主线仍包含 Electron 源码目录')
  }
  if (errors.length) {
    console.error('发布配置检查失败：\n- ' + errors.join('\n- '))
    process.exitCode = 1
    return { ok: false, errors, version: tauri.version }
  }
  console.log(`Release ${tauri.version} configuration OK`)
  return { ok: true, errors: [], version: tauri.version }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  checkRelease()
}