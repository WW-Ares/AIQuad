/*
 * Tauri 版设置窗口的自绘标题栏交互。
 * Electron 版已有系统 titleBarOverlay，window.aiquad 上不存在 settingsWindowAction，
 * 本脚本会直接退出，不改变 Electron 行为。
 */
(() => {
  const action = window.aiquad?.settingsWindowAction
  if (typeof action !== 'function') return
  const fire = (name) => {
    try { void Promise.resolve(action(name)).catch(() => {}) } catch {}
  }
  const $ = (id) => document.getElementById(id)
  $('st-win-min')?.addEventListener('click', () => fire('minimize'))
  $('st-win-max')?.addEventListener('click', () => fire('toggle-maximize'))
  $('st-win-close')?.addEventListener('click', () => fire('close'))
  const head = document.querySelector('.st-head')
  if (!head) return
  head.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return
    if (e.target.closest('button, input, select, textarea, a')) return
    fire('drag')
  })
  head.addEventListener('dblclick', (e) => {
    if (e.target.closest('button, input, select, textarea, a')) return
    fire('toggle-maximize')
  })
})()