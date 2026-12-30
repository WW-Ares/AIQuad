/**
 * Win32 窗口操作封装（通过 koffi 直接调用 user32 / ntdll，无需编译原生模块）
 * 用途：把真实浏览器窗口作为子窗口嵌入到 Electron 主窗口的分格里。
 */
// eslint-disable-next-line @typescript-eslint/no-var-requires
const koffi = require('koffi')

const user32 = koffi.load('user32.dll')
const shell32 = koffi.load('shell32.dll')
const gdi32 = koffi.load('gdi32.dll')
const kernel32 = koffi.load('kernel32.dll')
const ntdll = koffi.load('ntdll.dll')

const HANDLE = 'uint64'
const HWND = 'uint64'
const BOOL = 'int'
const INT = 'int'
const LONG = 'int32'
const UINT = 'uint32'
const INT64 = 'int64'

const SetParent = user32.func('SetParent', HANDLE, [HWND, HWND])
const SetWindowLongPtrW = user32.func('SetWindowLongPtrW', INT64, [HWND, INT, INT64])
const GetWindowLongPtrW = user32.func('GetWindowLongPtrW', INT64, [HWND, INT])
const SetWindowPos = user32.func('SetWindowPos', BOOL, [HWND, HWND, INT, INT, INT, INT, UINT])
const MoveWindow = user32.func('MoveWindow', BOOL, [HWND, INT, INT, INT, INT, BOOL])
// 注意：koffi 的结构体对象出参不会写回，这里用 Buffer（uint8 *）接收 RECT
const GetWindowRect = user32.func('GetWindowRect', BOOL, [HWND, 'uint8 *'])
const GetClientRect = user32.func('GetClientRect', BOOL, [HWND, 'uint8 *'])
const ClientToScreen = user32.func('ClientToScreen', BOOL, [HWND, 'uint8 *'])
const IsWindow = user32.func('IsWindow', BOOL, [HWND])
const IsWindowVisible = user32.func('IsWindowVisible', BOOL, [HWND])
const ShowWindow = user32.func('ShowWindow', BOOL, [HWND, INT])
const GetWindowThreadProcessId = user32.func('GetWindowThreadProcessId', UINT, [HWND, 'uint32 *'])
const SetForegroundWindow = user32.func('SetForegroundWindow', BOOL, [HWND])
const SetFocus = user32.func('SetFocus', HANDLE, [HWND])
const EnumWindowsProc = koffi.proto('bool EnumWindowsProc(uint64 hwnd, uint64 lparam)')
const EnumWindowsProcPtr = koffi.pointer(EnumWindowsProc)
const EnumWindows = user32.func('EnumWindows', BOOL, [EnumWindowsProcPtr, 'uint64'])
const EnumChildWindows = user32.func('EnumChildWindows', BOOL, [HWND, EnumWindowsProcPtr, 'uint64'])
const GetClassNameW = user32.func('GetClassNameW', INT, [HWND, 'char16 *', INT])
const GetWindowTextW = user32.func('GetWindowTextW', INT, [HWND, 'char16 *', INT])
const GetParent = user32.func('GetParent', HANDLE, [HWND])
const PostMessageW = user32.func('PostMessageW', BOOL, [HWND, UINT, 'uint64', 'int64'])
// Z 序查询（判断面板之上有没有自己的浏览器窗口，见 instance-manager 的 enforceZOrder）
const GetWindow = user32.func('GetWindow', HWND, [HWND, UINT])
const GetTopWindow = user32.func('GetTopWindow', HWND, [HWND])

/** WM_CLOSE：请求窗口正常关闭（浏览器会走完整的退出流程，档案才不会被写脏） */
export const WM_CLOSE = 0x0010

const OpenProcess = kernel32.func('OpenProcess', HANDLE, [UINT, BOOL, 'uint32'])
const CloseHandle = kernel32.func('CloseHandle', BOOL, [HANDLE])
// 认领浏览器窗口前的"验明正身"要用到它们（见 instance-manager 的 waitNewWindow）
const QueryFullProcessImageNameW = kernel32.func('QueryFullProcessImageNameW', BOOL, [HANDLE, UINT, 'char16 *', 'uint32 *'])
const GetProcessTimes = kernel32.func('GetProcessTimes', BOOL, [HANDLE, 'uint8 *', 'uint8 *', 'uint8 *', 'uint8 *'])
// 读"别的进程的命令行"要下到它的 PEB 里掏（见 processCommandLine）
const ReadProcessMemory = kernel32.func('ReadProcessMemory', BOOL, [HANDLE, 'uint64', 'uint8 *', 'uint64', 'uint64 *'])
const NtQueryInformationProcess = ntdll.func('NtQueryInformationProcess', 'int32', [HANDLE, INT, 'uint8 *', UINT, 'uint32 *'])
// 进程快照：用于找出正在使用同一浏览器档案的孤儿 Chrome，避免 prepareProfile 与它抢写
const CreateToolhelp32Snapshot = kernel32.func('CreateToolhelp32Snapshot', HANDLE, [UINT, UINT])
const Process32FirstW = kernel32.func('Process32FirstW', BOOL, [HANDLE, 'uint8 *'])
const Process32NextW = kernel32.func('Process32NextW', BOOL, [HANDLE, 'uint8 *'])
const TH32CS_SNAPPROCESS = 0x00000002
const PROCESSENTRY32W_SIZE = 568

/**
 * 跨进程只读查询所需的最小权限。
 *
 * **不要用 `PROCESS_ALL_ACCESS`**：那是给自家子进程的，碰上别的进程
 * （WorkBuddy、VS Code 这类）`OpenProcess` 会直接失败返回 0，校验就形同虚设。
 * 只读查 exe 路径 / 创建时间，`QUERY_LIMITED_INFORMATION` 就够了。
 */
export const PROCESS_QUERY_LIMITED_INFORMATION = 0x1000

/**
 * 下到目标进程的 PEB 里读命令行所需的权限（见 processCommandLine）。
 *
 * 比 `QUERY_LIMITED_INFORMATION` 高一级：跨进程读内存必须带 `VM_READ`，
 * 而 `VM_READ` 只认 `QUERY_INFORMATION`。两个都是**只读**权限、不需要提权，
 * 所以对别人的进程（用户自己的 Chrome 等）一样能拿到——这正是我们要的。
 */
export const PROCESS_QUERY_INFORMATION = 0x0400
export const PROCESS_VM_READ = 0x0010

// 窗口区域裁剪：用来把浏览器自带的标签栏/地址栏从可视区裁掉
const CreateRectRgn = gdi32.func('CreateRectRgn', HANDLE, [INT, INT, INT, INT])
const CreateRoundRectRgn = gdi32.func('CreateRoundRectRgn', HANDLE, [INT, INT, INT, INT, INT, INT])
const CombineRgn = gdi32.func('CombineRgn', INT, [HANDLE, HANDLE, HANDLE, INT])
const SetWindowRgn = user32.func('SetWindowRgn', BOOL, [HWND, HANDLE, BOOL])
const GetWindowRgn = user32.func('GetWindowRgn', INT, [HWND, HANDLE])
const GetRgnBox = gdi32.func('GetRgnBox', INT, [HANDLE, 'uint8 *'])
const DeleteObject = gdi32.func('DeleteObject', BOOL, [HANDLE])

/** CombineRgn 模式 */
export const RGN_AND = 1
export const RGN_OR = 2
export const RGN_XOR = 3
export const RGN_DIFF = 4
export const RGN_COPY = 5

const NtSuspendProcess = ntdll.func('NtSuspendProcess', 'int32', [HANDLE])
const NtResumeProcess = ntdll.func('NtResumeProcess', 'int32', [HANDLE])

