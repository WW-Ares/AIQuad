import crypto from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const cargo = fs.readFileSync(path.join(root, 'Cargo.toml'), 'utf8')
const version = cargo.match(/^version\s*=\s*"([^"]+)"/m)?.[1]
if (!version) throw new Error('Cargo.toml 缺少 workspace version')

const installer = path.join(root, 'target', 'release', 'bundle', 'nsis', `AIQuad_${version}_x64-setup.exe`)
const signatureFile = `${installer}.sig`
if (!fs.existsSync(installer)) throw new Error(`找不到安装包：${installer}`)
if (!fs.existsSync(signatureFile)) throw new Error(`找不到 updater 签名：${signatureFile}`)

const changelog = fs.readFileSync(path.join(root, 'CHANGELOG.md'), 'utf8').split(/\r?\n/)
const start = changelog.findIndex((line) => line.startsWith(`## [${version}]`))
if (start < 0) throw new Error(`CHANGELOG.md 缺少 ${version} 条目`)
let end = changelog.length
for (let i = start + 1; i < changelog.length; i++) {
  if (changelog[i].startsWith('## [')) {
    end = i
    break
  }
}
const notes = changelog.slice(start + 1, end).join('\n').trim()
const fileName = path.basename(installer)
const latest = {
  version,
  notes,
  pub_date: new Date().toISOString(),
  platforms: {
    'windows-x86_64': {
      signature: fs.readFileSync(signatureFile, 'utf8').trim(),
      url: `https://github.com/WW-Ares/AIQuad/releases/download/v${version}/${fileName}`,
    },
  },
}

const buildDir = path.join(root, 'build')
fs.mkdirSync(buildDir, { recursive: true })
const latestFile = path.join(buildDir, 'latest.json')
fs.writeFileSync(latestFile, JSON.stringify(latest, null, 2) + '\n', 'utf8')

const releaseNotes = `# AIQuad v${version}

${notes}

## 安装

- 安装版：\`${fileName}\`（Windows 10/11，NSIS）。
- 0.4.x Electron 用户需要手动安装一次 0.5.0；从 0.5.0 起应用内置 Tauri updater。
- 配置与浏览器档案继续保存在 \`%APPDATA%\\aiquad\`，覆盖安装不会删除登录态。

> 安装包未做 Authenticode 代码签名，首次运行可能触发 Windows SmartScreen。
`
const releaseNotesFile = path.join(buildDir, 'release-notes.md')
fs.writeFileSync(releaseNotesFile, releaseNotes, 'utf8')

function sha256(file) {
  return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex')
}

const checksums = [
  `${sha256(installer)}  ${fileName}`,
  `${sha256(latestFile)}  latest.json`,
  `${sha256(signatureFile)}  ${path.basename(signatureFile)}`,
].join('\n') + '\n'
fs.writeFileSync(path.join(buildDir, 'SHA256SUMS.txt'), checksums, 'utf8')
console.log(`Generated ${latestFile}`)
console.log(`Generated ${releaseNotesFile}`)
console.log(`Generated ${path.join(buildDir, 'SHA256SUMS.txt')}`)