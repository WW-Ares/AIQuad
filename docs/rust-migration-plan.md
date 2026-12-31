# AIQuad Rust / Tauri 迁移计划与 M1 PoC 实测（2026-12-31）

> 当前分支：`rust-migration`（基于 `0.4.19`，提交 `8b55e82`）。本文档记录 M0/M1 PoC 的实际落地情况，不改变 Electron 稳定版，也没有发版、推送或移动任何 tag。

## 1. 结论先行

- **技术路线保持不变**：Tauri 2 + Rust 后端 + 现有 HTML/CSS/JS 前端；AI 页面继续由真实 Chrome / Edge 承载，绝不改成 WebView2。
- **安装包目标已达成**：NSIS 安装包 **2.46 MB**，release 单文件 `aiquad.exe` **10.27 MB**（Electron 0.4.19 Setup 约 99 MB），且已嵌入渲染页、托盘图标和设置页。
- **空闲内存目标需要重新定义口径**：
  - 若看进程私有工作集（`WorkingSetPrivate`，最能代表真正独占的物理内存），Tauri 面板约 **85–91 MB**，低于 Electron 0.4.19 的约 **93 MB**，但差距没有数量级。
  - 若按此前报告口径直接累加 `WorkingSet64`，WebView2 会重复计算多个进程共享的 DLL 页面，Tauri 约 **373–376 MB**，Electron 约 **389 MB**，同样没有数量级下降。
  - 如果“空闲外壳 < 50–60 MB”是硬指标，WebView2 本身有固定开销，继续优化 Tauri 也很难达到，需要在阶段 2 前另行评估纯原生 UI（Slint / egui / Win32）。
- **登录兼容性优先于外壳**：PoC 已验证能用隔离档案启动 Chrome；配置、档案保护、启动参数与 0.4.19 对齐。0.4.19 的 Windows `WM_QUERYENDSESSION` / `WM_ENDSESSION` 同步关闭浏览器链路已迁移并实测。

## 2. Workspace 结构

```text
aiquad/
  Cargo.toml                 # workspace 与统一依赖版本
  Cargo.lock                 # 锁定可复现的 Tauri 2.11.5 批次
  crates/
    aiquad-core/             # config.json v8、默认配置、迁移、加速键规范化
    aiquad-browser/          # Chrome/Edge 探测、档案安全、代理参数、浏览器启动/监管、CDP
    aiquad-win32/            # Win32 窗口枚举、落位、区域裁剪、原子文件写入、ShellExecute
    aiquad-diagnostics/      # 缓存白名单扫描/清理、诊断报告
  src-tauri/
    tauri.conf.json          # Tauri 2 面板窗口、嵌入前端、GPL-2.0 元数据
    capabilities/default.json
    src/lib.rs               # Tauri 命令、状态、窗口生命周期、桥接后端
    src/shortcuts.rs         # 全局快捷键注册/探测、WM_HOTKEY 与关机消息钩子
    src/tray.rs              # 托盘图标、菜单与点击行为
    src/main.rs              # 入口与 --self-test
  src/renderer/
    bridge.js                # window.aiquad 的 Tauri 实现（Electron 下自动让位）
    main.html / settings.html# 仅增加 bridge.js 引用，UI 代码不变
```

### 版本锁定说明

Tauri 2.11.5 发布时依赖 `tauri-runtime-wry 2.11.4`、`tauri-runtime 2.11.3`、`tauri-utils 2.9.3`、`tauri-macros/codegen/build 2.6.3`，但这些依赖使用了 caret 范围。Cargo 重新解析时会拉到 `tauri-runtime-wry 2.12.5` 等不兼容批次，导致 Tauri 自身无法编译。`src-tauri/Cargo.toml` 已显式锁定上述版本，`Cargo.lock` 作为第二道保险；不要随意 `cargo update` 这些包。

## 3. M0 / M1 已完成

### M0：基线与配置兼容

- 创建 Cargo workspace，`cargo check --workspace --locked`、`cargo test --workspace --locked` 全绿。
- 兼容现有 `config.json` v8：顶层浅合并、嵌套对象深合并、数组替换、未知字段保留；布局 `3 → 2`、旧快捷键清理、加速键规范化、`qwen` 历史 URL/名称迁移；`panes`、AI 清单、窗口比例、清理阈值等归一化；损坏 JSON 只告警、不覆盖原文件。
- **用户数据目录显式沿用 `%APPDATA%\aiquad`**，不使用 Tauri 默认的 identifier 目录，否则读不到旧配置和登录档案。`AIQUAD_USER_DATA_DIR` 仅作为隔离测试覆盖项。
- 浏览器档案读写保留 `Local State.os_crypt`、`Preferences` 未知字段；解析失败的 JSON 不覆盖写回；原子写入保留原文件。
- 浏览器探测顺序与 Electron 版一致：标准路径、版本子目录、HKCU/HKLM App Paths。