export const GWL_STYLE = -16
export const GWL_EXSTYLE = -20
export const GWLP_HWNDPARENT = -8

export const WS_CHILD = 0x40000000
export const WS_POPUP = 0x80000000
export const WS_VISIBLE = 0x10000000
export const WS_CAPTION = 0x00c00000
export const WS_THICKFRAME = 0x00040000
export const WS_MINIMIZEBOX = 0x00020000
export const WS_MAXIMIZEBOX = 0x00010000
export const WS_SYSMENU = 0x00080000

/**
 * `WS_EX_TOPMOST`（扩展样式里的置顶位）。
 *
 * 为什么单独导出：`setTopMost()` 只负责**设**，没有任何地方能**读**。
 * 而"设了之后有没有被别人清掉"恰恰是必须能查的（见 instance-manager 的
 * `verifyGeometry` 第 ⑦ 项与 `windowIsTopMost`）。
 */
export const WS_EX_TOPMOST = 0x00000008
export const WS_CLIPSIBLINGS = 0x04000000
export const WS_CLIPCHILDREN = 0x02000000
export const WS_EX_APPWINDOW = 0x00040000
export const WS_EX_TOOLWINDOW = 0x00000080

export const SWP_NOSIZE = 0x0001
export const SWP_NOMOVE = 0x0002
export const SWP_NOZORDER = 0x0004
export const SWP_NOACTIVATE = 0x0010
export const SWP_FRAMECHANGED = 0x0020
export const SWP_SHOWWINDOW = 0x0040
export const SWP_NOSENDCHANGING = 0x0400
export const SWP_ASYNCWINDOWPOS = 0x4000

export const HWND_TOPMOST = 0xffffffffffffffffn
export const HWND_NOTOPMOST = 0xfffffffffffffffen

export const SW_HIDE = 0
export const SW_SHOW = 5
export const SW_SHOWNOACTIVATE = 4
export const SW_SHOWNORMAL = 1
export const SW_MAXIMIZE = 3

/* ---------------- 调试计数器（只给 0.4.17 全屏闪烁排查用） ---------------- */

export interface Win32DebugCounters {
  placeBelow: number
  setTopMost: number
  raiseWindow: number
  moveWindow: number
  region: number
  toolWindow: number
  focus: number
}

/**
 * 为什么把计数器放在 win32 层：全屏闪烁要回答的是“每秒到底向系统下发了几次
 * SetWindowPos/SetWindowRgn”，而不是“日志里看见了几条告警”。告警有 5 秒节流，
 * setTopMost 又吞错，只有在真正调用的地方计数才不会骗人。
 */
const DEBUG_ZFIGHT = process.env.AIQUAD_DEBUG_ZFIGHT === '1'
const debugCounters: Win32DebugCounters = {
  placeBelow: 0,
  setTopMost: 0,
  raiseWindow: 0,
  moveWindow: 0,
  region: 0,
  toolWindow: 0,
  focus: 0,
}

function markDebug(key: keyof Win32DebugCounters) {
  if (DEBUG_ZFIGHT) debugCounters[key] += 1
}

/** 取走这一秒的计数并清零；env 没开时调用方会拿到全 0 */
export function takeWin32DebugCounters(): Win32DebugCounters {
  const out = { ...debugCounters }
  for (const k of Object.keys(debugCounters) as Array<keyof Win32DebugCounters>) debugCounters[k] = 0
  return out
}

const PROCESS_ALL_ACCESS = 0x001f0fff

export function isWindow(hwnd: number | bigint): boolean {
  try {
    return !!IsWindow(hwnd)
  }
  catch {
    return false
  }
}

export function isWindowVisible(hwnd: number | bigint): boolean {
  try {
    return !!IsWindowVisible(hwnd)
  }
  catch {
    return false
  }
}

export function setParent(child: number | bigint, parent: number | bigint): number {
  return Number(SetParent(child, parent))
}

export function getParent(hwnd: number | bigint): number {
  return Number(GetParent(hwnd))
}

/**
 * 把浏览器窗口标记成工具窗口：不进任务栏、不出现在 Alt+Tab。
 *
 * 注意：WS_EX_TOOLWINDOW 在窗口可见时改动**不会自动重算窗口的显示属性**，
 * 老办法是先隐藏再设置。但 Electron 的 transparent 窗口是在 `show()` 那一刻
 * 才补上 WS_EX_LAYERED 的，会把先前加的 TOOLWINDOW 一起冲掉——所以有些场合
 * 只能在窗口已经可见之后再补，此时必须带 `refresh` 让系统重新套用一次样式。
 */
export function makeToolWindow(hwnd: number | bigint, refresh = false): boolean {
  markDebug('toolWindow')
  try {
    const before = Number(GetWindowLongPtrW(hwnd, GWL_EXSTYLE))
    const after = (before & ~WS_EX_APPWINDOW) | WS_EX_TOOLWINDOW
    /**
     * 已经是对的样式就别再碰。0.4.17 全屏修复里这条很关键：
     * 以前每次 showPanel 都带 refresh 调一次，SWP_FRAMECHANGED 会让 DWM
     * 按“窗口边框变了”整窗重绘；在全屏 direct flip 上这就是一次肉眼可见的闪。
     */
    if (after === before) return true
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, BigInt(after))
    if (refresh) {
      SetWindowPos(
        hwnd,
        0,
        0, 0, 0, 0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
      )
    }
    return true
  }
  catch (e) {
    console.warn('[win32] makeToolWindow failed', e)
    return false
  }
}

/**
 * `makeToolWindow` 的反向操作：去掉 WS_EX_TOOLWINDOW、补回 WS_EX_APPWINDOW，
 * 让窗口重新回到任务栏与 Alt+Tab。
 *
 * 用途：万一认错了窗口（把别人的程序当成分格浏览器抢了过来），自愈时要把它
 * 原样还回去（见 instance-manager 的 releaseForeignWindow）。
 */
export function restoreAppWindow(hwnd: number | bigint) {
  try {
    let ex = Number(GetWindowLongPtrW(hwnd, GWL_EXSTYLE))
    ex = (ex | WS_EX_APPWINDOW) & ~WS_EX_TOOLWINDOW
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, BigInt(ex))
    // 扩展样式的改动要带 SWP_FRAMECHANGED 才会被系统重新套用
    SetWindowPos(
      hwnd,
      0,
      0, 0, 0, 0,
      SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
    )
  }
  catch (e) {
    console.warn('[win32] restoreAppWindow failed', e)
  }
}

/**
 * 摘掉浏览器窗口的"标题栏位 + 可调整边框"，让 DWM 不再给这扇窗画框架。
 *
 * 为什么必须摘：Win11 的原生窗口框架（那一圈 1px 外框线 + 右上角的 ✕）和系统背板一样，
 * 是 **DWM 在合成阶段单独绘制的一层，不受 `SetWindowRgn` 约束**。分格里的浏览器外壳本来
 * 是要整块裁掉的，偏偏这圈框线和那个 ✕ 照旧画在窗口矩形的边上；2 格 / 4 格布局里它们
 * 正好落在相邻分格上，就是用户看到的「一条横线和一个 ✕ 入侵到上面那格」
 * （2026-09-15 查实，0.4.10 关掉背板后剩下的就是这个）。
 *
 * 实测数据（`scripts/verify-clip-pixels.js` 的像素统计；采样带 761×92，
 * 指标 = 带子顶部 4 行的"中性色像素"数，框线/按钮是中性色，棋盘格不是）：
 *   基线（样式 0x16cf0000）        ：1543
 *   只去 WS_THICKFRAME             ：1543  ← **一点没变**，它不是元凶
 *   只去 WS_SYSMENU                ： 856
 *   只去 WS_CAPTION                ： 851
 *   **CAPTION + THICKFRAME 都去**  ：  59  ← 只剩棋盘格自己的抗锯齿噪声
 *   再等 5 秒 / 再点一下激活分格    ：  59  ← Chrome 不会把它改回来
 *   还原样式                       ：1543  ← 完全可逆
 * 所以摘掉这两位就够了；SYSMENU / MIN / MAX 留着不碍事（实测与"全去"同值 59）。
 *
 * ⚠️ 唯一的副作用是好事：摘掉边框后窗口的外壳厚度会跟着变小
 *    （实测 {8,96,7,7} → {6,96,7,6}），`verifyGeometry` 的第 ① 项会发现并重新定位。
 *
 * 返回 true 表示这次真的改了（本来就没这两位时不重复写，省掉一次 FRAMECHANGED 重排）。
 */
