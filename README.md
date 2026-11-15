# Olyvo

**One search box across every cloud.** | 一个搜索框，找到所有云盘里的文件。

> Project reset · 2026-11-15 · Rust 1.99.1 / GPUI Kit 0.9.0 / rclone 1.76.0
>
> **当前状态：仍是双栏浏览 + 复制 + 传输日志的 bootstrap，不是 v1。** 已实现原生 GPUI 窗口、双栏异步浏览、复制预览与执行（同名跳过、不覆盖不删除、可取消、目标校验）、持久化传输记录（复制前先落盘、中断可见、重试需再次确认）、只读 CLI 与 73 个测试。**尚未实现**：应用内 OAuth、跨云文件名搜索、单窗口工作台、首页/最近、下载打开、后台传输坞、收据、打包签名。产品方向已由项目所有者定为 **B：搜索优先的多云工作台**（ADR-0007），桌面端保留 GPUI Kit、重写外壳与编排层。

## 产品方向

Olyvo 不再定位为“带云图标的双栏 FTP 客户端”。v1 的核心是：

1. **找得到**：按文件名搜索所有已索引账号，结果按账号分组，显示路径、大小与修改时间；索引可选、默认关闭，过期/不完整会明说。
2. **打得开、搬得走**：打开/下载用系统默认应用；跨云复制走“预览 → 确认 → 后台执行 → 校验收据”，默认跳过同名，绝不覆盖、删除或移动。
3. **连接不靠终端**：首版应用内 OAuth（Google Drive 只读、OneDrive、Dropbox），同时保留导入已有 rclone remote；**refresh token 只进系统钥匙串，access token 只在内存与受管 rclone 子进程环境中短期存在**，UI 不持有任何 token。
4. **如实报告**：进度、连接状态、校验等级、部分产物都按真实情况展示；未完成绝不显示“完成”。

**v1 明确不做**：上传、删除、移动、覆盖、同步/备份、挂载、分享、AI/去重、本地磁盘位置、多窗口、Windows/Linux 发布、遥测/自动更新。这些需要新的产品决策与安全审批，不在路线图承诺内。

## 快速启动（macOS 优先）

需要 **Rust 1.99.1**（`rustup` 读取 `rust-toolchain.toml`）、系统原生编译依赖，以及 **rclone 1.76.0 或更新版**。

```bash
# 1. 安装 Rust（如尚未安装）
# https://rustup.rs/

# 2. 安装 rclone（推荐通过 Homebrew）
brew install rclone
rclone version

# 3. 至少设置一个 remote（当前唯一的真实连接方式；OAuth 尚未实现）
rclone config
rclone listremotes

# 4. 运行只读 CLI
cargo run -p olyvo-cli -- doctor
cargo run -p olyvo-cli -- remotes
cargo run -p olyvo-cli -- ls 'mydrive:'
cargo run -p olyvo-cli -- transfers

# 5. 启动 GPUI 桌面端
cargo run -p olyvo-desktop
```

Linux 需要 GPUI Kit 官方文档列出的图形/字体/媒体依赖；Windows 需要 Visual Studio C++ Build Tools。v1 只对 macOS 做发布与 QA，Windows/Linux 保留代码路径但不承诺支持。详见 [开发环境](docs/DEVELOPMENT.md)。

> 桌面端目前只有双栏浏览与安全复制；搜索、OAuth、首页、传输坞仍未实现。**不要把它当成已完成的多云工作台。**

## 目录结构

```text
apps/desktop/            GPUI Kit 原生界面（当前：双栏浏览、复制执行、详情、设置；目标：单窗口工作台）
apps/cli/                只读 CLI：doctor / remotes / ls / plan-copy / transfers
crates/domain/           CloudPath、CopyPlan/CopyPreview、CopyJob、TransferState、JournalEvent/CopyRecord
crates/journal/          本地传输日志 transfers.jsonl：先落盘后复制、折叠恢复、平台数据目录
crates/rclone-adapter/   子进程调用 rclone（listremotes/lsjson + copy-only 复制）
schemas/                 001 为历史设计；002/migrations 归属见 schemas/README.md
fixtures/                脱敏的 rclone 输出样本
scripts/                 静态工程验收脚本
docs/                    PRD、设计、架构、安全、决策、路线图、任务与开发指南
.github/workflows/       基础 CI（尚未覆盖 workspace 测试）
```

**目标 crate（尚未创建）**：`olyvo-transfer`（无 UI 传输引擎）、`olyvo-catalog`（SQLite FTS5 + 中文 bigram）、`olyvo-oauth`（PKCE/loopback/刷新）、`olyvo-credentials`（Keychain 存储；SecretString 在 domain）。详见 [架构](docs/ARCHITECTURE.md)。

## 质量命令

```bash
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
python3 scripts/check_scaffold.py
```

CI 目前只测试 domain/rclone/cli，macOS job 只做 `cargo check`；journal 的 9 个测试和 desktop 的 16 个测试不在 CI 中。这是已知缺口（任务 F3），合并前请本地跑 `cargo test --workspace`。真实 GUI 验证需要在有屏幕录制权限的机器上人工观察。

## 本地数据

数据目录（macOS `~/Library/Application Support/Olyvo/`，Linux `$XDG_DATA_HOME/olyvo/`，Windows `%APPDATA%\Olyvo\`）：

- `transfers.jsonl`：复制记录（仅路径、项目名与状态，不含文件内容与凭据）。
- `settings.txt`：仅主题。
- `catalog.sqlite3`（尚未实现）：可选的本地文件名索引；默认关闭，只存元数据。

目标权限是目录 `0700`、文件 `0600`；当前 journal 仍使用默认 umask（已知缺口，任务 F4）。删除数据目录只会清空界面设置、复制历史与索引，不会影响任何云端文件。卸载应用不会自动删除钥匙串条目；请先“断开账号”。

## 文档

按以下顺序阅读：

1. [AGENTS.md](AGENTS.md) — Agent 操作契约与非协商项
2. [docs/PRODUCT.md](docs/PRODUCT.md) — 产品定位、MVP、非目标、发布门禁
3. [docs/DESIGN.md](docs/DESIGN.md) — 单窗口 IA、状态、键盘、错误恢复
4. [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — crate 边界、传输/OAuth/catalog 生命周期
5. [docs/DECISIONS.md](docs/DECISIONS.md) — ADR 与待人类批准的决策
6. [docs/SECURITY.md](docs/SECURITY.md) — token、catalog 隐私、rclone 进程规则
7. [docs/ROADMAP.md](docs/ROADMAP.md) / [docs/TASKS.md](docs/TASKS.md) — 阶段门禁与可执行任务
8. [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) — 工具链、测试、签名与本地数据

## 商业与命名声明

**Olyvo 为暂定工作名称**，尚未完成商标、域名、应用商店名称与软件商标类目的正式可用性核查。源码中的 crate 名、图标、窗口标题在品牌确定后统一替换。不要据此声称名称可注册。OAuth 生产验证需要公开主页与隐私政策，因此品牌需在提交前定稿。

## 版本来源

- Rust https://blog.rust-lang.org/releases/ （1.99.1，2026-10-15）
- GPUI Kit https://github.com/longbridge/gpui-kit/releases （v0.9.0 固定；0.9.1 已发布但未升级）
- rclone https://rclone.org/changelog/ （v1.76.0，2026-11-06）
- rclone RC security https://rclone.org/rc/ （RC 权限与运行用户相当；不启用 RC server）

## 许可

MIT，详见 [LICENSE](LICENSE)。第三方组件及其许可由 Agent 在首次构建后生成 SBOM 并确认。
