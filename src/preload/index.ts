import { contextBridge, ipcRenderer } from 'electron'

/** 渲染层允许订阅的推送频道 */
const PUSH_CHANNELS = [
  'config-updated',
  'instances-updated',
  'request-rects',
  'panel-shown',
  /**
   * 主进程单方面改了穿透值（顶栏带硬保险），渲染层的缓存本地值已经不作数 ——
   * 收到就把它置 null，下一次 `mousemove` 会重新算并上报。
   * 少了这一条，"网页点不动"会以另一种形式回来（见 main/index.ts 的
   * invalidateRendererPassthrough）。
   */
  'passthrough-reset',
  'outside-click',
  'layout-changed',
  'update-status',
]

const api = {
  getConfig: () => ipcRenderer.invoke('get-config'),
  getAppInfo: () => ipcRenderer.invoke('get-app-info'),
  getDiagnostics: () => ipcRenderer.invoke('get-diagnostics'),
  copyText: (text: string) => ipcRenderer.invoke('copy-text', text),
  saveConfig: (patch: any) => ipcRenderer.invoke('save-config', patch),
  probeShortcut: (acc: string) => ipcRenderer.invoke('probe-shortcut', acc),
  shortcutIssues: () => ipcRenderer.invoke('get-shortcut-issues'),
  setPaneAi: (paneId: string, aiId: string) => ipcRenderer.invoke('set-pane-ai', paneId, aiId),
  setLayout: (layout: string) => ipcRenderer.invoke('set-layout', layout),
  paneRects: (rects: any[]) => ipcRenderer.invoke('pane-rects', rects),
  paneOcclude: (paneId: string, on: boolean, hole?: any) => ipcRenderer.invoke('pane-occlude', paneId, on, hole),
  instanceAction: (paneId: string, action: string) => ipcRenderer.invoke('instance-action', paneId, action),
  openSettings: () => ipcRenderer.invoke('open-settings'),
  checkUpdate: () => ipcRenderer.invoke('check-update'),
  getUpdateState: () => ipcRenderer.invoke('get-update-state'),
  panelToggle: () => ipcRenderer.invoke('panel-toggle'),
  panelHide: () => ipcRenderer.invoke('panel-hide'),
  panelDragStart: () => ipcRenderer.invoke('panel-drag-start'),
  panelDragMove: (dx: number, dy: number) => ipcRenderer.invoke('panel-drag-move', dx, dy),
  panelDragEnd: () => ipcRenderer.invoke('panel-drag-end'),
  /**
   * 面板按需鼠标穿透（单向高频消息，不需要回执）。
   * 渲染层每帧判断指针是否压在网页区上，只在与上次不同时打过来。
   */
  mousePassthrough: (through: boolean) => ipcRenderer.send('mouse-passthrough', through),
  syncInstances: () => ipcRenderer.invoke('sync-instances'),
  testProxy: (proxy: any, url: string) => ipcRenderer.invoke('test-proxy', proxy, url),
  openPath: (p: string) => ipcRenderer.invoke('open-path', p),
  openExternal: (url: string) => ipcRenderer.invoke('open-external', url),
  /** 扫描浏览器档案：总体积与可清理缓存体积 */
  getCacheStats: () => ipcRenderer.invoke('get-cache-stats'),
  /** 清理上述缓存（保留 Cookies / Local Storage，登录态不受影响） */
  clearCache: () => ipcRenderer.invoke('clear-cache'),
  setAlwaysOnTop: (v: boolean) => ipcRenderer.invoke('set-always-on-top', v),
  /**
   * 订阅主进程推送。
   *
   * 只放行下面这些频道：放行任意频道等于让渲染层能顺手监听内部消息
   * （包括只该给主进程看的那些），属于没必要的暴露面。
   */
  on: (channel: string, fn: (...args: any[]) => void) => {
    if (!PUSH_CHANNELS.includes(channel)) {
      console.warn(`[preload] 拒绝订阅未开放的频道：${channel}`)
      return () => {}
    }
    const listener = (_e: any, ...args: any[]) => fn(...args)
    ipcRenderer.on(channel, listener)
    return () => ipcRenderer.removeListener(channel, listener)
  },
}

contextBridge.exposeInMainWorld('aiquad', api)

export type AiquadApi = typeof api