export function stripWindowFrame(hwnd: number | bigint) {
  try {
    const style = Number(GetWindowLongPtrW(hwnd, GWL_STYLE))
    const want = (style & ~(WS_CAPTION | WS_THICKFRAME)) >>> 0
    if (want === (style >>> 0)) return false
    SetWindowLongPtrW(hwnd, GWL_STYLE, BigInt(want))
    SetWindowPos(hwnd, 0, 0, 0, 0, 0,
      SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED)
    return true
  }
  catch (e) {
    console.warn('[win32] stripWindowFrame failed', e)
    return false
  }
}

/** 窗口样式里是否还留着会被 DWM 画成框架的位（看门狗据此核对） */
export function windowHasFrame(hwnd: number | bigint): boolean {
  try {
    return (Number(GetWindowLongPtrW(hwnd, GWL_STYLE)) & (WS_CAPTION | WS_THICKFRAME)) !== 0
  }
  catch {
    return false
  }
}

/**
 * 这个窗口当前**是不是在置顶带里**（读 `WS_EX_TOPMOST` 位）。
 *
 * ⚠️ **"不在置顶带"和"在置顶带里但排在别人下面"是两回事**，必须分开看：
 *   · 前者：任何普通程序都能盖住它 → 用户看到"网页不见了，只剩黑框浮着"；
 *   · 后者：`placeBelow` / `enforceZOrder` 就能按回去，看门狗原本就管得了。
 * 现有层级机制**只处理后者**（`windowsAbovePanel()` 从 `getTopWindow()` 往下走到
 * 面板就停，面板**之下**的窗口一眼都不看），所以这一位必须单独读出来核对。
 *
 * 读不出来时返回 `null`（不表态），调用方按三态处理 —— 宁可漏一轮，
 * 也不能把"读不到"当成"没置顶"去乱设。
 */
export function windowIsTopMost(hwnd: number | bigint): boolean | null {
  try {
    if (!GetWindowLongPtrW(hwnd, GWL_EXSTYLE)) return null
    return (Number(GetWindowLongPtrW(hwnd, GWL_EXSTYLE)) & WS_EX_TOPMOST) !== 0
  }
  catch {
    return null
  }
}

/** 把浏览器窗口改成子窗口样式（仅用于嵌入验证脚本） */
export function makeChildWindow(hwnd: number | bigint) {
  try {
    let style = Number(GetWindowLongPtrW(hwnd, GWL_STYLE))
    style &= ~(WS_POPUP | WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU)
    style |= WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN
    SetWindowLongPtrW(hwnd, GWL_STYLE, BigInt(style))

    let ex = Number(GetWindowLongPtrW(hwnd, GWL_EXSTYLE))
    ex &= ~WS_EX_APPWINDOW
    ex |= WS_EX_TOOLWINDOW
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, BigInt(ex))
  }
  catch (e) {
    console.warn('[win32] makeChildWindow failed', e)
  }
}

export function getWindowLong(hwnd: number | bigint, index: number): number {
  try {
    return Number(GetWindowLongPtrW(hwnd, index))
  }
  catch {
    return 0
  }
}

/**
 * 设置窗口的属主（对顶级窗口即 owner）。属主窗口关闭时属主关系自动解除。
 *
 * ⚠️ 读回来的坑：实测在本应用里对**原生浏览器窗口**调用 `GetParent()`
 *    得到的是 0，即使窗口确实被本应用接管（位置/区域/置顶都生效）。
 *    所以**不要用 GetParent 判断"这个窗口是不是我们的"**——
 *    自检脚本请改用 `windowRegionBox() != null`（只有我们设过 SetWindowRgn）。
 *    确实需要读属主时用 `GetWindow(hwnd, GW_OWNER)`。
 */
export function setOwner(hwnd: number | bigint, owner: number | bigint) {
  try {
    SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, BigInt(owner))
  }
  catch (e) {
    console.warn('[win32] setOwner failed', e)
  }
}

/* ---------------- Z 序 ---------------- */

/** GetWindow 的 uCmd 取值 */
export const GW_HWNDFIRST = 0
export const GW_HWNDLAST = 1
export const GW_HWNDNEXT = 2
export const GW_HWNDPREV = 3

/**
 * 取 Z 序里紧邻的窗口。`GW_HWNDNEXT` 往屏幕里侧走一格（更靠下层）。
 * 用途：判断"面板之上还有没有自己的浏览器窗口"，好决定要不要重排。
 */
export function getWindow(hwnd: number | bigint, cmd: number): number {
  try {
    return Number(GetWindow(hwnd, cmd)) || 0
  }
  catch {
    return 0
  }
}

/** Z 序最顶层的窗口（含置顶带） */
export function getTopWindow(): number {
  try {
    return Number(GetTopWindow(0)) || 0
  }
  catch {
    return 0
  }
}

/**
 * 只改 Z 序：把 `hwnd` 插到 `insertAfter` 的**下一层**。
 *
 * 置顶带里的相对次序不会自己保持——用户一激活某个浏览器窗口，系统就把它提到
 * 带顶，面板立刻被压下去（顶栏又被浏览器标题栏盖住，白条复发）。所以每轮都要
 * 主动把浏览器窗口按回面板下方。
 */
export function placeBelow(hwnd: number | bigint, insertAfter: number | bigint): boolean {
  markDebug('placeBelow')
  try {
    return !!SetWindowPos(hwnd, insertAfter, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE)
  }
  catch {
    return false
  }
}

/** 置顶 / 取消置顶 */
export function setTopMost(hwnd: number | bigint, on: boolean): boolean {
  markDebug('setTopMost')
  try {
    return !!SetWindowPos(hwnd, on ? HWND_TOPMOST : HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE)
  }
  catch {
    return false
  }
}

/**
 * Z 序里 a 是否在 b 之上（从最顶层往下走，先遇到谁谁在上）。
 * 只读，用来避免“已经正确还反复 SetWindowPos”的多余闪烁。
 */
export function windowIsAbove(a: number | bigint, b: number | bigint): boolean {
  const A = Number(a)
  const B = Number(b)
  if (!A || !B || A === B) return false
  let h = getTopWindow()
  let guard = 0
  while (h && guard++ < 5000) {
    if (h === A) return true
    if (h === B) return false
    h = getWindow(h, GW_HWNDNEXT)
  }
  return false
}

/** 把窗口提到同层级窗口的最前面（不激活） */
export function raiseWindow(hwnd: number | bigint, topMost: boolean): boolean {
  markDebug('raiseWindow')
  try {
    return !!SetWindowPos(hwnd, topMost ? HWND_TOPMOST : 0, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE)
  }
  catch {
    return false
  }
}

