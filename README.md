# Olyvo

**One space for every cloud.** | 让所有云盘像一个文件空间一样好用。

> Project bootstrap · 2026-11-08 · Rust 1.99.1 / GPUI Kit 0.9.0 / rclone 1.76.0
>
> **当前状态：双栏浏览 + 复制（T00–T05 已完成）**。已实现原生 GPUI 桌面窗口、双栏异步浏览（独立路径/过滤/排序/详情/历史）、复制计划预览与执行（确认后复制、同名跳过、不覆盖不删除、可取消、目标校验、任务日志）、设置与快捷键帮助、只读 CLI、领域模型及测试、文档和 CI 配置。**尚未实现**账号 OAuth 引导、跨云搜索、SQLite 索引、移动/删除与生产安装包。

## 设计理念

Olyvo 不只是 rclone 的另一个前端。它让用户在同一个界面中连接、浏览、搜索、复制、同步不同存储服务，并清楚知道每一个文件操作的影响。

- **统一**：多个云盘与 NAS 在同一界面里浏览（未来提供全局搜索）。
- **透明**：复制/迁移前先预览，失败时解释原因。
- **可信**：不静默删除、不越过审批、不把凭据写进日志。
- **本地优先**：索引和任务状态本地保存；文件继续存储在用户自己的服务。

## 快速启动（macOS 优先）

需要 **Rust 1.99.1**（`rustup` 会读取 `rust-toolchain.toml`）、系统原生编译依赖，以及 **rclone 1.76.0 或更新版**。

```bash
# 1. 安装 Rust（如尚未安装）
# https://rustup.rs/

# 2. 安装 rclone（推荐通过 Homebrew）
brew install rclone
rclone version

# 3. 至少设置一个 remote；这是 rclone 官方配置流程
rclone config
rclone listremotes

# 4. 运行无写操作的 CLI
cargo run -p olyvo-cli -- doctor
cargo run -p olyvo-cli -- remotes
cargo run -p olyvo-cli -- ls 'mydrive:'

# 5. 启动 GPUI 桌面端
cargo run -p olyvo-desktop
```

Linux 需要安装 GPUI Kit 官方文档列出的系统图形/字体/媒体依赖；Windows 需要 Visual Studio C++ Build Tools。详见 [开发环境](docs/DEVELOPMENT.md)。

> 桌面端已具备双栏浏览与安全复制；移动、删除、同步仍未实现。**不要把它当成已完成的多云文件管理器**。

## 目录结构

```text
apps/desktop/            GPUI Kit 原生界面（双栏浏览、复制执行、详情、设置）
apps/cli/                只读 CLI / rclone 自检 / 复制预览
crates/domain/           CloudPath、CloudEntry、CopyPlan、CopyPreview、CopyJob、TransferState
crates/rclone-adapter/   子进程调用 rclone（listremotes/lsjson + copy-only 复制）
schemas/                 未来的本地 SQLite 索引、传输任务表
fixtures/                脱敏的 rclone 输出样本
scripts/                 静态工程验收脚本
docs/                    PRD、架构、安全、设计约束、里程碑与 Agent 任务
.github/workflows/        基础 CI
```

## 质量命令

```bash
cargo fmt --all -- --check
cargo test -p olyvo-domain -p olyvo-rclone
cargo clippy -p olyvo-domain -p olyvo-rclone -p olyvo-cli --all-targets -- -D warnings
cargo check -p olyvo-desktop
python3 scripts/check_scaffold.py
```

## 项目交接给 Agent

按以下顺序阅读：**[AGENTS.md](AGENTS.md) → [docs/PRODUCT.md](docs/PRODUCT.md) → [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) → [docs/ROADMAP.md](docs/ROADMAP.md) → [docs/TASKS.md](docs/TASKS.md)**。

如果你使用 `omp`：在项目根目录执行 `omp`，将 `docs/AGENT_HANDOFF.md` 的任务提示交给它。每次只分配一个 Task ID，并要求保留自动测试与人类审批检查点。不要让 Agent 无限制地一次性实现所有模块。

## 商业与命名声明

**Olyvo 为暂定工作名称**，尚未完成商标、域名、应用商店名称与软件商标类目的正式可用性核查。源码中的 crate 名、图标、窗口标题在品牌确定后统一替换。不要据此声称名称可注册。

## 版本来源

- Rust https://blog.rust-lang.org/releases/ （1.99.1，2026-10-15）
- GPUI Kit https://github.com/longbridge/gpui-kit/releases （v0.9.0，2026-11-02）
- rclone https://rclone.org/changelog/ （v1.76.0，2026-11-06）
- rclone RC security https://rclone.org/rc/ （RC 权限与运行用户相当；v0.1 不启用 RC server）

## 许可

MIT，详见 [LICENSE](LICENSE)。第三方组件及其许可由 Agent 在首次构建后生成 SBOM 并确认。
