# AIQuad 外壳方案评估（2026-12-30）

> 2026-12-31 更新：`rust-migration` 分支已完成 M1 PoC 与 M2 稳定性补齐：NSIS 安装包 **2.60 MB**（含 GPL-2.0 许可证页），release 单文件 **10.82 MB**；私有工作集约 85–91 MB（`WorkingSetPrivate`），与 Electron 0.4.19 的约 93 MB 同级，未出现数量级下降。Win32 看门狗/区域重施/CDP 自愈/GPU 降级/日志诊断与关机链路已在第二屏实测，详见 [rust-migration-plan.md](rust-migration-plan.md) 与 [rust-m2-verification.md](rust-m2-verification.md)。

> 结论先行：**如果硬目标是“安装包显著变小 + 空闲外壳内存显著降低”，Electron 外壳已经到上限，必须换外壳；但不建议换掉“真实 Chrome/Edge 页面”这条主线。** 推荐优先评估 **Tauri 2（Rust 后端 + 现有 HTML/CSS/JS UI）**；如果团队更偏 C#，**WPF/WinUI 3** 是可行替代。全 Rust 原生 UI 只在极致体积/内存目标下考虑。

## 1. 当前实测基线

用 `scripts/shell-metrics.js` 在已安装的 0.4.17 上只读采样（2026-12-30）：

| 项目 | 实测值 |
|---|---:|
| Setup 安装包 | 99.2 MB（104,001,551 字节） |
| 本地 Portable | 未生成（0） |
| `build/win-unpacked/AIQuad.exe` | 234.7 MB |
| `resources/app.asar` | 3.7 MB |
| AIQuad 外壳进程 | 4 个，工作集 425.6 MB / 私有 179.4 MB |
| AI 页面 Chrome（一个共享档案） | 10 个进程，工作集 909.3 MB / 私有 539.3 MB |

关键判读：

- 安装包的大头是 **Electron/Chromium 运行时**，不是应用代码：`app.asar` 只有 3.7 MB。
- AI 页面是外部真实 Chrome/Edge，**换外壳不会减少这部分内存**；上表的 909.3 MB 与外壳方案无关。
- 外壳本身 4 个进程约 425.6 MB 工作集，是空闲内存优化能动的部分；Electron 架构下可优化空间有限，不能降到 Tauri/WPF 的量级。
- `electron-builder` 开 `compression: maximum` 只能小幅压缩安装包，无法改变 Electron 运行时体积。

## 2. 候选方案对比

> 下表中的 Tauri/WPF/纯 Rust 数字是**估算范围**，必须以 PoC 实测为准；Electron 是当前实测。

| 方案 | 安装包 | 空闲外壳内存 | 优点 | 代价/风险 | 结论 |
|---|---:|---:|---|---|---|
| Electron + 持续优化（当前） | ~95–105 MB | ~300–450 MB | 现有代码/UI/Win32/更新链路全部保留；风险最低 | 无法显著降低安装包和空闲内存 | 当前版本继续用；不满足硬性瘦身目标 |
| Tauri 2 + Rust 后端 + WebView2 UI | **实测 2.60 MB** | **实测私有约 85–91 MB** | 安装包数量级下降；可复用现有 HTML/CSS/JS；Rust 适合 Win32/进程监管 | 主进程已迁移；WebView2 仍是 Chromium；更新通道、签名、IME/拖放/安装升级仍需发布前确认 | **当前推荐；M2 已实测** |
| WPF / WinUI 3 | 约 10–40 MB（取决于自包含/依赖运行时） | 约 60–150 MB | Windows 原生、C#/XAML 成熟；不依赖 WebView2 也可做 UI | 要重写面板/设置页/动画/托盘/快捷键/更新；XAML 开发成本高 | 团队偏 C# 时的替代方案 |
| 纯 Rust 原生 UI（egui/Slint/Win32） | 约 5–15 MB | 约 20–60 MB | 体积和外壳内存最小；单 exe 友好 | UI 质感、中文输入法、无障碍、动画、设置页成本最高 | 只在极致轻量目标下考虑 |
| 仅 Rust sidecar / N-API 原生模块 | 基本不变 | 基本不变 | 可替换 Win32/进程监管，提升可靠性；不用重写 UI | 对安装包/空闲内存没有实质帮助；多一套双语言工程 | 不作为瘦身方案；可作为可靠性增强 |
| WebView2/Electron webview 替代真实 Chrome | 可能变小 | 不一定 | 看似少一层浏览器 | 登录兼容性、反“内嵌浏览器”风控、中文输入法、Passkey 风险 | **明确不推荐** |