/**
 * 移动并调整窗口尺寸，但**不发送 WM_WINDOWPOSCHANGING**。
 *
 * 为什么必须跳过 WM_WINDOWPOSCHANGING：Chrome 标准窗口在处理这条消息时会把宽度
 * 钳制到 516px 以上（工具栏需要），导致窄分格下浏览器窗口溢出、遮挡相邻分格与面板按钮。
 * 跳过它即可让窗口缩到 270px 级别，同时 Chrome 仍会处理 WM_SIZE 正确重排页面。
 *
 * 为什么默认**同步**（不带 SWP_ASYNCWINDOWPOS）：
 *   实测跨进程 SetWindowPos 若同时带上 ASYNC + NOSENDCHANGING，
 *   请求会被投递到 Chrome UI 线程后**被丢弃**——窗口几何完全不变，
 *   而随后的 SetWindowRegion 却按新几何生效，于是出现
 *   "窗口还是 1000×760、页面 viewport 却已变成 536×1008" 的错位。
 *   改成同步调用后几何立即生效（代价是几毫秒阻塞），校准闭环才收敛。
 */
export function moveWindowNoClamp(hwnd: number | bigint, x: number, y: number, w: number, h: number, async = false) {
  markDebug('moveWindow')
  try {
    const flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSENDCHANGING | (async ? SWP_ASYNCWINDOWPOS : 0)
    const ok = SetWindowPos(
      hwnd,
      0,
      Math.round(x),
      Math.round(y),
      Math.max(1, Math.round(w)),
      Math.max(1, Math.round(h)),
      flags,
    )
    return !!ok
  }
  catch (e) {
    console.warn('[win32] moveWindowNoClamp failed', e)
    return false
  }
}

export function moveWindow(hwnd: number | bigint, x: number, y: number, w: number, h: number) {
  try {
    // hWndInsertAfter=0(HWND_TOP)：保证子窗口绘制在宿主内容之上
    SetWindowPos(
      hwnd,
      0,
      Math.round(x),
      Math.round(y),
      Math.max(1, Math.round(w)),
      Math.max(1, Math.round(h)),
      SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
    )
  }
  catch (e) {
    console.warn('[win32] moveWindow failed', e)
  }
}

export function showWindow(hwnd: number | bigint, cmd = SW_SHOW) {
  try {
    ShowWindow(hwnd, cmd)
  }
  catch {}
}

/**
 * 把窗口裁剪成一条圆角矩形（窗口自身坐标系，物理像素）。
 *
 * 用途：标准浏览器窗口自带标签栏 + 地址栏（实测约 150px 高）。
 * 嵌入分格后若只是把窗口整体上移，这块浏览器 UI 会盖住面板顶栏，
 * 导致顶栏按钮看不见也点不到；用窗口区域把它彻底裁掉，
 * 被裁掉的区域既不绘制也不接收鼠标，面板 UI 恢复正常。
 *
 * 传 null 表示恢复完整窗口。
 */
export function setWindowRegion(hwnd: number | bigint, rect: { x: number; y: number; width: number; height: number } | null, radius = 0) {
  setWindowRegionRects(hwnd, rect ? [rect] : [], radius)
}

/**
 * 更通用的版本：可视区域 = rects[0] 减去 rects[1..n]。
 *
 * 用途：分格底部展开 AI 切换器时，不必把整个浏览器窗口藏起来，
 * 只需要把下拉菜单那一小块从可视区域里**挖掉**，
 * 页面其余部分依然可见可点，观感接近"下拉浮在网页之上"。
 * （原生窗口无法与 Electron 内容做层叠，这是最接近原生的做法。）
 */
export function setWindowRegionRects(hwnd: number | bigint, rects: Array<{ x: number; y: number; width: number; height: number }>, radius = 0) {
  markDebug('region')
  try {
    const list = (rects || []).filter((r) => r && r.width >= 1 && r.height >= 1)
    if (!list.length) {
      SetWindowRgn(hwnd, 0, 1)
      return
    }
    const rad = Math.max(0, Math.round(radius))
    const make = (r: { x: number; y: number; width: number; height: number }) => {
      const x = Math.round(r.x)
      const y = Math.round(r.y)
      const rr = Math.round(r.x + r.width)
      const b = Math.round(r.y + r.height)
      return rad > 0 ? CreateRoundRectRgn(x, y, rr + 1, b + 1, rad * 2, rad * 2) : CreateRectRgn(x, y, rr, b)
    }
    const dest = make(list[0])
    if (!dest) return
    for (let i = 1; i < list.length; i++) {
      const hole = make(list[i])
      if (!hole) continue
      // 原地求差集：CombineRgn 允许 hrgnDst 与 hrgnSrc1 相同
      CombineRgn(dest, dest, hole, RGN_DIFF)
      DeleteObject(hole)
    }
    // SetWindowRgn 成功后该 region 归系统所有，不能再 DeleteObject
    const ok = SetWindowRgn(hwnd, dest, 1)
    if (!ok) {
      try {
        DeleteObject(dest)
      }
      catch {}
    }
  }
  catch (e) {
    console.warn('[win32] setWindowRegionRects failed', e)
  }
}

/**
 * 判断窗口自身坐标系中的某个点是否落在窗口可视区域内。
 *
 * 因为"挖洞"后的区域是个复合区域，GetRgnBox 只能拿到外接矩形、看不出洞，
 * 所以自检时必须用 PtInRegion 逐点判断。
 */
export function pointInWindowRegion(hwnd: number | bigint, x: number, y: number): boolean | null {
  try {
    const rgn = CreateRectRgn(0, 0, 0, 0)
    if (!rgn) return null
    const kind = GetWindowRgn(hwnd, rgn)
    if (!kind) {
      DeleteObject(rgn)
      return true // 没有设置区域 = 整个窗口都可见
    }
    const PtInRegion = gdi32.func('PtInRegion', BOOL, [HANDLE, INT, INT])
    const hit = !!PtInRegion(rgn, Math.round(x), Math.round(y))
    DeleteObject(rgn)
    return hit
  }
  catch {
    return null
  }
}

/** 读取当前窗口区域的外接矩形（用于自检） */
export function windowRegionBox(hwnd: number | bigint) {  try {
    const rgn = CreateRectRgn(0, 0, 0, 0)
    if (!rgn) return null
    const kind = GetWindowRgn(hwnd, rgn)
    if (!kind) {
      DeleteObject(rgn)
      return null
    }
    const buf = Buffer.alloc(16)
    // GetRgnBox 与 GetWindowRect 一样属于结构体出参，用 Buffer 接收
    GetRgnBox(rgn, buf)
    DeleteObject(rgn)
    return {
      left: buf.readInt32LE(0),
      top: buf.readInt32LE(4),
      right: buf.readInt32LE(8),
      bottom: buf.readInt32LE(12),
    }
  }
  catch {
    return null
  }
}

/* ---------------- DWM 系统背板（Win11 那截"裁不掉的浏览器外壳"的元凶） ---------------- */

/**
 * Win11 会给窗口铺一层由 **DWM 自己绘制**的"系统背板"（Mica / Acrylic / Tabbed），
 * 它是独立于窗口内容的一层，**不受 `SetWindowRgn` 约束**。
 *
 * 后果（2026-09-15 查实的现网 bug）：浏览器标准窗口自带约 96px 的标题栏+标签栏+地址栏，
 * 我们靠 `SetWindowRgn` 把它从可视区裁掉——**Chrome 自己的内容确实被裁掉了**，可背板
 * 那一层照旧铺满整窗。于是那一截在外观上变成一条**死板纯色**（跟着壁纸变：浅色壁纸下
 * 是奶白色 `#F9F1EB`，另一个时刻是 `#F3F3F3`），并且照样盖在邻居上面。
 *
 * 为什么常年查不出来：`GetWindowRgn` / `PtInRegion` 读回来一切正常（区域确实设上了，
 * 命中测试也确实生效），所有基于区域的自检都判"通过"。**只有采屏幕像素才看得见**。
 * 这也解释了为什么它只在 Win11 复现：Win10 没有系统背板这一层。
 *
 * 关掉它的代价约等于零：这层只在"窗口可见"时有意义，而分格里的浏览器外壳本来就要被裁掉。
 */
