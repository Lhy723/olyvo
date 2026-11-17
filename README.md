# Olyvo

**One search box across every cloud.** | 一个搜索框，找到所有云盘里的文件。

> Project reset · 2026-11-15 · Rust 1.99.1 / GPUI Kit 0.9.0 / rclone 1.76.0
>
> **当前状态：桌面端是单窗口 shell + 服务拥有的复制路径 + 传输坞收据 + 可选本地索引搜索 + mock 引导界面 + 通用 rclone 后端配置界面（W5A/M11、W3/M21、W4D/M27、C3/U3/M26、C5/M29、U5/M28、O5/M31、W4E/M33、M32、S7a/M44、S7b/M45、S7c/M46 已合入；main `82482d6`），不是 v1；后端已先行落地。** 已实现原生 GPUI 单窗口外壳（SessionStore、侧栏路由、Browse 的 Kit DataTable 多选/键盘/过滤/排序、可选详情面板、双栏高级开关、窗口大小与路由恢复）、rclone 检测、`TransferService` 拥有的逐文件复制（per-file manifest、逐项进度、取消、live 传输坞、持久化记录、中断恢复、重试需再次确认）、U5 的逐文件收据/部分产物/统一失败模板（能力声明才标 SHA-256，未完成不显示 100%，重试必须重开审批）与 W4D 空目录 `rclone mkdir` 接线、Home/Search 的本地文件名搜索（默认关闭的总开关 + 逐账号开关、隐私 CTA、索引状态/开始/取消/禁用/清除、150 ms 防抖、结果按账号分组且每组最多 50 条、过期/不完整/截断提示；定位或复制前先重新读取云端文件夹，复制仍走 W3 审批对话框）、Recent 的索引最近文件与本地复制记录（分开展示）、Cmd-K 聚焦搜索、只读 CLI（含 `catalog status`），以及 Accounts 引导界面（O5/M31：明确标注的 mock 凭据门/浏览器网关，报告真实 `-34018` BLOCKED，不开浏览器、不写 Keychain、不建账号）；**通用添加云端界面（M44/M45/M46）从 rclone 的 `config providers` 读取全部已安装后端（本机实测 71 个），提供搜索/分组、schema 表单、必填与高级字段、remote 名校验、敏感值只显示 set/unset、写前确认与带警告的完整命令显示/复制；确认后只写入应用独占 `~/Library/Application Support/Olyvo/rclone.conf`（目录 0700、文件与不可变 generation 备份 0600，失败自动恢复、用户确认回滚），配置感知 Browse 显式传 `--config=<app-owned>`，写入后必须 live probe 成功才显示“已连接”；绝不读写用户自己的 rclone 配置，也不启用 RC/authorize/sync/delete/move/覆盖**。adapter 的 W4E 只读能力探测后端（`rclone backend features`，desktop 消费待 M35），以及 `olyvo-transfer`（逐项 checkpoint）、`olyvo-catalog` + `olyvo-catalog-rclone`（扫描使用 `--files-only --no-mimetype`；C5 新增只读 `recent_files` 查询：按 `COALESCE(modified_at, indexed_at) DESC` 排序、上限 200、带 truncated/partial/stale，Debug 脱敏）、`olyvo-credentials`、`olyvo-oauth`、adapter 受管 env builder 与非破坏性 `mkdir`（W4D），以及 domain 的 capability-aware receipt/error-template 模型（R1A，仅内存、不写 journal、不 derive serde）；`cargo test --workspace` 为 **728 passed / 1 ignored（catalog 73, catalog-rclone 36, cli 43, credentials 37, desktop 230, domain 59, journal 36, oauth 68, oauth-spike 13, rclone 109, transfer 24）**。**已接线但有限制**：O5/M31 只是 mock 引导界面，真实 OAuth/Keychain 仍 BLOCKED（`-34018`）；M32 已将 C5 的索引 recent 查询接到 Home/Recent，索引快照与 journal 复制记录分开展示；W4E/M33 只是 adapter 探测后端，desktop 消费待 M35；通用配置路径的密钥会明文落盘、可能进入同用户 `ps`，备份保留旧值，这些残余风险已在界面中明确警示。**2026-11-17 真实 macOS GUI 已观察**：Accounts 页通用入口、全量后端列表（local/alias/webdav/ftp/sftp/s3…）、搜索 `webdav` 过滤到 1 项、WebDAV schema 表单（url/user/pass、remote 名校验、必填/高级字段）、安全边界与应用独占目标路径提示；**完整填写真实凭据 → 写入 → Browse 流程未视觉验证**，需持有真实凭据的人工验证。**尚未实现或未接线**：真实 OAuth 引导、下载打开、真实账号能力探测、打包签名、DnD/IME（U6）、S7d 通用 OAuth/供应商注册；credentials/oauth 仍未接到真实流程。**已知限制**：Recent 同时展示索引 recent 与本地 journal 复制记录两类来源，不合并成单一时间线；CloudPath 拒绝含空格/`+`/`@`/非 ASCII 的导入 remote 名，这类账号的搜索结果无法定位或复制；扫描与搜索共用一个 Catalog 句柄，扫描期间搜索会等待（界面如实显示并提供取消）；Cmd-K 仅单测覆盖、未在 GUI 观察。P0-1/P0-3/P0-4 已由 W3/U5 在代码与服务测试层面处理，但只观察到折叠 dock 的存在，expand/cancel/retry/receipt 与 GUI 进度未在屏幕上验证，因此不宣称已关闭。R1A/M22、W4C/M23、C4/M24、W3/M21、W4D/M27、C3/U3、C5/M29、U5/M28、O5/M31、W4E/M33、M32、S7a/M44、S7b/M45、S7c/M46 已 merged；M35 能力消费、U6、R2/R3 为下一波（R4 随后）。真实 GUI 内容（除新配置页已观察部分）、OAuth 流程、Keychain 真机 roundtrip、真实凭据写入与 1M benchmark 均未验证；distribution/Keychain 真机仍 BLOCKED（`-34018`）。Cmd/Shift-click、Shift+arrow、Cmd+A、sort-with-selection、双击、过滤、copy dialog、双栏 toggle、inspector、Home/Search/索引界面与 dock 展开交互未在屏幕上观察。产品方向已由项目所有者定为 **B：搜索优先的多云工作台**（ADR-0007），桌面端保留 GPUI Kit、重写外壳与编排层。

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

