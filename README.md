# Olyvo

**One search box across every cloud.** | 一个搜索框，找到所有云盘里的文件。

> Baseline · Rust 1.99.1 / GPUI Kit 0.10.0（gpui-pre 0.3.12）/ rclone >= 1.76.0
>
> **当前状态：单窗口 Arc Floating Canvas 桌面端 + 服务拥有的复制/安全写入路径 + 可选本地索引搜索 + 通用 rclone 后端配置 + 应用独占 Quick OAuth（ADR-0013/0014），不是 v1。** 已实现：多标签（`MAX_TABS = 8`）、5 种浏览视图、懒加载缩略图、`PreviewSheet`（图片 / 512 KiB 代码预览 / 编辑写回 / Quick Look）、`RenameSheet`、`HomeView` 配额与索引概览、全页 `AddCloudView`（3 步 Quick OAuth + 通用后端表单）、4 页 `SettingsView`、`⌘K` 搜索浮层、统一传输时间线与逐文件收据。
>
> 2026-11-23 在 `c1af73e` 之上完成 P0-A / P0-B / P0-C / P1-C / P1-D：文档基线与测试数同步；索引读写分离补上「扫描中并发搜索/最近文件 < 100 ms」与「扫描中取消 + 清除索引」回归测试；`CloudPath` 与 rclone 的 remote 名规则对齐（含空格 / `+` / `@` / 非 ASCII 的导入账号可索引、搜索、定位、下载与跨云复制）；落地 R5 脱敏诊断导出；扩展 Ubuntu CI 并新增 `scripts/package_macos.sh`（可一键产出未签名本地 `Olyvo.app`）。质量门禁：`check_scaffold` PASS、`cargo fmt --check` 通过、`cargo clippy --workspace --all-targets -- -D warnings` 零告警、`cargo test --workspace` **845 passed / 0 failed / 1 ignored**（默认构建；加 `--features keychain-oauth` 的桌面端为 337，全工作区 862）。**仍未实机验证**：GUI 交互与中文 IME、真实云账号 OAuth/复制、1M 性能基准。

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

# 3. 添加云端：在桌面 Accounts 页使用“添加云端/通用配置”入口，从全部已安装后端中选择并填写应用内表单（无需手敲 `rclone config`）；也可继续导入已经存在的 rclone remote
cargo run -p olyvo-desktop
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

> 桌面端目前是单窗口 shell + 服务拥有的复制路径 + 传输坞收据 + 可选的本地索引搜索 + 通用 rclone 后端配置界面（W5A/M11、W3/M21、U5/M28、C3/U3/M26、O5/M31、M32、S7a/M44、S7b/M45、S7c/M46 已合入）；搜索默认关闭，需在首页显式启用并为账号单独打开。真实 OAuth 引导与打包尚未实现（O5 界面是 mock，真实 Keychain BLOCKED `-34018`）；M32 已把 C5 的只读 recent 查询接到 Home/Recent，索引快照与 journal 记录分开展示；W4E 探测后端已合并但 desktop 消费待 M35；复制确认对话框只负责审批，任务由 `TransferService` 持有，索引与扫描由 `CatalogService` 持有，收据只按声明的能力标注校验等级；通用配置只写应用独占 config，密钥明文与 argv/ps 暴露风险已在界面警示。2026-11-17 已观察 Accounts 入口、全量后端列表、WebDAV 搜索与表单及边界提示；真实凭据写入→Browse 未观察。**不要把它当成已完成的多云工作台。**

## 目录结构

```text
apps/desktop/            GPUI Kit 原生界面（当前：单窗口 shell + Home/Search/Recent + Browse/详情/设置 + TransferService/live dock + 逐文件收据/失败模板/空目录 mkdir + CatalogService + 通用后端配置/应用独占 config sink；Recent 分开展示索引快照与 journal 记录；复制对话框仅审批；目标：完整工作台）
apps/cli/                只读 CLI：doctor / remotes / ls / plan-copy / transfers / catalog status
apps/oauth-spike/        非发布 spike：签名/Keychain/rclone 探针与 runbook
crates/domain/           CloudPath、CopyPlan/CopyPreview、TransferManifest、JournalEvent/CopyRecord、Receipt/ErrorTemplate
crates/journal/          本地传输日志 transfers.jsonl：格式头、轮转/flock、item_finished、折叠恢复
crates/rclone-adapter/   子进程调用 rclone（listremotes/lsjson + copy-only 复制 + 受管 env builder + 非破坏性 mkdir/W4D + 只读后端 schema catalog/M44 + app-owned config argv/M46）
crates/transfer/         无 UI 传输引擎：manifest → approve → execute → verify → retry
crates/catalog/          SQLite FTS5 + 中文 bigram + 扫描生命周期（经 CatalogService 接线）
crates/catalog-rclone/   catalog 的 ListingSource 与 rclone 流式 adapter 的组合层
crates/credentials/      macOS data-protection Keychain 存储（无明文回退）
crates/oauth/            PKCE/loopback/exchange/refresh/revoke 协议层（无 token 存储）
schemas/                 001 为历史设计；catalog migrations 在 crates/catalog/migrations/
fixtures/                脱敏的 rclone 输出样本
scripts/                 静态工程验收脚本
docs/                    PRD、设计、架构、安全、决策、路线图、任务与开发指南
.github/workflows/       CI：headless（Ubuntu）+ mac-workspace（workspace tests/clippy）
```