const dwmapi = (() => {
  try {
    return koffi.load('dwmapi.dll')
  }
  catch (e) {
    console.warn('[win32] dwmapi.dll 加载失败，系统背板只能听天由命', e)
    return null
  }
})()
const DwmSetWindowAttribute = dwmapi?.func('DwmSetWindowAttribute', 'int32', [HWND, UINT, 'uint8 *', UINT]) ?? null
const DwmGetWindowAttribute = dwmapi?.func('DwmGetWindowAttribute', 'int32', [HWND, UINT, 'uint8 *', UINT]) ?? null

/**
 * `DWMWA_SYSTEMBACKDROP_TYPE`：Win11 22H2（build 22621）起才有。
 * 老系统调用会返回 `E_INVALIDARG`，我们一律当"没有背板这回事"处理，什么都不做。
 */
const DWMWA_SYSTEMBACKDROP_TYPE = 38
/** 背板类型：0 让系统自己挑（Win11 上会挑 Mica），1 就是不要背板 */
export const DWMSBT_AUTO = 0
export const DWMSBT_NONE = 1

/** 读窗口当前的系统背板类型；读不到（Win10 / 老版本）返回 null */
export function windowBackdropType(hwnd: number | bigint): number | null {
  if (!DwmGetWindowAttribute) return null
  try {
    const buf = Buffer.alloc(4)
    if (DwmGetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, buf, 4) !== 0) return null
    return buf.readUInt32LE(0)
  }
  catch {
    return null
  }
}

/** 这个窗口是不是还挂着会铺满整窗的背板（拿不准时返回 false，宁可不折腾） */
export function windowBackdropIsPainted(hwnd: number | bigint): boolean {
  const t = windowBackdropType(hwnd)
  return t !== null && t !== DWMSBT_NONE
}

/**
 * 关掉窗口的系统背板。返回 true 表示这次确实调成功了。
 * Win10 上会返回 false —— 那边本来也没这层，属于正常情况，不要当失败刷日志。
 */
export function disableWindowBackdrop(hwnd: number | bigint): boolean {
  if (!DwmSetWindowAttribute) return false
  try {
    const buf = Buffer.alloc(4)
    buf.writeUInt32LE(DWMSBT_NONE, 0)
    return DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, buf, 4) === 0
  }
  catch {
    return false
  }
}

/* ---------------- 全屏 / 前台窗口判定（0.4.17） ---------------- */

const GetAncestor = user32.func('GetAncestor', HWND, [HWND, UINT])
const MonitorFromWindow = user32.func('MonitorFromWindow', HANDLE, [HWND, UINT])
const GetMonitorInfoW = user32.func('GetMonitorInfoW', BOOL, [HANDLE, 'uint8 *'])
const SHQueryUserNotificationState = shell32.func('SHQueryUserNotificationState', 'int32', ['uint32 *'])

const GA_ROOT = 2
const MONITOR_DEFAULTTONEAREST = 2
/** SHQueryUserNotificationState 的返回值，见 Windows SDK 的 QUERY_USER_NOTIFICATION_STATE */
export const QUNS_BUSY = 2
export const QUNS_RUNNING_D3D_FULL_SCREEN = 3
export const QUNS_PRESENTATION_MODE = 4

/**
 * 查“当前是不是有全屏程序 / 演示模式”。
 *
 * 为什么不能只看 QUNS：QUNS_BUSY 也会被演示模式、某些专注助手状态点亮；
 * 所以 index.ts 还会叠加“前台窗口确实盖住整块显示器”的几何判据。
 */
export function queryUserNotificationState(): number | null {
  try {
    const out = new Uint32Array(1)
    const hr = SHQueryUserNotificationState(out)
    if (hr !== 0) return null
    return Number(out[0])
  }
  catch {
    return null
  }
}

/** 前台窗口的根窗口（Chrome 的 GetForegroundWindow 有时给的是子窗口） */
export function foregroundRootWindow(): number {
  try {
    const fg = foregroundWindow()
    if (!fg) return 0
    return Number(GetAncestor(fg, GA_ROOT)) || fg
  }
  catch {
    return 0
  }
}

/**
 * 窗口的“可见外框”，优先用 DWM 的 extended frame bounds。
 * GetWindowRect 在 Win11 上会把不可见的 resize border 也算进去，用来判断
 * “是不是盖满整块显示器”会比实际大一圈，容易误判。
 */
export function windowExtendedFrameBounds(hwnd: number | bigint): { left: number, top: number, right: number, bottom: number } | null {
  try {
    if (DwmGetWindowAttribute) {
      const buf = Buffer.alloc(16)
      // DWMWA_EXTENDED_FRAME_BOUNDS = 9
      if (DwmGetWindowAttribute(hwnd, 9, buf, 16) === 0) {
        return {
          left: buf.readInt32LE(0),
          top: buf.readInt32LE(4),
          right: buf.readInt32LE(8),
          bottom: buf.readInt32LE(12),
        }
      }
    }
  }
  catch {}
  return getWindowRect(hwnd)
}

/** 窗口所在显示器的物理矩形（rcMonitor，不含任务栏） */
export function monitorRectForWindow(hwnd: number | bigint): { left: number, top: number, right: number, bottom: number } | null {
  try {
    const mon = Number(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)) || 0
    if (!mon) return null
    // MONITORINFO: cbSize(4) + rcMonitor(16) + rcWork(16) + dwFlags(4) = 40
    const buf = Buffer.alloc(40)
    buf.writeUInt32LE(40, 0)
    if (!GetMonitorInfoW(mon, buf)) return null
    return {
      left: buf.readInt32LE(4),
      top: buf.readInt32LE(8),
      right: buf.readInt32LE(12),
      bottom: buf.readInt32LE(16),
    }
  }
  catch {
    return null
  }
}

/** 这个窗口有没有某个扩展样式（例如 WS_EX_TOOLWINDOW） */
export function hasExStyle(hwnd: number | bigint, style: number): boolean {
  return (getWindowLong(hwnd, GWL_EXSTYLE) & style) !== 0
}

export function focusWindow(hwnd: number | bigint) {
  markDebug('focus')
  try {
    SetFocus(hwnd)
    SetForegroundWindow(hwnd)
  }
  catch {}
}

export function getWindowRect(hwnd: number | bigint) {
  try {
    const buf = Buffer.alloc(16)
    const ok = GetWindowRect(hwnd, buf)
    if (!ok) return null
    return {
      left: buf.readInt32LE(0),
      top: buf.readInt32LE(4),
      right: buf.readInt32LE(8),
      bottom: buf.readInt32LE(12),
    }
  }
  catch {
    return null
  }
}

export function getClassName(hwnd: number | bigint): string {
  try {
    const buf = Buffer.alloc(512)
    const n = GetClassNameW(hwnd, buf, 256)
    if (!n) return ''
    return buf.toString('utf16le', 0, n * 2)
  }
  catch {
    return ''
  }
}

export function windowSize(hwnd: number | bigint): { width: number; height: number } {
  const r = getWindowRect(hwnd)
  if (!r) return { width: 0, height: 0 }
  return { width: r.right - r.left, height: r.bottom - r.top }
}

/**
 * 测量窗口边框内衬：窗口矩形与客户区之间的差值。
 * 标准浏览器窗口（带标题栏/边框）在嵌入分格时，需要用它把**客户区**对齐到分格矩形，
 * 否则分格边缘会露出浏览器边框。
 */
