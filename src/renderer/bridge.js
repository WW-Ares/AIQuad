/*
 * AIQuad 渲染层桥接。
 *
 * Electron 版由 preload 注入 window.aiquad；Tauri 版没有 preload，因此在同一套
 * HTML 里先加载本文件，用 Tauri 的 invoke/listen 提供同名 API。
 * 如果 window.aiquad 已经存在（Electron），立即退出，保证两种外壳共用同一份 UI。
 */
(() => {
  if (window.aiquad) return
  const tauri = window.__TAURI__
  if (!tauri || !tauri.core || typeof tauri.core.invoke !== 'function') {
    console.error('[bridge] 未检测到 Tauri 全局 API；请确认 tauri.conf.json 开启了 withGlobalTauri')
    return
  }
  // 页面级外壳标记：Electron 版不会走到这里，CSS 因此可以只给 Tauri 启用自绘标题栏控件。
  document.documentElement.classList.add('tauri-shell')

  const invoke = tauri.core.invoke
  const PUSH_CHANNELS = [
    'config-updated',
    'instances-updated',
    'request-rects',
    'panel-shown',
    'passthrough-reset',
    'outside-click',
    'layout-changed',
    'update-status',
  ]

  const api = {
    getConfig: () => invoke('get_config'),
    getAppInfo: () => invoke('get_app_info'),
    getDiagnostics: () => invoke('get_diagnostics'),
    copyText: (text) => invoke('copy_text', { text }),
    saveConfig: (patch) => invoke('save_config', { patch }),
    probeShortcut: (acc) => invoke('probe_shortcut', { acc }),
    shortcutIssues: () => invoke('shortcut_issues'),
    setPaneAi: (paneId, aiId) => invoke('set_pane_ai', { paneId, aiId }),
    setLayout: (layout) => invoke('set_layout', { layout }),
    paneRects: (rects) => invoke('pane_rects', { rects }),
    paneOcclude: (paneId, on, hole) => invoke('pane_occlude', { paneId, on, hole: hole ?? null }),
    instanceAction: (paneId, action) => invoke('instance_action', { paneId, action }),
    openSettings: () => invoke('open_settings'),
    checkUpdate: () => invoke('check_update'),
    getUpdateState: () => invoke('get_update_state'),
    panelToggle: () => invoke('panel_toggle'),
    panelHide: () => invoke('panel_hide'),
    panelDragStart: () => invoke('panel_drag_start'),
    panelDragMove: (dx, dy) => invoke('panel_drag_move', { dx, dy }),
    panelDragEnd: () => invoke('panel_drag_end'),
    settingsWindowAction: (action) => invoke('settings_window_action', { action }),
    mousePassthrough: (through) => invoke('mouse_passthrough', { through }),
    syncInstances: () => invoke('sync_instances'),
    testProxy: (proxy, url) => invoke('test_proxy', { proxy, url }),
    openPath: (path) => invoke('open_path', { path }),
    openExternal: (url) => invoke('open_external', { url }),
    getCacheStats: () => invoke('get_cache_stats'),
    clearCache: () => invoke('clear_cache'),
    setAlwaysOnTop: (value) => invoke('set_always_on_top', { value }),
    on: (channel, fn) => {
      if (!PUSH_CHANNELS.includes(channel)) {
        console.warn(`[bridge] 拒绝订阅未开放的频道：${channel}`)
        return () => {}
      }
      let disposed = false
      let unlisten = null
      tauri.event.listen(channel, (event) => fn(event.payload)).then((off) => {
        if (disposed) off()
        else unlisten = off
      }).catch((err) => console.warn(`[bridge] 订阅 ${channel} 失败`, err))
      return () => {
        disposed = true
        if (unlisten) unlisten()
        unlisten = null
      }
    },
  }

  Object.defineProperty(window, 'aiquad', {
    value: api,
    configurable: true,
    enumerable: true,
    writable: false,
  })
})()