CI 有两个 job：`headless`（Ubuntu：scaffold、fmt、domain/journal/rclone/cli 测试与 clippy）和 `mac-workspace`（macOS：`cargo test --workspace` + workspace clippy，728 tests，catalog 73，desktop 230）。Ubuntu job 仍不运行 transfer/catalog/catalog-rclone/credentials/oauth/oauth-spike，这是已知缺口；合并前请本地跑 `cargo test --workspace`。真实 GUI 内容验证需要在有屏幕录制权限的机器上人工观察；2026-11-17 观察到通用配置入口、全量后端列表、WebDAV 搜索过滤与 schema 表单及安全边界提示，但真实凭据写入与 Browse 仍需人工验证；W5A 单窗口 shell、C3/U3 搜索界面与 U5 收据/失败模板虽已合入，Cmd/Shift-click、Shift+arrow、Cmd+A、sort-with-selection、双击、过滤、copy dialog、双栏 toggle、inspector、Home/Search/索引界面、Cmd-K 以及 dock 的 expand/cancel/retry/receipt 均未在屏幕上验证。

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
- GPUI Kit https://github.com/longbridge/gpui-kit/releases （v0.9.0 固定；0.9.1 已发布但未升级）
- rclone https://rclone.org/changelog/ （v1.76.0，2026-11-06）
- rclone RC security https://rclone.org/rc/ （RC 权限与运行用户相当；不启用 RC server）

## 许可

MIT，详见 [LICENSE](LICENSE)。第三方组件及其许可由 Agent 在首次构建后生成 SBOM 并确认。