export function windowFrameInsets(hwnd: number | bigint): {
  left: number
  top: number
  right: number
  bottom: number
  frameWidth: number
  frameHeight: number
  clientWidth: number
  clientHeight: number
} | null {
  try {
    const wr = Buffer.alloc(16)
    if (!GetWindowRect(hwnd, wr)) return null
    const cr = Buffer.alloc(16)
    if (!GetClientRect(hwnd, cr)) return null
    const pt = Buffer.alloc(8)
    pt.writeInt32LE(0, 0)
    pt.writeInt32LE(0, 4)
    if (!ClientToScreen(hwnd, pt)) return null

    const wx = wr.readInt32LE(0)
    const wy = wr.readInt32LE(4)
    const ww = wr.readInt32LE(8) - wx
    const wh = wr.readInt32LE(12) - wy
    const cx = pt.readInt32LE(0)
    const cy = pt.readInt32LE(4)
    const cw = cr.readInt32LE(8) - cr.readInt32LE(0)
    const ch = cr.readInt32LE(12) - cr.readInt32LE(4)

    return {
      left: cx - wx,
      top: cy - wy,
      right: wx + ww - (cx + cw),
      bottom: wy + wh - (cy + ch),
      frameWidth: ww,
      frameHeight: wh,
      clientWidth: cw,
      clientHeight: ch,
    }
  }
  catch {
    return null
  }
}

/** 按窗口类名查找顶层窗口（后创建的优先，返回第一个匹配） */
export function findWindowByClass(cls: string): number {
  let hit = 0
  let cb: any = null
  try {
    const koffiLocal = koffi
    cb = koffiLocal.register((hwnd: any) => {
      if (hit) return false
      if (getClassName(hwnd) === cls || getClassName(hwnd).startsWith(cls)) hit = Number(hwnd)
      return !hit
    }, EnumWindowsProcPtr)
    EnumWindows(cb, 0n)
  }
  catch (e) {
    console.warn('[win32] findWindowByClass failed', e)
  }
  finally {
    if (cb) {
      try {
        koffi.unregister(cb)
      }
      catch {}
    }
  }
  return hit
}

/**
 * 查找浏览器主窗口。
 *
 * 注意：Chrome / Edge 进程里存在多个 `Chrome_WidgetWin_*` 窗口，
 * 其中 `Chrome_WidgetWin_0` 是尺寸很大的**隐藏辅助窗口**，
 * 只有 `Chrome_WidgetWin_1` 才是真正显示网页的主窗口。
 * 早期按"面积最大"挑选会误选辅助窗口，导致后续 MoveWindow 全部作用在不可见窗口上。
 */
export function findBrowserWindowByPid(pid: number): number | null {
  const hwnds = findWindowsByPid(pid)
  const sized = hwnds
    .map((h) => ({ h, cls: getClassName(h), size: windowSize(h), visible: isWindowVisible(h) }))
    .filter((c) => c.size.width > 200 && c.size.height > 150)

  // 首选：真正的主窗口类名（Chrome_WidgetWin_1）
  const main = sized
    .filter((c) => c.cls === 'Chrome_WidgetWin_1' && c.visible)
    .sort((a, b) => b.size.width * b.size.height - a.size.width * a.size.height)
  if (main.length) return main[0].h

  // 次选：其它可见的顶层浏览器窗口
  const others = sized
    .filter((c) => c.cls.startsWith('Chrome_WidgetWin') && c.visible)
    .sort((a, b) => b.size.width * b.size.height - a.size.width * a.size.height)
  if (others.length) return others[0].h

  // 兜底：任何可见窗口
  const anyVisible = sized.filter((c) => c.visible).sort((a, b) => b.size.width * b.size.height - a.size.width * a.size.height)
  return anyVisible[0]?.h ?? null
}

/** 枚举某进程的所有顶层窗口 */
export function findWindowsByPid(pid: number): number[] {
  const found: number[] = []
  let cb: any = null
  try {
    cb = koffi.register((hwnd: any) => {
      try {
        const out = new Uint32Array(1)
        GetWindowThreadProcessId(hwnd, out)
        if (Number(out[0]) === pid) found.push(Number(hwnd))
      }
      catch {}
      return true
    }, EnumWindowsProcPtr)
    EnumWindows(cb, 0n)
  }
  catch (e) {
    console.warn('[win32] EnumWindows failed', e)
  }
  finally {
    if (cb) {
      try {
        koffi.unregister(cb)
      }
      catch {}
    }
  }
  return found
}

/** 进程休眠 / 唤醒（Windows 没有 SIGSTOP，用 NtSuspendProcess） */
export function suspendProcess(pid: number): boolean {
  try {
    const h = Number(OpenProcess(PROCESS_ALL_ACCESS, 0, pid))
    if (!h) return false
    const r = NtSuspendProcess(h)
    CloseHandle(h)
    return r >= 0
  }
  catch {
    return false
  }
}

export function resumeProcess(pid: number): boolean {
  try {
    const h = Number(OpenProcess(PROCESS_ALL_ACCESS, 0, pid))
    if (!h) return false
    const r = NtResumeProcess(h)
    CloseHandle(h)
    return r >= 0
  }
  catch {
    return false
  }
}

export function getWindowText(hwnd: number | bigint): string {
  try {
    const buf = Buffer.alloc(2048)
    const n = GetWindowTextW(hwnd, buf, 1024)
    if (!n) return ''
    return buf.toString('utf16le', 0, n * 2)
  }
  catch {
    return ''
  }
}

export function getWindowPid(hwnd: number | bigint): number {
  try {
    const out = new Uint32Array(1)
    GetWindowThreadProcessId(hwnd, out)
    return Number(out[0])
  }
  catch {
    return 0
  }
}

/**
 * 枚举当前进程快照（pid + exe 文件名）。
 *
 * 只用于本应用自己的生命周期判断：找出命令行里带本应用 `--user-data-dir`
 * 的 Chrome/Edge 进程。不要用它按名字杀进程。
 */
export function listProcesses(): Array<{ pid: number; exe: string }> {
  let snap = 0
  try {
    snap = Number(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0))
    if (!snap) return []
    const buf = Buffer.alloc(PROCESSENTRY32W_SIZE)
    const out: Array<{ pid: number; exe: string }> = []
    buf.writeUInt32LE(PROCESSENTRY32W_SIZE, 0)
    let ok = Process32FirstW(snap, buf)
    while (ok) {
      const pid = buf.readUInt32LE(8)
      let end = 44
      while (end + 1 < 44 + 520 && buf.readUInt16LE(end) !== 0) end += 2
      const exe = buf.toString('utf16le', 44, end)
      if (pid) out.push({ pid, exe })
      buf.writeUInt32LE(PROCESSENTRY32W_SIZE, 0)
      ok = Process32NextW(snap, buf)
    }
    return out
  }
  catch {
    return []
  }
  finally {
    if (snap) {
      try { CloseHandle(snap) } catch {}
    }
  }
}

/**
 * 取进程可执行文件的**完整路径**（失败返回空串）。
 *
 * 用途：认领分格窗口前先验明正身（见 instance-manager 的 waitNewWindow）。
 *
 * 为什么必须验：判据"窗口类名是 `Chrome_WidgetWin_1`、里面装着
 * `Chrome_RenderWidgetHostHWND`"对 **Electron**（WorkBuddy / VS Code / Discord…）
 * 和 **WebView2**（Tauri 2 应用等）**同样成立**——它们是同一个 Chromium 窗口实现。
 * 光看长相，AIQuad 会把别人的窗口当成自己的分格抢过来，退出时还会把它一起关掉。
 * 唯一可靠的区分是"这个窗口属于哪个 exe"。
 */
