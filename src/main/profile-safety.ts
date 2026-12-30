import fs from 'node:fs'
import path from 'node:path'

/**
 * 浏览器档案（Preferences / Local State）安全读写。
 *
 * 为什么单独拆出来：
 * - 这两个文件里有 Chrome 的 Cookie 加密状态（Local State.os_crypt）。
 *   解析失败时绝不能拿 `{}` 覆盖写回，否则 Chrome 会重新生成密钥，
 *   旧 Cookie 全部无法解密，所有站点都会掉登录态。
 * - 写入必须原子化（临时文件 + rename），避免进程被关机/强杀打断时留下半截 JSON。
 * - 这些函数保持纯函数/无 Electron 依赖，方便单元测试。
 */

export interface JsonObjectRead {
  exists: boolean
  ok: boolean
  value: Record<string, any> | null
  error?: string
}

export function readJsonObject(file: string): JsonObjectRead {
  if (!fs.existsSync(file)) return { exists: false, ok: true, value: null }
  try {
    const parsed = JSON.parse(fs.readFileSync(file, 'utf8'))
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
      return { exists: true, ok: false, value: null, error: 'JSON root is not an object' }
    }
    return { exists: true, ok: true, value: parsed as Record<string, any> }
  }
  catch (e: any) {
    return { exists: true, ok: false, value: null, error: String(e?.message || e) }
  }
}

/** 原子写 JSON；失败时保留原文件，不留临时文件。 */
export function writeJsonAtomic(file: string, value: unknown): void {
  const dir = path.dirname(file)
  fs.mkdirSync(dir, { recursive: true })
  const tmp = `${file}.aiquad-${process.pid}-${Date.now()}.tmp`
  const fd = fs.openSync(tmp, 'w')
  try {
    fs.writeFileSync(fd, JSON.stringify(value), 'utf8')
    try { fs.fsyncSync(fd) } catch {}
  }
  finally {
    fs.closeSync(fd)
  }
  try {
    fs.renameSync(tmp, file)
  }
  catch (e) {
    try { fs.rmSync(tmp, { force: true }) } catch {}
    throw e
  }
}

/** 只补 AIQuad 需要的字段；未知字段和 os_crypt 原样保留。 */
export function mergeLocalState(state: Record<string, any>): Record<string, any> {
  const order = state.profile?.profiles_order
  return {
    ...state,
    profile: {
      ...(state.profile || {}),
      last_used: 'Default',
      profiles_order: Array.isArray(order) && order.length ? order : ['Default'],
      picker_shown: true,
    },
    browser: {
      ...(state.browser || {}),
      has_seen_welcome_page: true,
      first_run_finished: true,
    },
    distribution: {
      ...(state.distribution || {}),
      skip_first_run_ui: true,
    },
  }
}

/** 只补 AIQuad 需要的字段；未知字段原样保留。 */
export function mergePreferences(prefs: Record<string, any>): Record<string, any> {
  return {
    ...prefs,
    translate: { ...(prefs.translate || {}), enabled: false },
    browser: {
      ...(prefs.browser || {}),
      has_seen_welcome_page: true,
      check_default_browser: false,
    },
    distribution: {
      ...(prefs.distribution || {}),
      skip_first_run_ui: true,
      make_chrome_default: false,
    },
    profile: {
      ...(prefs.profile || {}),
      exit_type: 'Normal',
      exited_cleanly: true,
    },
  }
}

export function hasOsCrypt(state: Record<string, any> | null | undefined): boolean {
  const oc = state?.os_crypt
  return !!oc && typeof oc === 'object' && !Array.isArray(oc)
}

/** 从命令行里取 --user-data-dir；支持带引号和不带引号两种形态。 */
export function commandLineUserDataDir(cmd: string): string | null {
  const m = /--user-data-dir=(?:"([^"]*)"|([^\s"]*))/i.exec(String(cmd || ''))
  if (!m) return null
  const v = m[1] ?? m[2] ?? ''
  return v || null
}

export function samePath(a: string, b: string): boolean {
  try {
    return path.resolve(a).toLowerCase() === path.resolve(b).toLowerCase()
  }
  catch {
    return String(a).toLowerCase() === String(b).toLowerCase()
  }
}