### M1：Tauri 面板与核心链路 PoC

已接通：

- 面板窗口 + 设置窗口，复用 `src/renderer` 现有 HTML/CSS/JS；
- `bridge.js` 提供 29 个 `window.aiquad` 方法；Electron 版预制 `window.aiquad` 存在时自动跳过，避免双桥接；
- 配置读取/保存、应用信息、诊断、缓存扫描/清理、更新状态占位；
- 托盘图标、托盘菜单（显示/隐藏、设置、退出）与左键单击切换面板；
- Win32 `RegisterHotKey` 全局快捷键：配置注册、占用探测、`probeShortcut`、`WM_HOTKEY` 回调，支持呼出和 1/2/4 格布局切换；
- Win32 面板消息子类：`WM_QUERYENDSESSION` 放行，`WM_ENDSESSION` 同步执行 `WM_CLOSE` 并等待浏览器退出，保留 0.4.19 的关机落盘修复；
- 浏览器探测、共享/独立档案路径、`--user-data-dir` 启动、标准窗口模式、0.4.19 同款防自动化/后台保活/代理参数；
- 轻量 CDP 客户端（Tungstenite，仅本机 WebSocket）：`DevToolsActivePort` 读取、页面目标发现、`Runtime.enable` + `Page.enable`、站外链接拦截脚本、`Runtime.consoleAPICalled` 回传、`Page.reload`；
- Win32 落位与 `Chrome_RenderWidgetHostHWND` 实测内衬；`SetWindowRgn` 裁掉浏览器标题栏/标签栏/地址栏；
- 面板 HWND 输入区域：把就绪分格从面板区域中挖掉，顶栏与 AI 选择器保留，等价实现“网页可点、面板 UI 可点”的穿透；
- 窗口拖动、置顶、隐藏/显示、分格切换、AI 切换、重载/重启；
- 退出时 `WM_CLOSE` + 最长等待 4 秒，关闭浏览器窗口后再退出；不按映像名强杀 Chrome。
## 4. 实测结果（2026-12-31，第二屏隔离运行）

> 测试使用独立 `AIQUAD_USER_DATA_DIR` 和 `--remote-debugging-port=9333`，未触碰真实 `%APPDATA%\aiquad\profiles`。所有窗口都落在第二屏（面板 `-400,-831 400×2215`，设置 `-1140,-199 1018×997`）。

### 4.1 运行验证

- 通过 WebView2 CDP 验证：
  - 页面为 `http://tauri.localhost/main.html`；
  - `window.aiquad` 存在，29 个方法齐全；
  - `getConfig()` 返回 `version: 8`、布局 `1`、11 个 AI、默认分格正确；
  - `getAppInfo()` 返回 Chrome `158.0.8127.108` 与 Edge `159.0.4402.78`；
  - `openSettings()` 后出现 `settings.html`，页面显示 `v0.4.19`、Chrome 信息与缓存统计，说明设置页 bridge 与命令链路可用。
- Chrome 以隔离档案启动 DeepSeek，窗口区域被裁成 `390×2169`（web viewport），位置在第二屏范围内；菜单/顶栏/选择器由面板保留。Chrome 自身有约 641px 的最小外窗口宽，`SetWindowRgn` 会把超出分格的区域裁掉，因此可见和可点击区域仍在第二屏内。
- 全局快捷键 `Ctrl+Alt+Shift+1/2/3/4` 注册无 issue；`probeShortcut` 对已占用快捷键返回 `{ok:true}`、对非法组合返回 `invalid`、对空闲组合返回 `ok`；向面板发送 `WM_HOTKEY` 可隐藏并再次显示面板。
- 模拟 Windows 关机消息：`WM_QUERYENDSESSION` 返回 `1`；`WM_ENDSESSION(wParam=1)` 同步关闭 10 个隔离 Chrome 进程（0 残留），应用进程保持运行，验证了 0.4.19 的落盘修复在 Tauri 版生效。
- DeepSeek 页面通过 CDP 验证 `window.__aiquadLinkHooked === 2` 且 `window.__aiquadLinkHandler` 为函数，说明 `Page.enable` + `Page.addScriptToEvaluateOnNewDocument` 在重定向后的新文档仍生效。
- 关闭面板窗口后，应用与隔离 Chrome 进程全部退出，残留进程为 0，验证了优雅退出链路。

### 4.2 体积

| 项目 | 实测 |
|---|---:|
| Tauri debug `aiquad.exe` | 15.81 MB |
| Tauri release `aiquad.exe`（嵌入前端、托盘与 CDP） | **10.27 MB** |
| Tauri NSIS Setup `AIQuad_0.4.19_x64-setup.exe` | **2.46 MB** |
| Electron 0.4.19 Setup（基线参考） | 约 99 MB |
| Electron `app.asar`（基线参考） | 约 3.7 MB |