export function processImagePath(pid: number): string {
  if (!pid) return ''
  let h = 0
  try {
    h = Number(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))
    if (!h) return ''
    const cap = new Uint32Array(1)
    cap[0] = 1024
    const buf = Buffer.alloc(2048)
    const ok = QueryFullProcessImageNameW(h, 0, buf, cap)
    return ok ? buf.toString('utf16le', 0, cap[0] * 2) : ''
  }
  catch {
    return ''
  }
  finally {
    if (h) {
      try { CloseHandle(h) } catch {}
    }
  }
}

/**
 * 取进程创建时间（Unix 毫秒时间戳；取不到返回 0）。
 *
 * 用途：认领窗口时排除"用户自己早就开着的浏览器窗口"和 pid 复用。
 * FILETIME 是 100ns 单位、从 1601-01-01 起算，换算成 Unix 毫秒要减掉
 * 两者相隔的 11644473600 秒。
 */
export function processCreationTime(pid: number): number {
  if (!pid) return 0
  let h = 0
  try {
    h = Number(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))
    if (!h) return 0
    const creation = Buffer.alloc(8)
    const exitTime = Buffer.alloc(8)
    const kernelTime = Buffer.alloc(8)
    const userTime = Buffer.alloc(8)
    if (!GetProcessTimes(h, creation, exitTime, kernelTime, userTime)) return 0
    const filetime = creation.readBigUInt64LE(0)
    if (filetime === 0n) return 0
    return Number(filetime / 10000n) - 11644473600000
  }
  catch {
    return 0
  }
  finally {
    if (h) {
      try { CloseHandle(h) } catch {}
    }
  }
}

/** 跨进程读一段内存（读不满 size 就当失败，返回 null） */
function readMem(h: number, addr: bigint, size: number): Buffer | null {
  try {
    const buf = Buffer.alloc(size)
    const got = Buffer.alloc(8)
    if (!ReadProcessMemory(h, addr, buf, BigInt(size), got)) return null
    return got.readBigUInt64LE(0) === BigInt(size) ? buf : null
  }
  catch {
    return null
  }
}

/** 跨进程读一个指针（x64 上是 8 字节） */
function readPtr(h: number, addr: bigint): bigint {
  const b = readMem(h, addr, 8)
  return b ? b.readBigUInt64LE(0) : 0n
}

/**
 * 取进程的**完整命令行**（取不到返回空串）。
 *
 * 为什么需要它：`processImagePath` 只能回答"这是不是一个浏览器"，回答不了
 * **"这是不是我们启动的那个浏览器"** —— AIQuad 用的就是用户机器上装的那份 Chrome，
 * 用户自己开的 Chrome 窗口 exe 一模一样，光看 exe 认不出亲疏（2026-09-23 实测确认）。
 * 真正唯一的判据是命令行里的 `--user-data-dir=<本应用档案目录>`。
 *
 * Win32 没有现成 API，只能自己下到目标进程的 PEB 里掏：
 *   `NtQueryInformationProcess(ProcessBasicInformation)` → `PebBaseAddress`
 *   `PEB + 0x20` → `RTL_USER_PROCESS_PARAMETERS`
 *   `RTL_USER_PROCESS_PARAMETERS + 0x70` → `CommandLine`(UNICODE_STRING)
 *   `ReadProcessMemory` → 字符串本体
 *
 * ⚠️ `0x20` / `0x70` 是 **x64 专用**偏移。对着 32 位（WOW64）进程读会掏出垃圾，
 * 所以拿到结果后先做形态校验（命令行必然含 `.exe`），不像就返回空串，
 * 让调用方退回"只看 exe"的老判据 —— **宁可漏判，也绝不能误判成"这不是我们的窗口"**
 * （后者会把自家窗口挡在门外，那一格会一路卡到 45 秒超时，比误认还难看）。
 */
export function processCommandLine(pid: number): string {
  if (!pid) return ''
  let h = 0
  try {
    h = Number(OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid))
    if (!h) return ''
    // ① PROCESS_BASIC_INFORMATION（x64 共 48 字节），PebBaseAddress 在 +8
    const pbi = Buffer.alloc(48)
    const ret = new Uint32Array(1)
    if (NtQueryInformationProcess(h, 0, pbi, 48, ret) !== 0) return ''
    const peb = pbi.readBigUInt64LE(8)
    if (!peb) return ''
    const pp = readPtr(h, peb + 0x20n)
    if (!pp) return ''
    // ② UNICODE_STRING：Length(2) + MaximumLength(2) + 对齐(4) + Buffer(8)
    const us = readMem(h, pp + 0x70n, 16)
    if (!us) return ''
    const bytes = us.readUInt16LE(0)
    const bufPtr = us.readBigUInt64LE(8)
    if (!bytes || !bufPtr || bytes > 0x8000) return ''
    const raw = readMem(h, bufPtr, bytes)
    if (!raw) return ''
    const s = raw.toString('utf16le').replace(/\0+$/, '')
    return /\.exe/i.test(s) ? s : ''
  }
  catch {
    return ''
  }
  finally {
    if (h) {
      try { CloseHandle(h) } catch {}
    }
  }
}

/** 请求窗口正常关闭（不是强杀）。浏览器接到后会正常退出并落盘档案。 */
export function postClose(hwnd: number | bigint) {
  try {
    PostMessageW(hwnd, WM_CLOSE, 0n, 0n)
  }
  catch {}
}

/**
 * 在窗口的所有后代里按类名找子窗口，返回**可见且面积最大**的那个。
 *
 * 用途：Chromium 把网页内容渲染在一个独立的子窗口 `Chrome_RenderWidgetHostHWND` 里，
 * 它的矩形（相对主窗口）= 网页 viewport，于是不需要 CDP 就能量出
 * "浏览器自身 UI（标题栏 + 标签栏 + 地址栏）占了多少高度"。
 * 一个窗口里每个标签页都有一个这样的子窗口，但只有当前标签页那个是可见的。
 */
export function findChildByClass(parent: number | bigint, cls: string): number {
  let best = 0
  let bestArea = 0
  let cb: any = null
  try {
    cb = koffi.register((hwnd: any) => {
      const h = Number(hwnd)
      if (getClassName(h) !== cls) return true
      if (!isWindowVisible(h)) return true
      const r = getWindowRect(h)
      if (!r) return true
      const area = (r.right - r.left) * (r.bottom - r.top)
      if (area > bestArea) {
        bestArea = area
        best = h
      }
      return true
    }, EnumWindowsProcPtr)
    EnumChildWindows(parent, cb, 0n)
  }
  catch (e) {
    console.warn('[win32] findChildByClass failed', e)
  }
  finally {
    if (cb) {
      try {
        koffi.unregister(cb)
      }
      catch {}
    }
  }
  return best
}

/** Chromium 网页内容窗口类名（Chrome / Edge 通用） */
export const CHROME_RENDER_WIDGET_CLASS = 'Chrome_RenderWidgetHostHWND'

/**
 * 量出网页内容区相对窗口左上角的偏移与内衬（物理像素）。
 *
 * 返回 null 表示拿不到（例如目标不是 Chromium 浏览器窗口）。
 * 实测（Chrome 150 / 100% DPI / 标准窗口）：{ left: 8, top: 87, right: 8, bottom: 8 }，
 * 且**与窗口尺寸无关**——所以定位一次即可，不需要任何迭代校准。
 */
export function chromeContentInsets(hwnd: number | bigint): { left: number, top: number, right: number, bottom: number } | null {
  try {
    const wr = getWindowRect(hwnd)
    if (!wr) return null
    const child = findChildByClass(hwnd, CHROME_RENDER_WIDGET_CLASS)
    if (!child) return null
    const cr = getWindowRect(child)
    if (!cr) return null
    const ww = wr.right - wr.left
    const wh = wr.bottom - wr.top
    return {
      left: cr.left - wr.left,
      top: cr.top - wr.top,
      right: (wr.left + ww) - cr.right,
      bottom: (wr.top + wh) - cr.bottom,
    }
  }
  catch {
    return null
  }
}