上述 crate 均已在 main 实现。桌面已通过 `TransferService` 调用 `olyvo-transfer`，通过 U5/M28 的收据/失败面板呈现逐文件结果并通过 W4D 的 `rclone mkdir` 创建计划中的空目录，还通过 `CatalogService` 调用 `catalog`/`catalog-rclone`；M32 已把 `recent_files` 只读查询接到 Home/Recent；O5/M31 提供 mock 引导界面，但 `credentials`/`oauth` 仍未接到真实流程。M44/M45/M46 已将 rclone 的 backend schema、通用 Add Cloud 表单和应用独占 config sink 接到 Accounts/配置感知 Browse；详见 [架构](docs/ARCHITECTURE.md)。

## 质量命令

```bash
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
python3 scripts/check_scaffold.py
```

CI 有两个 job：`headless`（Ubuntu：`check_scaffold`、`cargo fmt --check`，以及 domain / journal / rclone / cli / transfer / catalog / catalog-rclone / oauth 的测试与 clippy）和 `mac-workspace`（macOS：`cargo test --workspace` + workspace clippy，默认 **845 tests**（`apps/desktop` 320；`--features keychain-oauth` 时桌面 337、全工作区 862），catalog 74（+1 ignored 1M benchmark））。`olyvo-credentials`（Keychain）与 `olyvo-desktop`（GPUI Kit）仍只在 macOS job 运行。合并前请本地跑 `cargo test --workspace`。真实 GUI 内容验证需要在有屏幕录制权限的机器上人工观察：本轮（2026-11-23）未做屏幕观察，因此 Home/Search/索引界面、`⌘K`、诊断导出按钮、多视图、`RenameSheet`、`PreviewSheet`、中文 IME 与拖拽仍属「仅单测覆盖」。

## 本地数据

数据目录（macOS `~/Library/Application Support/Olyvo/`，Linux `$XDG_DATA_HOME/olyvo/`，Windows `%APPDATA%\Olyvo\`）：

- `transfers.jsonl`：复制记录（仅路径、项目名与状态，不含文件内容与凭据；ADR-0012 app-owned config 凭证也不写入）。
- `rclone.conf`：仅 ADR-0012 批准的通用 config 能力可写的应用独占配置（目录 `0700`，文件 `0600`，写入前需显式确认；写入前生成不可变 generation 备份 `rclone.conf.olyvo-backup.<n>`，同为 `0600`，失败时自动恢复该快照，用户回滚也需单独确认）。绝不读写用户 `~/.config/rclone/rclone.conf` 或 `RCLONE_CONFIG` 指定的用户配置；OAuth 受管账号仍使用内存 `--config=`，两条路径不混用。密钥会明文落盘并可能进入同用户进程可见的 argv，备份会保留旧值；界面在确认前明确警示。
- `settings.txt`：仅主题。
- `window.txt`：窗口大小与最后使用的路由（不含凭据）。
- `catalog.sqlite3`：可选的本地文件名索引（C3/U3 起由 `CatalogService` 接线到 Home/Search；C5/M29 只读 `recent_files` 查询已由 M32 接到 Home/Recent）；默认关闭，只存元数据。`olyvo-cli catalog status` 只读汇总，不会创建或迁移数据库。
- `transfers.jsonl.1`/`.2` 与 `transfers.jsonl.lock`：轮转段与追加锁，均为 `0600`。

权限：目录 `0700`，journal/轮转段/锁/catalog 文件 `0600`（已实现）；`settings.txt` 与 `window.txt` 仍跟随 umask（已知缺口）。删除数据目录只会清空界面设置、复制历史与索引，不会影响任何云端文件。卸载应用不会自动删除钥匙串条目；请先“断开账号”。真实 Keychain 写入仍 BLOCKED（`-34018`），需要签名 build 与 provisioning profile。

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
- GPUI Kit https://github.com/longbridge/gpui-kit/releases （`=0.10.0` 固定，`gpui-pre 0.3.12`；升级需单独任务审批）
- rclone https://rclone.org/changelog/ （v1.76.0，2026-11-06）
- rclone RC security https://rclone.org/rc/ （RC 权限与运行用户相当；不启用 RC server）

## 许可

MIT，详见 [LICENSE](LICENSE)。第三方组件及其许可由 Agent 在首次构建后生成 SBOM 并确认。
