# agy-statusline

![Rust Zero-Deps](https://img.shields.io/badge/Rust-Zero%20Dependencies-orange?logo=rust)
![Platform](https://img.shields.io/badge/Platform-Windows%20%7C%20macOS%20%7C%20Linux-blue)
![AGY Native](https://img.shields.io/badge/Antigravity%20CLI-Native%20statusLine-34D399)
![License](https://img.shields.io/badge/License-MIT-lightgrey)

零第三方依赖的 **Rust 原生 Antigravity CLI（`agy`）底部实时仪表盘状态栏**。

通过 `agy` 官方原生 `statusLine` 机制运行，在终端底部实时展示 **链路模式（直连 / 网关）、当前模型与思考强度、Token 生成速度（`tok/s`）、上下文进度条、累计 Token 消耗、Prompt Cache 命中率（小数点后 2 位）**，并在登录直连模式下独立展示 **跨窗口同步的 5 小时 / 周限剩余额度及重置倒计时**。

---

## 零侵入承诺：对 `agy` 没有任何影响，升级完全无感

本项目**仅使用 Google Antigravity CLI 官方文档公开支持的 `statusLine` 配置项**，不对 `agy` 本体做任何侵入式修改：

| 维度 | 实际情况 |
| :--- | :--- |
| **是否修改 `agy` 程序本体** | **否** — 绝不改动 `agy.exe` / `agy` 二进制文件，不打补丁、不注入代码 |
| **`agy` 自动更新是否受影响** | **完全无感** — `agy` 正常自动升级，无需重装、无版本冲突 |
| **是否有常驻后台进程** | **无** — 仅在 `agy` 状态刷新时按需拉起一次，执行 ~15ms 输出文本后立即退出，零常驻内存/CPU 占用 |
| **是否影响模型请求 / 工具权限** | **无任何影响** — 不挂钩 `hooks.json`，不劫持网络代理，不干扰权限审批与推理链路 |
| **是否联网或读取隐私凭据** | **绝不联网** — 纯本地只读 `stdin` JSON 与本地配置，不发起任何外部请求，不读取或打印 API Key |
| **异常兜底与一键还原** | 全字段防御式解析，异常输入也静默退出码 `0`，不触发 `agy` 熔断；随时 `/statusline off` 或 `/statusline delete` 秒级还原默认状态栏 |

---

## 效果预览

### 1. Google OAuth 登录直连模式（3 行，独立展示 5h / 周剩余额度与重置倒计时）

```text
╭─ ● 直连·Ultra  │  ◈ Gemini 4 Neon (XHigh)  │  ⚡ 86.2 tok/s  │  ✦ 生成
├─ 上下文 ██████▓░░░░░░░░░ 38.2% (401K/1.0M)  │  ↑ 401K  ↓ 386K  ↺ 99.43%缓存
╰─ 5h额度 84.11% (2h59m后重置)  │  周额度 93.36% (6d6h后重置)
```

### 2. 走网关 / API Key 模式（自动收拢为 2 行，不显示直连配额）

```text
╭─ ◆ 网关·gateway.example.com  │  ◈ claude-opus-4-6 · High  │  ⚡ 62.5 tok/s  │  ▸ 空闲
╰─ 上下文 ████████████▓░░░ 78.6% (157K/200K)  │  ↑ 96.2K  ↓ 12.1K  ↺ 77.56%缓存
```

---

## 核心特性

- **精准链路识别（直连 / 网关切换零误判）**
  - 严格对齐 `agy` 官方激活优先级：`AGY_LLM_GATEWAY_URL` > 未禁用的 `settings.json` `gateway` 配置 > `modelProvider == "gemini"`（或 `[Gateway]` 会话模型）> `gcp` / ADC > Google OAuth 登录直连。
  - 本机同时保留了 `GOOGLE_GEMINI_BASE_URL` / `GEMINI_API_KEY` 但当前切回 OAuth 直连时，不会误判为网关；切回网关且经过本地回环转发代理时，Windows 下自动还原真实上游网关域名。
- **直连专属 5h / 周额度监控 + 跨窗口同步（第 3 行）**
  - 按当前活跃模型组自动匹配对应额度桶（Gemini / Orchestrator 匹配 `gemini-5h` / `gemini-weekly`；Claude / GPT 匹配 `3p-5h` / `3p-weekly`）。
  - 精确到小数点后 2 位并始终附带重置倒计时（`>50%` 翠绿、`21%~50%` 琥珀黄、`≤20%` 警示红）。
  - 通过按账号隔离的轻量本地共享缓存（`%TEMP%/agy_statusline_quota.json`）自动同步多开 `agy` 窗口间的最新配额，避免空闲窗口停留在旧快照；进入下一重置周期自动切换。
  - **网关与 API Key 模式下自动收拢为 2 行，完全不显示第 3 行。**
- **去工具耗时污染的实时 Token 速度（`tok/s`）**
  - 结合会话时间窗与 `transcript.jsonl` 最新 `PLANNER_RESPONSE` 起点时间戳，自动剥离多步调用工具时的等待耗时；生成时琥珀金高亮、等待首字时显示思考秒数、空闲时柔灰定格上次速率。
- **动态色阶上下文进度条 & 精确缓存命中率**
  - `<50%` 翠绿 → `50%~75%` 琥珀黄 → `75%~90%` 亮橙 → `≥90%` 警示红；兼容 1M / 2M 二进制窗口与 `customModelsConfig.maxTokens` 兜底。
  - 展示累计输入 `↑`、累计输出 `↓` 与当轮 Prompt Cache 命中率（保留小数点后 2 位 `↺ xx.xx%缓存`）。
- **零依赖、极速响应、全宽度自适应**
  - 纯 Rust 标准库编写，Windows 预编译单文件仅 ~409 KB；完整覆盖 `tool_use` / `reviewing` / `initializing` / `tool_confirmation_pending` 等全部 AGY 状态；48~240 列终端自动降级排版，分屏窄窗不折行。

---

## 快速安装

### Windows（免装 Rust，一键生效）

```powershell
git clone https://github.com/heroyaphets/agy-statusline.git "$HOME\tools\agy-statusline"
powershell -ExecutionPolicy Bypass -File "$HOME\tools\agy-statusline\install.ps1"
```

- 仓库已内置预编译的 `agy-statusline.exe`，**没装 Rust 也能直接用**。
- 如需用本机 `rustc` 从源码重新编译：加 `-Rebuild` 参数，或单独运行 `.\build.ps1`。
- 安装脚本会自动备份原配置为 `~/.gemini/antigravity-cli/settings.json.bak`，并无损合并写入 `statusLine` 字段（保留原有模型、信任目录与网关配置）。

### macOS / Linux（需已安装 `rustc` 与 `python3`）

```bash
git clone https://github.com/heroyaphets/agy-statusline.git "$HOME/tools/agy-statusline"
bash "$HOME/tools/agy-statusline/install.sh"
```

> 安装完成后，**重启 `agy`**（或在运行中的 `agy` TUI 内输入 `/statusline enable`）即可立即生效。

---

## 同步更新、日常控制与卸载

- **同步最新版本**：
  - Windows：`git -C "$HOME\tools\agy-statusline" pull`（自带最新预编译 `exe`，热生效无需重启 `agy`）
  - macOS / Linux：`git -C "$HOME/tools/agy-statusline" pull && bash "$HOME/tools/agy-statusline/install.sh"`
- **临时开关**：在 `agy` TUI 中输入 `/statusline off`（暂停）或 `/statusline on`（恢复）。
- **叠加官方默认状态栏**：把 `~/.gemini/antigravity-cli/settings.json` 中的 `statusLine.stack_with_default` 改为 `true` 即可。
- **完全无痕卸载**：在 `agy` 中运行 `/statusline delete`（或直接用备份文件 `settings.json.bak` 还原），然后删除 `~/tools/agy-statusline` 目录即可，不留任何残留。

---

## 写入的 `settings.json` 配置示例

安装脚本仅在 `~/.gemini/antigravity-cli/settings.json` 中合并写入以下官方原生字段：

```json
{
  "statusLine": {
    "type": "command",
    "command": "C:\\Users\\<YourName>\\tools\\agy-statusline\\agy-statusline.exe",
    "enabled": true,
    "stack_with_default": false,
    "padding": 0
  }
}
```

---

## 项目结构与本地开发测试

```text
agy-statusline/
├── agy_statusline.rs    # 程序入口与主流程编排
├── src/
│   ├── json.rs          # 零依赖 JSON 解析与转义
│   ├── ansi.rs          # TrueColor 配色、数字格式化、列宽测量与进度条
│   ├── route.rs         # 直连 / 网关 / API Key / GCP 链路识别
│   ├── speed.rs         # 实时 tok/s 引擎与 transcript 尾部解析
│   ├── quota.rs         # 直连 5h / 周额度匹配、重置倒计时与跨窗口同步
│   ├── render.rs        # 2 行 / 3 行自适应终端仪表盘渲染
│   └── tests.rs         # 单元测试（路由、配额同步、测速去工具耗时、列宽防溢出）
├── agy-statusline.exe   # Windows x64 预编译可执行文件
├── build.ps1            # Windows 本地重编译脚本
├── install.ps1          # Windows 一键安装与预览脚本
├── install.sh           # macOS / Linux 一键编译与安装脚本
└── LICENSE              # MIT License
```

修改源码后可直接运行单元测试与重编译（无需 Cargo）：

```powershell
# 运行全部单元测试
rustc --edition 2021 --test -C debuginfo=0 agy_statusline.rs -o "$env:TEMP\agy_statusline_tests.exe"
& "$env:TEMP\agy_statusline_tests.exe"

# 重新编译 Windows 可执行文件（热更新生效）
.\build.ps1
```

---

## License

[MIT](./LICENSE)