export interface BrowserWindowInfo {
  hwnd: number
  pid: number
  title: string
  rect: { x: number, y: number, width: number, height: number }
}

/**
 * 列出桌面上所有"真正装着网页"的浏览器顶层窗口。
 *
 * 为什么不能只按类名挑：Chrome 的**对话框**（例如"无法更新 Chrome"）同样叫
 * `Chrome_WidgetWin_1`，按类名 + 尺寸挑会挑错，把后续所有窗口操作都作用在对话框上。
 * 可靠的判据是**它里面有没有 `Chrome_RenderWidgetHostHWND`**——
 * 只有承载网页的窗口才有。
 *
 * 尺寸下限刻意放到 200×150（而不是 400×300）：
 * 窄分格里的浏览器窗口只有 270px 宽，阈值定高了就认不出自己的窗口。
 * 靠"必须有网页内容"这一条已经足够排除对话框与气泡。
 */
export function listBrowserWindows(): BrowserWindowInfo[] {
  const out: BrowserWindowInfo[] = []
  let cb: any = null
  try {
    const cands: number[] = []
    cb = koffi.register((hwnd: any) => {
      const h = Number(hwnd)
      if (getClassName(h) !== 'Chrome_WidgetWin_1') return true
      if (!isWindowVisible(h)) return true
      const r = getWindowRect(h)
      if (!r) return true
      if (r.right - r.left < 200 || r.bottom - r.top < 150) return true
      cands.push(h)
      return true
    }, EnumWindowsProcPtr)
    EnumWindows(cb, 0n)
    koffi.unregister(cb)
    cb = null

    for (const h of cands) {
      if (!findChildByClass(h, CHROME_RENDER_WIDGET_CLASS)) continue
      const r = getWindowRect(h)
      if (!r) continue
      out.push({
        hwnd: h,
        pid: getWindowPid(h),
        title: getWindowText(h),
        rect: { x: r.left, y: r.top, width: r.right - r.left, height: r.bottom - r.top },
      })
    }
  }
  catch (e) {
    console.warn('[win32] listBrowserWindows failed', e)
  }
  finally {
    if (cb) {
      try {
        koffi.unregister(cb)
      }
      catch {}
    }
  }
  return out
}

export function parseHwnd(buf: Buffer | Uint8Array): number {
  if (!buf) return 0
  if (buf.length === 8) return Number(Buffer.from(buf).readBigUInt64LE(0))
  if (buf.length === 4) return Number(Buffer.from(buf).readUInt32LE(0))
  return Number(Buffer.from(buf).readBigUInt64LE(0))
}

/* ---------------- 前台窗口变化（事件驱动） ---------------- */

/**
 * `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)`：前台窗口一变就立刻回调。
 *
 * 为什么非它不可：点任意一个分格里的浏览器窗口，系统都会把它提到置顶带的顶端 ——
 * 也就是**浮到面板之上**。而那个窗口是完整的 Chrome 窗口，除了网页内容还有顶上
 * 一截标签栏 / 工具栏（平时被我们的 `SetWindowRgn` 从可视区裁掉），一旦翻到面板上面：
 *   · 第一行分格（1 / 2 格布局）那一截正好落在顶栏 → 顶栏"闪一下白"；
 *   · 第二行分格（4 格布局的 3 / 4）落在上一格的底部 → 那块既不画网页也不画面板，
 *     看上去就是一块透明区域。
 * 以前只有 200ms 轮询的 Z 序看门狗在兜，那半帧人眼看得见。
 *
 * 它是 **out-of-context** 钩子：不需要 DLL 注入，回调投递到安装线程自己的消息队列，
 * 由那个线程的消息泵取出 —— Electron 主进程正好有一条，所以在主线程安装即可。
 * 万一装不上，轮询看门狗还在，只是延迟回到 200ms（不会出现错误行为）。
 */
const WinEventProc = koffi.proto('void WinEventProc(uint64 hook, uint32 event, uint64 hwnd, int32 idObject, int32 idChild, uint32 eventThread, uint32 eventTime)')
const WinEventProcPtr = koffi.pointer(WinEventProc)
const SetWinEventHook = user32.func('SetWinEventHook', HANDLE, ['uint32', 'uint32', HANDLE, WinEventProcPtr, 'uint32', 'uint32', 'uint32'])
const UnhookWinEvent = user32.func('UnhookWinEvent', BOOL, [HANDLE])
const GetForegroundWindow = user32.func('GetForegroundWindow', HWND, [])

export const EVENT_SYSTEM_FOREGROUND = 0x0003
/** out-of-context（回调投递到本线程消息队列，不需要注入 DLL） */
const WINEVENT_OUTOFCONTEXT = 0x0000
/** 跳过本进程产生的事件：面板 / 设置窗口自己抢前台不必打扰我们 */
const WINEVENT_SKIPOWNPROCESS = 0x0002

const foregroundSubs = new Set<(hwnd: number) => void>()
/** koffi 的回调必须长期持有引用：对象被 GC 掉之后原来的函数指针就悬了 */
let winEventCbPointer: unknown = null
let foregroundHookHandle: number | bigint | null = null

/** 当前前台窗口（拿不到就是 0） */
export function foregroundWindow(): number {
  try {
    return Number(GetForegroundWindow()) || 0
  }
  catch {
    return 0
  }
}

/** 订阅前台变化；返回退订函数 */
export function watchForeground(fn: (hwnd: number) => void): () => void {
  foregroundSubs.add(fn)
  void installForegroundHook()
  return () => {
    foregroundSubs.delete(fn)
    // 最后一个订阅者退订就把钩子一并卸掉，别让系统继续朝一个没人听的回调投递事件
    if (foregroundSubs.size === 0) unwatchForegroundAll()
  }
}

function installForegroundHook() {
  if (foregroundHookHandle) return
  try {
    winEventCbPointer = koffi.register((_hook: unknown, _event: unknown, hwnd: unknown, idObject: unknown, idChild: unknown, _thread: unknown, _ts: unknown) => {
      // 只认窗口级的事件：OBJID_WINDOW(0) 且没有子对象
      if (Number(idObject) !== 0 || Number(idChild) !== 0) return
      const h = Number(hwnd) || 0
      if (!h) return
      if (process.env.AIQUAD_DEBUG_HOOK) console.log(`[win32] fg -> ${h}`)
      for (const fn of Array.from(foregroundSubs)) {
        try {
          fn(h)
        }
        catch (e) {
          console.warn('[win32] 前台变化回调出错', e)
        }
      }
    }, WinEventProcPtr)
    const handle = SetWinEventHook(
      EVENT_SYSTEM_FOREGROUND,
      EVENT_SYSTEM_FOREGROUND,
      0,
      winEventCbPointer,
      0,
      0,
      WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
    )
    if (handle) {
      foregroundHookHandle = handle
      if (process.env.AIQUAD_DEBUG_HOOK) console.log('[win32] 前台钩子已挂载')
    }
    else console.warn('[win32] SetWinEventHook 未安装成功，层级维持仍依赖轮询看门狗')
  }
  catch (e) {
    console.warn('[win32] SetWinEventHook 失败，层级维持仍依赖轮询看门狗', e)
  }
}

/** 卸载前台钩子（正常退出时调用；进程要结束时不调用也无所谓） */
export function unwatchForegroundAll() {
  if (foregroundHookHandle) {
    try {
      UnhookWinEvent(foregroundHookHandle)
    }
    catch {}
    foregroundHookHandle = null
  }
  foregroundSubs.clear()
}
