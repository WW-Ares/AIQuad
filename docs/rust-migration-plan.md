# AIQuad Rust / Tauri 迁移计划与 M0–M2 实测（2026-12-31）

> 当前分支：`rust-migration`（基于 `0.4.19`）。本文档记录 M0/M1/M2 的落地与实测情况，不改变 Electron 稳定版，也没有发版、推送或移动任何 tag。

## 1. 结论先行

- **技术路线保持不变**：Tauri 2 + Rust 后端 + 现有 HTML/CSS/JS 前端；AI 页面继续由真实 Chrome / Edge 承载，绝不改成 WebView2。
- **安装包目标已达成**：M2 重建后的 NSIS 安装包 **2.60 MB**，release 单文件 `aiquad.exe` **10.82 MB**（Electron 0.4.19 Setup 约 99 MB），且已嵌入渲染页、托盘图标、设置页和 GPL-2.0 许可证页。
- **空闲内存目标需要重新定义口径**：
  - 若看进程私有工作集（`WorkingSetPrivate`，最能代表真正独占的物理内存），Tauri 面板约 **85–91 MB**，低于 Electron 0.4.19 的约 **93 MB**，但差距没有数量级。
  - 若按此前报告口径直接累加 `WorkingSet64`，WebView2 会重复计算多个进程共享的 DLL 页面，Tauri 约 **373–376 MB**，Electron 约 **389 MB**，同样没有数量级下降。
  - 如果“空闲外壳 < 50–60 MB”是硬指标，WebView2 本身有固定开销，继续优化 Tauri 也很难达到，需要在阶段 2 前另行评估纯原生 UI（Slint / egui / Win32）。
- **登录兼容性优先于外壳**：隔离档案启动、配置、档案保护与启动参数与 0.4.19 对齐；M2 的几何看门狗、区域重施、CDP 自愈、GPU 降级粘性、日志诊断和 `WM_QUERYENDSESSION` / `WM_ENDSESSION` 链路均已在第二屏实测。完整记录见 [rust-m2-verification.md](rust-m2-verification.md)。

## 2. Workspace 结构

