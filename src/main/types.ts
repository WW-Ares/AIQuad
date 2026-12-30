export type ProxyMode = 'system' | 'none' | 'custom'

export interface ProxyConfig {
  mode: ProxyMode
  type: 'http' | 'https' | 'socks5'
  host: string
  port: number | string
  bypassList: string
  /** 系统代理（启动后自动探测，只读展示用） */
  systemServer?: string
  systemType?: 'http' | 'https' | 'socks5'
}

/** AI 分组：us = 国外（一般需要代理），cn = 国内（一般直连） */
export type AiCategory = 'us' | 'cn'

export interface AiService {
  id: string
  name: string
  url: string
  category: AiCategory
  /** assets 目录下的图标文件名；留空则用名称首字母生成占位图标 */
  logo?: string
  /** global = 跟随全局代理；direct = 直连；custom = 单独代理 */
  proxyMode: 'global' | 'direct' | 'custom'
  proxy?: ProxyConfig
  builtin?: boolean
  /**
   * 隐藏：只把它从分格底部的 AI 选择器里摘掉，配置仍然保留。
   * 已经开着的格子不受影响（隐藏不等于关掉），方便临时收起那些用不上的预设 AI。
   */
  hidden?: boolean
}

/** 1 / 2 / 4 三种分格；竖长面板按行分割，4 为 2×2 */
export type LayoutId = '1' | '2' | '4'

/** 面板贴屏幕的哪一侧 */
export type PanelPosition = 'left' | 'right'

/**
 * 浏览器窗口形态：
 * - standard：标准浏览器窗口（display-mode = browser，与手动打开浏览器一致），
 *   工具栏由 Win32 上移裁剪隐藏。**登录兼容性最好，默认使用**。
 * - app：`--app` 应用窗口，无工具栏但 display-mode = standalone，
 *   部分站点（Google 登录）会判定为"应用内嵌浏览器"而拒绝。
 */
export type BrowserWindowMode = 'standard' | 'app'

export interface PaneState {
  id: string
  aiId: string
}

export interface ShortcutConfig {
  /** 呼出 / 收起面板 */
  toggleFloat: string
  layout1: string
  layout2: string
  layout4: string
}

export interface AppConfig {
  version: number
  panes: PaneState[]
  layout: LayoutId
  aiList: AiService[]
  proxy: ProxyConfig
  shortcuts: ShortcutConfig
  /** 面板停靠位置 */
  position: PanelPosition
  /** 面板宽度占屏幕宽度比例（0.2 / 0.3 / 0.4 / 0.5） */
  windowWidthRatio: number
  /** 分格内浏览器窗口形态，默认 standard（登录兼容性优先） */
  windowMode: BrowserWindowMode
  /**
   * 登录态共享：所有分格共用同一个浏览器档案（同一个浏览器进程的多个窗口）。
   * 打开后，在任意分格登录的账号其它分格直接可用（Cookie / localStorage 共享）。
   * 代价：代理是进程级设置，此时按全局代理走，不再支持按 AI 单独设代理。
   * 关闭则每个分格一个独立档案（各自独立登录，可按 AI 单独设代理）。
   */
  sharedSession: boolean
  alwaysOnTop: boolean
  hibernateBackground: boolean
  /**
   * 后台分格是否保持活跃（不节流）。
   * true = 保留 Chrome 的 disable-backgrounding/disable-throttling 参数，
   *        后台 AI 回答继续跑，但隐藏/收起时更耗 CPU/电；
   * false = 允许 Chrome 对隐藏/收起的分格节流，省 CPU/电，后台回答可能变慢。
   */
  keepBackgroundActive: boolean
  /**
   * 是否清理"当前布局用不到"的分格。
   *
   * 从 4 格切回 1 格时，多出来的三个窗口只是**藏起来**：页面照跑、内存照占
   * （4 个 AI 页面合计约 1GB，收起态一分不省）。开了这个开关，闲置够久就真正关掉它们。
   */
  paneCleanup: boolean
  /** 闲置多少分钟后清理未使用的分格（配合 paneCleanup） */
  paneCleanupDelayMin: number
  autoStart: boolean
  /**
   * 隐藏右下角的托盘图标。
   *
   * 托盘是这个程序唯一的"常驻入口"，藏掉之后还能用的入口只有呼出快捷键和面板顶栏的
   * 设置按钮 —— 所以设置项旁边必须把这个代价写清楚（见 settings.html 的 ⓘ）。
   * 只影响图标本身：菜单、开机自启、更新检查一概不受影响（通知区图标不在就不显示，
   * 更新仍然是后台下载、下次启动装上）。
   */
  hideTray: boolean
  /**
   * 开机自启时先等网络 / 代理就绪，再拉起界面与分格。
   * 只作用于「由登录项拉起的那一次启动」，手动打开不等待，也不做常驻监听。
   */
  startupWaitNetwork: boolean
  /** 最长等待秒数；到点无论通不通都照常启动，避免没开梯子时程序一直不出现 */
  startupWaitMaxSec: number
  /** 自启后的固定延时秒数，先给网卡 / DNS / 梯子进程一点缓冲再开始探测（0 = 不延时） */
  startupDelaySec: number
  browserPreference: 'chrome' | 'edge' | 'auto'
  customBrowserPath: string
  /**
   * 浏览器档案缓存的处理方式：
   * - off：不管，只手动清
   * - auto：启动时空闲期扫描一次，缓存总量超过 AUTO_CLEAN_THRESHOLD_BYTES 就自动清
   * - exit：每次退出时清理一遍
   */
  cacheCleanup: CacheCleanupMode
}

/**
 * 清理只针对浏览器**缓存**（Cache / Code Cache / 着色器缓存等），
 * Cookies、Local Storage、IndexedDB 一律不动——那些是登录态，删了就得重新扫码。
 */
export type CacheCleanupMode = 'off' | 'auto' | 'exit'

/** auto 模式的清理阈值，默认 500MB */
export const AUTO_CLEAN_THRESHOLD_BYTES = 500 * 1024 * 1024

export interface PaneRect {
  paneId: string
  x: number
  y: number
  width: number
  height: number
}