`aiquad.exe` 已包含渲染资源，未带 WebView2 Runtime。NSIS 安装包使用 Tauri 默认的 `downloadBootstrapper` 模式：安装包本体 2.46 MB，目标机器缺少 WebView2 时由安装器联网下载 Evergreen bootstrapper；如果要求完全离线安装，可改为 `embedBootstrapper` 或离线运行时（体积会相应增加）。

### 4.3 外壳内存（面板单独运行，浏览器页面另计）

| 外壳 | 进程数 | `WorkingSet64` 累加 | `PrivateBytes` 累加 | `WorkingSetPrivate` 累加 |
|---|---:|---:|---:|---:|
| 已安装 Electron 0.4.19 | 4 | 388.9 MB | 160.1 MB | 92.6 MB |
| Tauri 2 PoC（默认 GPU） | 7 | 372.5 MB | 212.8 MB | 90.6 MB |
| Tauri 2 PoC（`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--disable-gpu`） | 7 | 376.4 MB | 114.2 MB | 84.5 MB |

判读：

- `WorkingSet64` 是各进程工作集直接相加，共享的 WebView2/Chromium DLL 会被重复计数，不能当作唯一物理占用；`WorkingSetPrivate` 更适合回答“这个外壳真正独占了多少物理内存”。
- 默认 GPU 下，Tauri 与 Electron 的 `WorkingSetPrivate` 基本同级（约 91 vs 93 MB）；关闭 WebView2 GPU 后可降到约 85 MB，同时 `PrivateBytes` 从 213 MB 降到 114 MB。面板 UI 较简单时可继续评估关闭 GPU 的观感与 CPU 影响。
- 设置窗口打开时会多一个 WebView2 renderer，实测外壳 `WorkingSet64` 约 506 MB、`PrivateBytes` 约 286 MB；因此不能让设置窗口常驻，只能按需打开并及时释放。
- **结论**：Tauri PoC 在体积上是数量级胜利；在空闲内存上只有小幅改善，不是数量级胜利。若产品硬指标是“WS64 累加 < 200 MB”或“< 60 MB”，应停止把 WebView2 当作瘦身方案，转向纯原生 UI 评估。

## 5. 当前缺口（进入 M2 前必须补齐）

1. **CDP 完整行为等价**：站外链接拦截与 `Page.reload` 已接通；仍缺选区聚焦、断线重连、链接拦截器周期自愈、页面生命周期冻结/恢复。
2. **Win32 稳定性**：区域重施（40/120/320/800ms）、DWM 背板/边框处理、Z 序看门狗、全屏覆盖门、误认领自愈、按命令行校验档案归属。
3. **启动与代理**：系统代理探测、代理连通性完整测试、开机等待网络/延时启动门、缓存自动清理。
4. **单实例与自启动**：single-instance guard、Run 键注册、开机自启参数与“先等网络再显示面板”。
5. **自动更新与发布**：Tauri updater / NSIS 签名升级通道、与现有 `latest.yml` / `electron-updater` 的迁移策略。
6. **安全与合规**：Tauri 自定义命令权限收口、GPL-2.0 许可证文件随包、升级包签名。
7. **交互回归**：真实第二屏验证拖动、置顶、输入法、附件拖放、菜单挖洞、全屏覆盖、安装/卸载/覆盖升级。

## 6. 验证命令

```powershell
# 单元测试（28 项 Rust + 已有 Node 测试 12 项）
cargo test --workspace --locked
npm test

# 无窗口自检：不读取真实用户档案、不占屏幕
cargo build -p aiquad-tauri --locked
.\target\debug\aiquad.exe --self-test

# 生成 NSIS 安装包（需要 Rust/Cargo 在 PATH 中）
npx --yes @tauri-apps/cli@2.11.5 build --bundles nsis

# 隔离 GUI 冒烟（仅第二屏；不要在真实档案上做写入验证）
$env:AIQUAD_USER_DATA_DIR = "$PWD\.tmp\rust-poc-manual"
$env:AIQUAD_POC_MONITOR = 'secondary'
.\target\debug\aiquad.exe
```

可选内存对照：

```powershell
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = '--disable-gpu'
```

## 7. 下一步建议

按顺序推进：

1. 单实例保护与开机自启（含 `--autostart` 标记和启动等待门）；
2. 系统代理探测、完整代理测试和空闲期缓存自动清理；
3. Win32 稳定性：DWM 背板/边框、区域重施、Z 序/全屏看门狗、档案占用校验；
4. CDP 聚焦、断线重连、链接钩子周期自愈；
5. 真实第二屏交互回归（拖动、置顶、IME、拖放、菜单挖洞、全屏）以及 NSIS 安装/卸载/覆盖升级；
6. 自动更新、签名、GPL-2.0 许可证随包；
7. 在 M2 完成后再次按 `WorkingSetPrivate` 与总体体验决策：继续 Tauri，或为“空闲内存再砍一个数量级”另开纯原生 UI PoC。
