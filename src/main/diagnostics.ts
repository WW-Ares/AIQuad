import fs from 'node:fs'
import path from 'node:path'
import { hasOsCrypt, readJsonObject } from './profile-safety'

export interface DiagnosticsInput {
  version: string
  electron: string
  node: string
  chrome: string
  userData: string
  profilesRoot: string
  browser: { name: string; version?: string; exePath?: string } | null
  config: {
    sharedSession: boolean
    layout: string
    hibernateBackground: boolean
    keepBackgroundActive: boolean
    paneCleanup: boolean
    paneCleanupDelayMin: number
    cacheCleanup: string
  }
  profilePids?: (name: string, dir: string) => number[]
}

export interface ProfileDiagnostics {
  name: string
  localStateExists: boolean
  localStateOk: boolean
  hasOsCrypt: boolean
  localStateError?: string
  cookiesExists: boolean
  cookiesBytes: number
  cookiesMtime?: string
  preferencesExists: boolean
  preferencesBytes: number
  devToolsPortExists: boolean
  browserPids: number[]
}

export interface DiagnosticsReport {
  generatedAt: string
  app: {
    version: string
    electron: string
    node: string
    chrome: string
    userData: string
    profilesRoot: string
  }
  browser: { name: string; version?: string; exePath?: string } | null
  config: DiagnosticsInput['config']
  profiles: ProfileDiagnostics[]
  notes: string[]
}

function fileStat(file: string): { exists: boolean; bytes: number; mtime?: string } {
  try {
    const s = fs.statSync(file)
    return { exists: true, bytes: s.size, mtime: s.mtime.toISOString() }
  }
  catch {
    return { exists: false, bytes: 0 }
  }
}

export function collectDiagnostics(input: DiagnosticsInput): DiagnosticsReport {
  const notes: string[] = []
  const profiles: ProfileDiagnostics[] = []
  let names: string[] = []
  try {
    names = fs.readdirSync(input.profilesRoot, { withFileTypes: true })
      .filter((d) => d.isDirectory() && !d.isSymbolicLink())
      .map((d) => d.name)
      .sort()
  }
  catch {
    notes.push('浏览器档案根目录不存在或不可读')
  }

  for (const name of names) {
    const dir = path.join(input.profilesRoot, name)
    const state = readJsonObject(path.join(dir, 'Local State'))
    const cookies = fileStat(path.join(dir, 'Default', 'Network', 'Cookies'))
    const prefs = fileStat(path.join(dir, 'Default', 'Preferences'))
    profiles.push({
      name,
      localStateExists: state.exists,
      localStateOk: state.ok,
      hasOsCrypt: state.ok ? hasOsCrypt(state.value) : false,
      localStateError: state.ok ? undefined : state.error,
      cookiesExists: cookies.exists,
      cookiesBytes: cookies.bytes,
      cookiesMtime: cookies.mtime,
      preferencesExists: prefs.exists,
      preferencesBytes: prefs.bytes,
      devToolsPortExists: fs.existsSync(path.join(dir, 'DevToolsActivePort')),
      browserPids: input.profilePids?.(name, dir) ?? [],
    })
  }

  if (!profiles.length) notes.push('还没有浏览器档案')
  if (profiles.some((p) => p.localStateExists && !p.localStateOk)) {
    notes.push('检测到 Local State 解析失败：请不要覆盖它，先备份现场并让 Chrome 自行恢复')
  }
  if (profiles.some((p) => p.localStateExists && p.localStateOk && !p.hasOsCrypt && p.cookiesExists)) {
    notes.push('检测到有 Cookies 但 Local State 缺少 os_crypt：Cookie 解密可能失效')
  }
  if (profiles.some((p) => p.browserPids.length > 0)) {
    notes.push('检测到浏览器进程占用档案（正常运行时是当前实例；若 AIQuad 已退出仍有 PID，则可能是孤儿 Chrome）')
  }

  return {
    generatedAt: new Date().toISOString(),
    app: {
      version: input.version,
      electron: input.electron,
      node: input.node,
      chrome: input.chrome,
      userData: input.userData,
      profilesRoot: input.profilesRoot,
    },
    browser: input.browser,
    config: input.config,
    profiles,
    notes,
  }
}

export function formatDiagnostics(report: DiagnosticsReport): string {
  const lines: string[] = [
    `AIQuad ${report.app.version} | Electron ${report.app.electron} | Node ${report.app.node} | Chromium ${report.app.chrome}`,
    `用户数据: ${report.app.userData}`,
    `浏览器档案: ${report.app.profilesRoot}`,
    `浏览器: ${report.browser ? `${report.browser.name} ${report.browser.version || ''} (${report.browser.exePath || '-'})` : '未检测到'}`,
    `配置: sharedSession=${report.config.sharedSession} layout=${report.config.layout} hibernate=${report.config.hibernateBackground} keepBackgroundActive=${report.config.keepBackgroundActive} paneCleanup=${report.config.paneCleanup}/${report.config.paneCleanupDelayMin}min cacheCleanup=${report.config.cacheCleanup}`,
    `档案数: ${report.profiles.length}`,
  ]
  for (const p of report.profiles) {
    lines.push(`- ${p.name}: LocalState=${p.localStateExists ? (p.localStateOk ? 'ok' : 'BAD') : 'missing'} os_crypt=${p.hasOsCrypt} Cookies=${p.cookiesExists ? `${p.cookiesBytes}B` : 'missing'} browserPids=${p.browserPids.join(',') || '-'}`)
  }
  for (const n of report.notes) lines.push(`注意: ${n}`)
  return lines.join('\n')
}
