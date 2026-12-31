<p align="center">
  <img src="src/renderer/assets/logo.png" width="120" alt="AIQuad">
</p>

<h1 align="center">AIQuad</h1>

<p align="center">
  Windows 多 AI 贴边面板 · 1/2/4 分格同开 · 共享登录态
</p>

<p align="center">
  <a href="https://github.com/WW-Ares/AIQuad/releases/latest"><img alt="release" src="https://img.shields.io/github/v/release/WW-Ares/AIQuad?label=release"></a>
  <img alt="platform" src="https://img.shields.io/badge/platform-Windows%2010%2F11-blueviolet">
  <img alt="tauri" src="https://img.shields.io/badge/Tauri-2.x-24C8DB?logo=tauri&logoColor=white">
  <img alt="rust" src="https://img.shields.io/badge/Rust-desktop-orange?logo=rust&logoColor=white">
  <img alt="license" src="https://img.shields.io/badge/license-GPL--2.0-blue">
</p>

---

AIQuad 是一个面向 Windows 的 AI 快捷调用工具：按 `Alt+Space` 从任何窗口呼出贴边面板，在 1/2/4 个分格里同时使用 ChatGPT、Gemini、Claude、DeepSeek 等 AI。

**0.5.0 起外壳已从 Electron 切换为 Rust / Tauri 2。** AI 页面仍然由真实的 Chrome / Edge 进程承载，不改成 WebView2，因此登录态、中文输入法、Passkey 与站点风控兼容性保持不变。

## 功能

- **`Alt+Space` 随时呼出**：贴边面板呼出/收起，不用回桌面找浏览器。
- **1 / 2 / 4 分格**：单页、上下两格、2×2 四格；每格独立选 AI，布局随时切换。
- **多 AI 切换**：内置 ChatGPT / Gemini / Grok / Claude / Perplexity / DeepSeek / Kimi / 千问 / 豆包 / 元宝 / 智谱清言，也可以自己添加站点。
- **登录一次，全格可用**：默认所有分格共用一份浏览器档案；关掉共享后，每格是独立档案。
- **位置与宽度可调**：左停 / 右停，20%–60% 宽度，滑块和预设即时生效。
- **代理设置**：跟随系统 / HTTP / HTTPS / SOCKS5 / 直连；共享会话下为进程级全局代理，关闭登录态共享后可按 AI 分流。
- **设置即时生效**：没有“保存并应用”，改完当场写入配置。
- **缓存与闲置清理**：按档案查看体积，自动/手动清理 Cache / Code Cache；后台分格可休眠，闲置分格可自动关闭。
- **托盘常驻与更新**：面板关闭后驻留托盘；0.5.x 使用 Tauri updater 检查更新。
- **外链交给系统浏览器**：分格内点外部链接不会替换当前 AI 页面，站内链接仍然原地跳转。

## 界面截图

<p align="center">
  <img src="docs/screenshot-desktop.png" width="830" alt="AIQuad 贴边面板">
</p>

<p align="center">
  <img src="docs/screenshot-1pane.png" width="400" alt="AIQuad 单页布局">
  <img src="docs/screenshot-4panes.png" width="400" alt="AIQuad 2×2 四格布局">
</p>

## 安装

从 [Releases](https://github.com/WW-Ares/AIQuad/releases/latest) 下载 Windows 安装包：

- `AIQuad_0.5.0_x64-setup.exe`：Tauri NSIS 安装包，默认按当前用户安装。
- 目标机器需要 Windows 10/11 和 WebView2 Runtime；大多数 Windows 10/11 已自带，缺失时安装器会联网安装 Evergreen Runtime。

### 从 0.4.x Electron 升级

0.4.x 用户**手动下载并安装一次 0.5.0** 即可：

- 配置和登录档案继续保存在 `%APPDATA%\aiquad`，不会被安装器删除。
- 若覆盖到原 Electron 安装目录，安装器会清理已知 Electron 运行库与旧卸载项。
- 旧版 `electron-updater` 的 `latest.yml` 不会用于跨外壳更新；0.5.0 安装后由 Tauri updater 接管后续 `0.5.x` 更新。

> 安装包当前没有 Authenticode 代码签名，首次运行可能触发 Windows SmartScreen。点「更多信息」→「仍要运行」即可；也可以从源码自行构建。

## 源码运行与构建

要求：Windows 10/11、Rust 1.98+、Node.js 20+、已安装 Chrome 或 Edge。

```powershell
npm ci
npm test
cargo test --workspace --locked
npm run bundle
```

产物在：

```text
target\release\aiquad.exe
target\release\bundle\nsis\AIQuad_0.5.0_x64-setup.exe
```

发布构建需要 Tauri updater 私钥：

```powershell
$env:TAURI_SIGNING_PRIVATE_KEY_PATH = 'C:\path\to\tauri-updater.key'
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = ''
npm run bundle
npm run generate:updater
```

`generate:updater` 会生成 `build/latest.json`、`build/SHA256SUMS.txt` 和 `build/release-notes.md`。

## 数据与配置

```text
%APPDATA%\aiquad\
├─ config.json
├─ profiles\
├─ logs\main.log
└─ startup-state.json
```

- `config.json` 保持 v8 格式，Electron 0.4.x 与 Tauri 0.5.x 双向兼容。
- `profiles/` 是真实 Chrome/Edge 的浏览器档案；共享模式为 `shared/`，独立模式按分格分目录。
- `logs/main.log` 是主进程日志，诊断页可复制不含 Cookie 值的健康报告。

## 目录结构

```text
crates/
  aiquad-core/            配置 v8、迁移、加速键
  aiquad-browser/         Chrome/Edge 探测、档案安全、代理、启动监管、CDP
  aiquad-win32/           Win32 窗口落位、区域裁剪、DWM/Z 序、进程与消息
  aiquad-diagnostics/     缓存清理、诊断报告、文件日志
src-tauri/
  src/lib.rs              Tauri 命令、窗口生命周期、updater、托盘桥接
  src/shortcuts.rs        全局快捷键、WM_HOTKEY、关机消息钩子
  src/startup.rs          启动门、系统代理、开机自启、GPU 降级
  src/monitor.rs          30ms 几何/Z 序看门狗、CDP 自愈、闲置清理
  nsis/installer-hooks.nsh 旧 Electron 运行库/卸载项迁移清理
  tauri.conf.json         窗口、NSIS、GPL-2.0、updater 配置
src/renderer/             面板与设置页 UI（与 Electron 0.4.x 共用样式）
```

## 测试

```powershell
cargo fmt --all -- --check
cargo check --workspace --locked
cargo test --workspace --locked
npm test
npm run check:release
```

第二屏隔离回归记录见 [docs/rust-m2-verification.md](docs/rust-m2-verification.md)，迁移决策见 [docs/rust-migration-plan.md](docs/rust-migration-plan.md) 与 [docs/shell-options.md](docs/shell-options.md)。

## 已知限制

- 开启「登录态共享」时所有分格共用一个 Chrome 进程，只能走全局代理；按 AI 分流需关闭该开关。
- 4 格全开且关闭共享时会启动多个 Chrome 进程，内存占用主要由浏览器页面决定，不由 AIQuad 外壳决定。
- 浏览器窗口是独立原生窗口，浮层只能靠区域挖洞让位，不能超出分格边界。
- 分格宽度过窄时部分站点会自行切到移动/窄屏版式，属站点行为。
- 安装包当前未接 Authenticode 证书；Tauri updater 的独立 minisign 签名已配置。

## 许可证

[GPL-2.0](LICENSE) © 2026 WW-Ares、Codex 与 AI 协作