```text
aiquad/
  Cargo.toml                 # workspace 与统一依赖版本
  Cargo.lock                 # 锁定可复现的 Tauri 2.11.5 批次
  crates/
    aiquad-core/             # config.json v8、默认配置、迁移、加速键规范化
    aiquad-browser/          # Chrome/Edge 探测、档案安全、代理参数、浏览器启动/监管、CDP
    aiquad-win32/            # Win32 窗口枚举、落位、区域裁剪、原子文件写入、ShellExecute
    aiquad-diagnostics/      # 缓存白名单扫描/清理、诊断报告、文件日志
  src-tauri/
    tauri.conf.json          # Tauri 2 面板窗口、嵌入前端、GPL-2.0 元数据
    capabilities/default.json
    src/lib.rs               # Tauri 命令、状态、窗口生命周期、桥接后端
    src/shortcuts.rs         # 全局快捷键注册/探测、WM_HOTKEY 与关机消息钩子
    src/tray.rs              # 托盘图标、菜单与点击行为
    src/startup.rs           # 启动门、系统代理、自动清理、开机自启、GPU 降级与单实例唤醒
    src/monitor.rs           # 30ms 几何/Z 序看门狗、CDP 自愈与闲置分格清理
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
- 单实例保护：按用户数据目录生成命名互斥锁与唤醒事件；第二实例立即退出并把主实例面板唤回前台；启动门期间第二实例可直接打断等待；
- 开机自启：读写 HKCU `Software\Microsoft\Windows\CurrentVersion\Run\AIQuad`，写入 `--aiquad-autostart=1`；debug 与隔离 userData 实例绝不改真实登录项；
- 启动门：自启时先固定延时，再按当前代理/Layout 真实探测各分格网址；每轮重读系统代理，超时或手动启动都会照常继续；
- 系统代理与代理测试：注册表读取 `ProxyEnable/ProxyServer/ProxyOverride`；HTTP/HTTPS 代理做 CONNECT/HEAD，SOCKS5 做完整握手，直连做 TCP 连通；
- 缓存自动清理：启动后延迟 3 秒按 500MB 阈值检查；`cacheCleanup=exit` 在浏览器关闭后清理白名单，Cookies / Local Storage 不动；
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
- 单实例实测：第二实例启动后立即以退出码 0 结束；先通过 `WM_HOTKEY` 隐藏主实例面板，再启动第二实例，主实例面板自动恢复可见。
- 启动门实测：固定延时 5s + 网络探测，面板在 **6.40s** 出现，日志显示 `Ready`（1 轮）；启动 1s 后再启动第二实例，唤醒事件打断固定延时，面板在 **2.23s** 出现，日志显示“用户手动启动，跳过固定延时”。
- 代理探测测试：本地假 HTTP 代理验证 CONNECT 握手，本地假 SOCKS5 代理验证协商 + CONNECT 握手，均通过。
- 缓存清理测试：阈值以下不删；超过阈值只删白名单 `Cache`，`Local Storage` 保留；退出清理只在 `cacheCleanup=exit` 时执行。
- 关闭面板窗口后，应用与隔离 Chrome 进程全部退出，残留进程为 0，验证了优雅退出链路。

### 4.2 体积

| 项目 | 实测 |
|---|---:|
| Tauri debug `aiquad.exe` | 15.97 MB |
| Tauri release `aiquad.exe`（M2：看门狗、CDP 自愈、日志与启动门） | **10.82 MB** |
| Tauri NSIS Setup `AIQuad_0.4.19_x64-setup.exe`（含 GPL-2.0 许可证页） | **2.60 MB** |
| Electron 0.4.19 Setup（基线参考） | 约 99 MB |
| Electron `app.asar`（基线参考） | 约 3.7 MB |

`aiquad.exe` 已包含渲染资源，未带 WebView2 Runtime。NSIS 安装包使用 Tauri 默认的 `downloadBootstrapper` 模式：安装包本体 2.60 MB，目标机器缺少 WebView2 时由安装器联网下载 Evergreen bootstrapper；如果要求完全离线安装，可改为 `embedBootstrapper` 或离线运行时（体积会相应增加）。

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

## 5. M2 已补齐与剩余事项

### 已补齐

1. **Win32 稳定性**：30ms 几何看门狗、40/120/320/800ms 区域重施、DWM 背板与原生框架回潮修复、Z 序/置顶带维护、全屏覆盖抑制门、命令行档案归属校验、误认领窗口恢复（不关闭对方）。
2. **CDP 行为等价**：输入聚焦、断线/关闭重连、3 秒节拍回读链接拦截器并原地补装、共享会话页面 `frozen/active` 生命周期冻结与恢复。
3. **启动自愈与日志**：`startup-state.json` 粘性 GPU 降级、`AIQUAD_FORCE_GPU=1` 解除、`<userData>/logs/main.log` 2MB 轮转、诊断包含档案健康/浏览器 PID/日志尾部/启动状态。
4. **休眠与清理**：后台分格页面冻结或进程挂起、可见时恢复、闲置分格按配置延迟关闭；退出和关机前先解除挂起再优雅关闭。
5. **异步命令防死锁**：会等待管理器锁、做网络/文件/进程工作的 Tauri 命令改为异步；拖动路径不再阻塞主线程。
6. **安全与合规**：Tauri capability 收口到事件监听/取消监听；`bundle.licenseFile` 指向根目录 GPL-2.0，NSIS 安装器生成许可证页。

### 仍需确认/外部条件

1. **自动更新通道**：Tauri updater 使用自己的清单和签名公钥，与现有 `latest.yml` / `electron-updater` 不兼容。当前分支保留更新入口占位，必须在正式切换前单独确认迁移版本和更新通道。
2. **代码签名**：本机没有发布证书，未进行真实签名；需要在 CI/发布环境配置证书后签名。
3. **覆盖安装后的旧 Electron 清理**：本轮覆盖安装成功，但安装目录仍保留旧 Electron 运行库，注册表里同时存在 Tauri 与 Electron 两个卸载项；正式发布前需要确定“干净卸载旧版”或安装器自动清理策略。
4. **剩余人工回归**：中文 IME 组合输入、真实附件 OLE 拖放、NSIS 干净安装/卸载/后续版本覆盖升级。这些项目涉及真实输入法状态或现有安装目录，未在隔离目录内强行模拟。

## 6. 验证命令

```powershell
# 单元测试（49 项 Rust + 已有 Node 测试 12 项）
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

1. 先确定 Tauri 更新通道（与 Electron `latest.yml` 的迁移策略）和签名证书；
2. 在确认不会覆盖现有安装的前提下，做 NSIS 安装/卸载/覆盖升级回归；
3. 真机人工补测中文 IME 组合输入与资源管理器拖附件；
4. 按 `WorkingSetPrivate` 与整体体验决定：继续 Tauri，或为“空闲内存再砍一个数量级”另开纯原生 UI PoC；
5. 得到明确“能用”确认前，不推送、不发版、不移动 `v0.4.17` / `v0.4.18` / `v0.4.19` tag。