## 3. 为什么首选 Tauri 2 而不是直接全 Rust

1. **UI 可以复用**：现有面板/设置页是原生 HTML/CSS/JS，没有 React 等重框架；Tauri 的 WebView 前端可以继续用同一套页面，主要改 `window.aiquad` 桥接层。
2. **后端 Rust 更适合这个项目真正难的部分**：Win32 窗口/区域/DWM、Chrome 进程监管、CDP WebSocket、配置与启动门。Rust 的 `windows` crate 比 koffi 更适合长期做类型安全封装。
3. **不需要重写 AI 页面**：AI 页面仍由真实 Chrome/Edge 承载，保留登录态、反自动化、输入法、Passkey 和站点风控兼容性。
4. **全 Rust 原生 UI 的成本不划算**：面板动画、设置页、中文输入法、无障碍、托盘/热键、更新提示都要从零做，开发速度会明显下降；除非“空闲内存 < 60 MB”是硬指标，否则不建议。

## 4. 推荐迁移路线（当前已在 `rust-migration` 分支推进到 M2）

### 阶段 0：保留 Electron 作为稳定版

- 继续完成/验证当前的可靠性、Profile 安全、关机、看门狗、诊断、CI 工作。
- 保持 Electron 版本可发布、可回滚；不在同一版本里直接切换外壳。

### 阶段 1：Tauri PoC（只验证核心链路）

范围建议：

- 面板窗口 + 设置窗口（复用现有 HTML/CSS/JS 和 `window.aiquad` 桥接层）；
- 配置读写（兼容当前 `config.json`）、托盘、全局快捷键；
- 浏览器探测、`--user-data-dir` 启动、Win32 落位/裁剪/置顶/穿透；
- 实测 Setup 体积、空闲外壳内存、启动耗时、Alt+Space 响应。

**验收门槛**：安装包明显小于 50 MB、空闲外壳内存明显低于当前约 425 MB、面板交互无明显退化；不通过就保留 Electron，不进入完整迁移。

### 阶段 2：补齐功能等价

- CDP 链接拦截、聚焦/重载、代理、启动网络门、缓存清理；
- 全屏覆盖模式、DWM 背板/原生窗框、Z 序/几何看门狗；
- 自动更新与安装包签名/升级通道；
- 现有回归脚本迁移为 Rust/Node 双跑或端到端测试。

### 阶段 3：发布与迁移

- Tauri 版本使用新的更新清单/安装包格式；
- 旧 Electron 客户端需要保留一个迁移版本或明确的手动升级说明；
- 这会改变当前 `latest.yml` / `electron-updater` 的发版约定，**需要单独确认**，不能和普通小版本混在一起。

## 5. 主要风险清单

- **WebView2 运行时**：Windows 10/11 通常已装，但仍需处理缺失/修复场景；可考虑安装包带 Evergreen bootstrapper。
- **透明/无边框/置顶/鼠标穿透**：Electron 里踩过的 DWM、区域、DPI、全屏问题，Tauri/Wry 需要重新验证。
- **CDP 与 `--remote-debugging-port`**：保留真实 Chrome 方案时，CDP 连接、链接拦截和页面生命周期冻结要移植到 Rust。
- **自动更新与发版格式**：Tauri updater 与 `electron-updater`/`latest.yml` 不兼容；这是迁移中最大的产品/发布决策。
- **代码签名与 GPL-2.0 合规**：安装包、依赖许可证、更新签名需要同步处理。
- **UI/输入法/无障碍**：WebView2 方案风险较低，但仍需在中文输入法、缩放、多屏、读屏下实测。

## 6. 最终建议

- **如果目标只是“把当前版本做稳、减少 CPU/隐藏分格占用”**：继续 Electron + 已完成/计划的优化，成本最低。
- **如果目标明确是“安装包 < 50 MB、空闲外壳内存明显低于 430 MB”**：Electron 做不到，建议立项 **Tauri 2 PoC**；先复用现有 UI 和真实 Chrome 页面，只重写外壳/主进程，不重写 AI 页面。
- **不建议**：直接全 Rust 重写 UI，或把 AI 页面换成 WebView2/Electron webview。前者成本过高，后者会破坏本项目最核心的登录/兼容性优势。