/**
 * 只读外壳/安装包/空闲内存基线。
 * 用法：node scripts/shell-metrics.js [--json]
 */
const fs = require('node:fs')
const path = require('node:path')
const { execFileSync } = require('node:child_process')

const root = path.join(__dirname, '..')
const json = process.argv.includes('--json')

function stat(file) {
  try { return fs.statSync(file) } catch { return null }
}

function mb(bytes) {
  return Number((bytes / 1048576).toFixed(1))
}

function glob(pattern) {
  const dir = path.dirname(pattern)
  const base = path.basename(pattern).replace(/[.+^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '.*')
  const re = new RegExp(`^${base}$`)
  try {
    return fs.readdirSync(dir).filter((n) => re.test(n)).sort().map((n) => path.join(dir, n))
  }
  catch { return [] }
}

function psJson(script) {
  try {
    const out = execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], { encoding: 'utf8' }).trim()
    return out ? JSON.parse(out) : null
  }
  catch { return null }
}

function processStats(filter) {
  const ps = `$p = Get-CimInstance Win32_Process -Filter "${filter}"; `
    + `$p = @($p); `
    + `if ($p.Count -eq 0) { '{"count":0,"wsMB":0,"privateMB":0}' } else { `
    + `[pscustomobject]@{ count=$p.Count; wsMB=[math]::Round((($p | Measure-Object WorkingSetSize -Sum).Sum)/1MB,1); privateMB=[math]::Round((($p | Measure-Object PrivatePageCount -Sum).Sum)/1MB,1) } | ConvertTo-Json -Compress }`
  return psJson(ps) || { count: 0, wsMB: 0, privateMB: 0 }
}

const setup = glob(path.join(root, 'build', 'AIQuad-Setup-*.exe')).pop() || null
const portable = glob(path.join(root, 'build', 'AIQuad-Portable-*.exe')).pop() || null
const rawExe = path.join(root, 'build', 'win-unpacked', 'AIQuad.exe')
const asar = path.join(root, 'build', 'win-unpacked', 'resources', 'app.asar')
const app = processStats("Name='AIQuad.exe'")
const aiBrowser = psJson(
  `$p = @(Get-CimInstance Win32_Process -Filter "Name='chrome.exe' or Name='msedge.exe'" | Where-Object { $_.CommandLine -like '*aiquad\\profiles*' }); `
  + `if ($p.Count -eq 0) { '{"count":0,"wsMB":0,"privateMB":0}' } else { `
  + `[pscustomobject]@{ count=$p.Count; wsMB=[math]::Round((($p | Measure-Object WorkingSetSize -Sum).Sum)/1MB,1); privateMB=[math]::Round((($p | Measure-Object PrivatePageCount -Sum).Sum)/1MB,1) } | ConvertTo-Json -Compress }`
) || { count: 0, wsMB: 0, privateMB: 0 }

const report = {
  generatedAt: new Date().toISOString(),
  installer: {
    setupBytes: stat(setup)?.size || 0,
    setupMB: setup ? mb(stat(setup).size) : 0,
    portableBytes: stat(portable)?.size || 0,
    portableMB: portable ? mb(stat(portable).size) : 0,
  },
  packaged: {
    rawExeBytes: stat(rawExe)?.size || 0,
    rawExeMB: stat(rawExe) ? mb(stat(rawExe).size) : 0,
    appAsarBytes: stat(asar)?.size || 0,
    appAsarMB: stat(asar) ? mb(stat(asar).size) : 0,
  },
  running: {
    app,
    aiBrowser,
    totalWsMB: Number((app.wsMB + aiBrowser.wsMB).toFixed(1)),
    totalPrivateMB: Number((app.privateMB + aiBrowser.privateMB).toFixed(1)),
  },
}

if (json) {
  console.log(JSON.stringify(report, null, 2))
}
else {
  console.log('AIQuad 外壳/安装包基线')
  console.log(`  安装包 Setup: ${report.installer.setupMB} MB（${report.installer.setupBytes} 字节）`)
  console.log(`  Portable:     ${report.installer.portableMB} MB（${report.installer.portableBytes} 字节）`)
  console.log(`  原始 AIQuad.exe: ${report.packaged.rawExeMB} MB；app.asar: ${report.packaged.appAsarMB} MB`)
  console.log(`  AIQuad 外壳进程: ${app.count} 个，工作集 ${app.wsMB} MB / 私有 ${app.privateMB} MB`)
  console.log(`  AI 页面 Chrome: ${aiBrowser.count} 个，工作集 ${aiBrowser.wsMB} MB / 私有 ${aiBrowser.privateMB} MB`)
  console.log(`  当前合计: 工作集 ${report.running.totalWsMB} MB / 私有 ${report.running.totalPrivateMB} MB`)
  console.log('  说明：AI 页面是外部真实 Chrome/Edge，换外壳不会减少这部分内存；换壳主要降低外壳自身与安装包体积。')
}