# AIQuad Rust / Tauri M2 稳定性验证记录（2026-12-31）

> 分支：`rust-migration`。所有 GUI 与桌面操作均在第二屏执行；浏览器档案均位于 `.tmp` 隔离目录，未读取或写入真实 `%APPDATA%\aiquad\profiles`。

## 1. 环境与隔离方式

- 主屏：`2560x1440`，副屏：`x=-1280, y=-831, 1280x2275`。
- 隔离变量：`AIQUAD_USER_DATA_DIR=.tmp\rust-*`、`AIQUAD_POC_MONITOR=secondary`。
- 隔离实例的 WebView2 数据目录被显式写到 `<AIQUAD_USER_DATA_DIR>\webview2`，测试之间不共享 UI 缓存。
- 浏览器启动/关闭均走 `WM_CLOSE` 优雅退出，没有按映像名强杀 Chrome 或 AIQuad。

## 2. 自动化测试

| 项目 | 结果 |
|---|---:|
| `cargo test --workspace --locked` | **49 项通过**（browser 23 / core 7 / diagnostics 5 / tauri 10 / win32 4） |
| `npm test` | **12 项通过** |
| `cargo fmt --all -- --check` | 通过 |
| `git diff --check` | 通过 |

## 3. 第二屏真实交互回归

| 场景 | 验证结果 |
|---|---|
| 面板定位 | 面板严格落在副屏工作区；拖到 `x=-470,y=-791` 后浏览器窗口同步跟随 |
| 置顶切换 | `alwaysOnTop=false` 时面板与分格均退出置顶带且面板在分格上方；恢复后两者同回置顶带 |
| 1/2/4 格切换 | `p1..p4` 全部 `ready`；4 格时每个 Chrome 窗口仅宽 208–209px，未被 Chrome 最小宽度钳制 |
| 浏览器区域裁剪 | 4 格逐格检查：内容中心在区域内、AI 开关锚点中心在区域外；面板侧分格中心挖穿、锚点补回 |
| 菜单临时挖洞 | 展开 `p1` 菜单后菜单中心在浏览器区域外；关闭菜单并把指针移回分格后面板挖穿恢复 |
| 实际命中测试 | `WindowFromPoint(分格内容中心)` 返回对应 Chrome HWND；`WindowFromPoint(AI 开关中心)` 返回 AIQuad 面板 HWND |
| 后台休眠/恢复 | `hibernateBackground=true` 切到 2 格后 `p3/p4` 为 `suspended`，切回 4 格后全部恢复 `ready` |
| 闲置分格清理 | 切到 1 格并把清理延迟设为 1 分钟；超时后 `p2/p3/p4` 被优雅关闭，只保留 `p1:ready`，区域仍正确 |
| CDP 链接钩子 | 4 个分格页面均回读 `window.__aiquadLinkHooked === 2`；手动把 ChatGPT 页标记改为 0 后约 3 秒由看门狗原地补装 |
| CDP 聚焦 | 对 `p1` 执行 focus 后页面 `document.hasFocus()` 由 `false` 变为 `true`，输入控件保持焦点 |
| 全屏覆盖门 | 副屏全屏前台窗口出现后进入 `overlay`；人为移动浏览器窗口后看门狗停止写入（保持漂移）；退出全屏后自动摆回原位置 |
| 第二实例 | 面板隐藏后启动第二实例：退出码 0、约 1.06 秒退出，主实例面板与 4 个分格全部唤回，`startup-state.json` 未被第二实例改写 |
| GPU 粘性降级 | 预置 `reachedReady=false` 后启动：WebView2 命令含 `--disable-gpu`，完成后 `reachedReady=true, autoFallback=true` |
| WM_ENDSESSION | `WM_QUERYENDSESSION` 返回 1；发送 `WM_ENDSESSION` 后 4 个 Chrome 窗口、14 个隔离 Chrome 进程在 2 秒内归零，AIQuad 正常收尾；随后关闭面板退出，残留 0 |
| 普通退出 | 关闭面板后 AIQuad 与隔离 Chrome 进程全部退出，残留 0 |

## 4. 日志与诊断

- `<userData>/logs/main.log` 正常落盘，超过 2 MB 轮转到 `main.1.log`（单元测试覆盖）。
- 诊断报告新增：档案 `Local State` / `os_crypt` 健康、Cookies/Preferences 大小与时间、`DevToolsActivePort`、占用档案的浏览器 PID、`startup-state.json`、日志尾部、当前全屏模式。
- 诊断不读取或输出 Cookie 内容与 `Local State` 密钥内容。

## 5. 本轮发现并修复的死锁

首次 4 格回归时发现：同步 Tauri 命令在主线程等待 `BrowserManager` 锁，而后台 `sync_instances` 线程持有该锁并对面板调用 `SetWindowRgn`，形成主线程/后台线程互等。

修复：

- 会等待管理器锁或做网络/文件/进程工作的 Tauri 命令改为 `async`，不再占用主事件循环；
- 拖动过程改用 `try_lock` 轻量平移，拖拽结束把完整几何 sync 放到后台线程；
- 修复后重新完成上述全部第二屏回归。

## 6. 仍需产品决策

- **自动更新**：Tauri updater 与现有 `latest.yml` / `electron-updater` 不兼容，当前分支保持更新入口占位，不切换正式发版通道。
- **代码签名**：本机没有可用证书，未进行真实签名；需要在发布环境配置证书后再打正式安装包。
## 7. Release 构建与许可证

- `target\release\aiquad.exe`：**10.82 MB**（11,345,408 字节）。
- `target\release\bundle\nsis\AIQuad_0.4.19_x64-setup.exe`：**2.60 MB**（2,730,941 字节，SHA-256 `D49AB52E47653764BDFC96137A567449889163E895DAF023AC3D6298C9BDF2DB`）。
- `bundle.licenseFile` 指向根目录 `LICENSE`；生成的 `target\release\nsis\x64\installer.nsi` 已包含 `MUI_PAGE_LICENSE`，证明 GPL-2.0 许可证页随 NSIS 安装包生效。
- release 二进制在第二屏隔离目录再次实测：拖动、置顶切换、2 格窗口落位、区域挖洞、真实命中测试、第二实例唤醒、普通退出和进程零残留均通过。
## 8. 覆盖安装后 UI 修复（2026-12-31）

第二屏隔离复现并修复了覆盖安装后暴露的两类渲染问题：

- **设置页白框/错位**：
  - 根因 1：设置页沿用透明 `html/body`，Tauri WebView2 默认白底从卡片间隙与圆角处露出；现为设置页增加独立深色背景，并使用 `color-scheme: dark`。
  - 根因 2：Tauri 设置窗口原先默认带系统标题栏，且未跟随面板置顶，会被面板盖住右侧；现改为无边框深色窗口、跟随面板置顶带，并增加自绘最小化/最大化/关闭按钮与标题栏拖动。
  - 临时验证：设置窗口背景、按钮、拖动、最小化、最大化/还原、关闭、置顶同步均通过。
- **分格切换胶囊矩形阴影**：
  - 根因：浏览器窗口原来在胶囊位置挖了矩形洞，同时面板窗口区域只放开了胶囊本身，导致 `box-shadow` 在矩形边界被截断，圆角外露出桌面/背板。
  - 修复：浏览器窗口保持完整页面区域，不再在胶囊/菜单处挖矩形洞；面板窗口区域为胶囊向外扩 `18 DIP` 阴影 padding，菜单由面板整窗接管。实测胶囊阴影恢复为自然圆角阴影，菜单阴影自然，真实命中测试仍为“分格中心命中 Chrome、胶囊中心命中面板”。