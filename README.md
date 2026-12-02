# agy-statusline

零第三方依赖的 **Rust 原生 Antigravity CLI (`agy`) 实时双行仪表盘状态栏**。

通过 `agy` 官方原生的 `statusLine` 机制运行：**不修改 `agy` 二进制、无常驻进程、升级 `agy` 完全无感**，无论登录直连还是走各类网关，底部都能实时显示模型、Token 消耗、Token 速度与上下文占用。

## 效果预览

登录直连模式（3 行，独立展示跨窗口同步的 5h / 周剩余额度与重置倒计时）：
```text
╭─ ● 直连·Ultra  │  ◈ Gemini 4 Neon (XHigh)  │  ⚡ 86.2 tok/s  │  ✦ 生成
├─ 上下文 █████▓░░░░░░░░░░ 36.8% (386K/1.0M)  │  ↑ 142K  ↓ 18.1K  ↺ 98.14%缓存
╰─ 5h额度 84.11% (2h59m后重置)  │  周额度 93.36% (6d6h后重置)
```

走网关模式（自动收拢为 2 行，不显示直连额度）：
```text
╭─ ◆ 网关·gateway.example.com  │  ◈ claude-opus-4-6 · High  │  ⚡ 62.5 tok/s  │  ▸ 空闲
╰─ 上下文 ████████████▓░░░ 78.6% (157K/200K)  │  ↑ 96.2K  ↓ 12.1K  ↺ 77.56%缓存
```

## 核心特性

- **全链路自动识别**：自动识别 Google OAuth 登录直连、`AGY_LLM_GATEWAY_URL`、`settings.json` 中的 `gateway`、`GOOGLE_GEMINI_BASE_URL` / `GOOGLE_VERTEX_BASE_URL`、`GEMINI_API_KEY` 等接入方式，并自动展示网关域名或订阅等级。
- **直连专属配额监控与跨窗口同步**：登录直连模式下在第 3 行独立展示当前活跃模型组的 **5 小时剩余额度与周限剩余额度（精确到小数点后 2 位 + 实时重置倒计时）**，并通过按账号隔离的轻量共享缓存解决多开窗口配额不同步问题；网关与 API Key 模式自动收拢为 2 行不显示。
- **实时 Token 速度（tok/s）**：基于会话隔离的轻量本地时间窗追踪输出增速，生成时琥珀金高亮、等待首字时显示思考计时、空闲时柔灰定格上次速率。
- **动态色阶上下文进度条**：`<50%` 翠绿 → `50%~75%` 琥珀黄 → `75%~90%` 亮橙 → `≥90%` 警示红；网关未上报上下文上限时自动按主流模型表与 `transcript.jsonl` 兜底推断。
- **Token 消耗与精确缓存命中率**：显示累计输入 `↑`、累计输出 `↓` 与当轮服务端 Prompt Cache 命中率（保留小数点后 2 位 `↺ xx.xx%缓存`）。
- **零依赖、极速启动**：纯 Rust 标准库编写，单文件 exe ~365 KB，执行仅 ~20ms；全字段防御解析，永不崩溃、不触发 `agy` 熔断；根据 `terminal_width` 自适应折叠，窄屏不折行。

## 文件说明

- `agy_statusline.rs` + `src/`：零依赖模块化 Rust 源码（`json` / `ansi` / `route` / `speed` / `quota` / `render` / `tests`，跨平台支持 Windows / macOS / Linux）
- `agy-statusline.exe`：Windows x64 预编译可执行文件（另一台 Windows 电脑无需安装 Rust 即可直接使用）
- `build.ps1`：Windows 本地重编译脚本（修改源码后运行）
- `install.ps1`：Windows 一键安装脚本（自动备份并合并写入 `~/.gemini/antigravity-cli/settings.json`）
- `install.sh`：macOS / Linux 一键编译与安装脚本

## 在新电脑上一键部署

### Windows（支持免 Rust 直接安装）

```powershell
git clone https://gitee.com/sky-soarer/agy-statusline.git "$HOME\tools\agy-statusline"
powershell -ExecutionPolicy Bypass -File "$HOME\tools\agy-statusline\install.ps1"
```

- 如果新电脑**没装 Rust**：脚本会直接使用仓库内置的 `agy-statusline.exe` 完成配置。
- 如果你想从源码重新编译：加 `-Rebuild` 参数，或单独运行 `.\build.ps1`。

### macOS / Linux（需已安装 `rustc` 与 `python3`）

```bash
git clone https://gitee.com/sky-soarer/agy-statusline.git "$HOME/tools/agy-statusline"
bash "$HOME/tools/agy-statusline/install.sh"
```

安装完成后，**重启 `agy`**（或在 TUI 内执行 `/statusline enable`）即可生效。

## 日常使用与卸载

- **临时开关**：在 `agy` TUI 中输入 `/statusline disable` 或 `/statusline enable`
- **修改配色/布局**：编辑 `agy_statusline.rs` 后执行 `.\build.ps1`（热生效，无需重启 `agy`）
- **完全恢复默认**：删除 `~/.gemini/antigravity-cli/settings.json` 中的 `"statusLine"` 字段（或用自动生成的 `settings.json.bak` 还原）
