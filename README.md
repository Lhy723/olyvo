# Olyvo

**One search box across every cloud.** | 一个搜索框，找到所有云盘里的文件。

Olyvo 是一个本地优先的 macOS 多云盘工作台：在同一个窗口里浏览多个云端账号，按文件名跨盘搜索与预览文件，并用带审批、校验和逐文件回执的流程把文件从一个云盘复制到另一个。云端访问通过本机 rclone 完成。

> Olyvo 仍在早期开发中，功能与界面可能随版本调整。

## 功能

- **跨云浏览** — 多标签、列表 / 图标 / 分栏等视图、面包屑、筛选，以及图片与文本预览。
- **`⌘K` 搜索** — 在已启用的本地文件名索引里跨账号搜索；索引默认关闭，只保存元数据，快照与复制记录分开显示。
- **跨云复制** — 预览 → 确认 → 后台执行 → 逐文件校验收据。默认跳过同名文件，不覆盖、不删除、不移动；未完成或未校验的状态会如实显示。
- **账号接入** — 应用内 OAuth 引导、通用 rclone 后端配置表单，以及导入已有 remote。
- **本地优先** — 设置、复制历史和可选索引放在本机应用数据目录；不收集遥测。
- **应用内更新** — 默认启动时检查签名更新；在设置 →「软件更新」下载校验后安装并重启，失败自动回滚，也可关闭自动检查。
- **只读 CLI** — `doctor` / `remotes` / `ls` / `plan-copy` / `transfers` / `catalog status`。

## 快速开始

需要 macOS、`rustup`（Rust 版本由 `rust-toolchain.toml` 固定）以及 **本机安装的 rclone 1.76.0 或更新版**（Olyvo 不内置 rclone；可从 Homebrew 安装或在设置中通过 Homebrew 升级）。

也可从 [GitHub Releases](https://github.com/Lhy723/olyvo/releases) 下载对应架构的 DMG（arm64 或 x86_64），挂载后把 Olyvo.app 拖入 Applications。

```bash
# 检查工具链（必要时 rustup 会自动安装）
rustup show

# 安装 rclone
brew install rclone
rclone version

# 启动桌面端；首次使用请在 Accounts 页添加云端
cargo run -p olyvo-desktop

# 只读 CLI
cargo run -p olyvo-cli -- doctor
cargo run -p olyvo-cli -- remotes
cargo run -p olyvo-cli -- ls 'mydrive:'
cargo run -p olyvo-cli -- transfers
```

Linux / Windows 保留部分代码路径，但当前只对 macOS 做发布与 QA；其他平台的编译依赖见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)。

## 项目结构

| 路径 | 内容 |
| --- | --- |
| `apps/desktop/` | GPUI 原生桌面端：Home / Browse / Search / Recent / Settings，以及复制、索引和账号接入界面 |
| `apps/cli/` | 只读 CLI |
| `apps/oauth-spike/` | 签名、Keychain 与 rclone 探针（非发布构建） |
| `crates/domain/` | 路径、复制计划、传输清单、日志与回执领域类型 |
| `crates/journal/` | 本地传输日志：轮转、锁、事件与折叠恢复 |
| `crates/rclone-adapter/` | 以子进程调用 rclone：列举、只读复制、mkdir、schema 与应用内配置 |
| `crates/transfer/` | 无 UI 的传输引擎：manifest → approve → execute → verify → retry |
| `crates/catalog/`、`crates/catalog-rclone/` | SQLite FTS5 文件名索引、扫描生命周期与 rclone 数据源 |
| `crates/credentials/`、`crates/oauth/` | Keychain 存储，以及 PKCE / loopback / exchange / refresh 协议层 |
| `crates/update/` | 签名更新清单、RSA 验证、更新包校验与安全安装 |
| `fixtures/`、`scripts/`、`docs/` | 脱敏的 rclone 样本、工程检查脚本与项目文档 |

更完整的分层与数据流见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

## 开发

```bash
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
python3 scripts/check_scaffold.py
```

CI 配置在 `.github/workflows/`；工具链、测试范围与签名说明见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)。参与开发前请阅读 [AGENTS.md](AGENTS.md) 的项目约定。

## 数据与隐私

应用数据位于 macOS 的 `~/Library/Application Support/Olyvo/`（Linux 为 `$XDG_DATA_HOME/olyvo/`，Windows 为 `%APPDATA%\Olyvo\`）：

- `transfers.jsonl`（及轮转段与锁）：复制记录，只含路径、名称与状态，不含文件内容与凭据。
- `catalog.sqlite3`：可选的本地文件名索引，默认关闭，只保存元数据。
- `settings.txt`、`window.txt`：主题与窗口状态。
- `rclone.conf`：仅供通用后端配置使用的应用独占配置。密钥会在本机明文保存；应用会在写入前明确警示。Olyvo 不直接读写用户自己的 `~/.config/rclone/rclone.conf` 或 `RCLONE_CONFIG` 指向的配置。
- `updates/`：下载暂存的更新包与最近安装结果；不含账号信息。自动检查每次启动访问 GitHub 发布页，可在设置关闭。

卸载应用不会自动删除 Keychain 条目，请先在应用内断开账号。删除应用数据目录不会影响任何云端文件。

## 文档

- [docs/PRODUCT.md](docs/PRODUCT.md) — 产品定位、范围与非目标
- [docs/DESIGN.md](docs/DESIGN.md) — 窗口布局、状态、键盘与错误恢复
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — crate 边界与生命周期
- [docs/SECURITY.md](docs/SECURITY.md) — 凭据、索引隐私与 rclone 进程规则
- [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) — 工具链、测试、签名与本地数据
- [docs/UPDATES.md](docs/UPDATES.md) — 应用内更新的信任模型、发布流程与回滚
- [docs/ROADMAP.md](docs/ROADMAP.md) — 路线图

## 许可

MIT，详见 [LICENSE](LICENSE)。
