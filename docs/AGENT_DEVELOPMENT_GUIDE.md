# Olyvo Agent 后续开发指导手册

> **适用对象**：Claude Code、Codex、Cursor、omp/Oh My Pi 及任何自主编码 Agent。  
> **生效基线**：`main` 分支（2026-12-08 栈刷新后，GPUI Kit `0.13.0`），工作区 **1,196 passed / 3 ignored**。  
> **定位说明**：本文档是 [`AGENTS.md`](../AGENTS.md) 契约的**工程落地版与后续迭代蓝图**，用于在“不破坏安全护栏、不引入架构退化”的前提下，指导 Agent 按 **P0 → P1 → P2** 优先级推进 Olyvo 至 v1 可发布状态。

---

## 1. 真实基线与防误导提示

在修改任何文件之前，必须先对齐当前代码库的真实状态（**注意**：部分旧文档如 `README.md`、`docs/PRODUCT.md`、`docs/ROADMAP.md` 仍停留在 2026-11-17 / `82482d6` / GPUI Kit `0.9.0` / 728 tests，**以当前代码与 `CHANGELOG.md` 为准**）：

| 维度 | 当前真实状态（`c1af73e`） |
| --- | --- |
| 工具链与核心依赖 | Rust `1.100.1`（Edition 2024）、`gpui-kit = "=0.13.0"`（`gpui-pre 0.3.16`，2026-12-08 栈刷新，见 ADR-0001）、`rusqlite = "=0.43.0"`（bundled SQLite）、`rclone >= 1.76.0` |
| 代码规模 | 11 个 workspace crate，总源码约 **80.3k LOC**；其中 `apps/desktop` 占 **50.7k LOC（63.2%）** |
| 测试基线 | `cargo test --workspace`：**1,196 passed, 0 failed, 3 ignored**（`benchmark_1m` 等；桌面端 561，`--features keychain-oauth` 桌面端 578） |
| 桌面端形态 | Arc Floating Canvas 单窗口外壳：多标签（`MAX_TABS=8`）、5 种浏览视图、懒加载缩略图、`PreviewSheet`（图片/代码预览/编辑写回/Quick Look）、`RenameSheet`、`HomeView` 配额图表、全页 `AddCloudView`（3 步 Quick OAuth + 71 后端通用表单）、4 页 `SettingsView`、`⌘K` 搜索浮层、统一传输时间线与逐文件收据 |
| 鉴权现状（双轨并行） | **主用路径（ADR-0013）**：`AppOwnedRclone::authorize_oauth` + `0600` 应用独占 `rclone.conf`；**阻塞路径（ADR-0009）**：`crates/oauth` + `crates/credentials` + `apps/oauth-spike` + `account_gateway.rs`，因无 Apple provisioning profile 在真机 Keychain 返回 `-34018` |
| 必读参考顺序 | `AGENTS.md` → 本文档 → `CHANGELOG.md`（顶部最新 2 节）→ `docs/DECISIONS.md`（ADR-0012/0013/0014）→ `docs/SECURITY.md` → `docs/TASKS.md` |

---

## 2. 不可违背的安全与架构红线（Non-Negotiables）

任何 Agent 任务均不得突破以下红线；如需突破，必须先停止编码、记录原因并请求人类审批与新 ADR：

1. **严格的数据安全边界**：
   - **绝对禁止**：`rclone sync`、`delete`、`purge`、跨 remote `move`、静默覆盖（跨云复制必须保留 `copy`/`copyto --ignore-existing`）、启用 rclone RC server、通过 shell 字符串拼接执行命令。
   - **唯一允许的窄写入例外（ADR-0014）**：
     - `SafeRename`：仅限同 remote、同父目录单级重命名（`moveto <src> <dst> --no-traverse`），必须先执行 live `lsjson` 冲突检查（含大小写不敏感保护），对目录重命名必须检查 `Features.DirMove` 并在非原子时二次确认。
     - `SafeEditWriteBack`：仅限应用内编辑文本/代码，写回前必须先落盘 `0700`/`0600` `.olyvo-edit-backup` 快照，并通过 live `lsjson` 校验远端 `(size, modified_at)` 乐观锁未变化；冲突时禁止覆盖，仅允许另存为或放弃。
     - 每次写入操作前均须在 `transfers.jsonl` 持久化 `Started`/`Finished` 审计记录，且在 `transfers.rs` 中禁止对 `rename-*`/`edit-*` 触发复制重试。
2. **凭据与配置隔离**：
   - 严禁读取、创建、修改或重命名用户自己的 `~/.config/rclone/rclone.conf` 或 `RCLONE_CONFIG` 环境变量指向的配置。
   - 应用独占配置仅限 `olyvo_journal::default_data_dir()/rclone.conf`（目录 `0700`，文件及不可变 generation 备份 `0600`），调用 rclone 时显式传 `--config=<app-owned>` 或 `--config=`。
   - 严禁将 token、`client_secret`、密码、完整 argv/env 或裸 `rclone` stderr 写入日志、`Debug` 输出、`transfers.jsonl`、`catalog.sqlite3`、设置文件、诊断导出或测试快照。
   - 不得把 `app/` 配置文件型 remote 混入 `ManagedRclone` 的受管子进程环境。
3. **Crate 依赖边界（由 `scripts/check_scaffold.py` 强制守护）**：
   - `crates/domain`：零 I/O、零 UI、零 rclone、零 SQLite、零 secret 类型。
   - `crates/journal`：零 UI、零 rclone、零网络。
   - `crates/catalog`：零 GPUI、零 rclone、零网络；唯一同时感知 catalog 与 adapter 的是 `crates/catalog-rclone`。
   - `crates/rclone-adapter`：零 GPUI、零 Keychain。
   - `apps/desktop/src/views/*`：视图层不得直接调用 rclone、SQLite 或文件 I/O，必须经由 `SessionStore` / `TransferService` / `CatalogService` / `DownloadService` / `ThumbnailService` 编排。
4. **绝不伪造状态与证据**：
   - 账号仅在 live probe 成功后显示“已连接”；未完成传输绝不显示 100%；SHA-256 校验标签仅在后端能力声明/探测支持时显示。
   - **环境诚实原则**：未在真实 macOS 屏幕观察过的 UI 交互，绝不在提交信息或文档中宣称“GUI 已验证”；仅检查进程存在或窗口列表不等于 GUI 验证。
5. **UI 与线程规范**：
   - 严禁在 GPUI UI 线程执行子进程、SQLite 查询或阻塞文件 I/O；使用后台线程 + `async_signal::SignalSender` 零空转唤醒。
   - 严禁硬编码 hex 颜色，必须使用 `cx.theme()` 与 `theme/palette.rs` token；持久文案使用 `SharedString`；元素 ID 必须基于稳定领域值（如 remote 名、路径），不可使用易变列表下标。
6. **依赖准入**：
   - 未经人类明确批准，不得在 `Cargo.toml` 中新增任何直接依赖（`Cargo.lock` 中的传递依赖不构成批准）。

---

## 3. 标准 Agent 执行工作流（SOP）

每次接手任务，严格按以下 6 步闭环执行：

### Step 1：前置检查与范围锁定
- 确认 `git status` 干净（或先处理既有未提交改动），**一个 Task ID 对应一个独立分支/PR**。
- 核对任务依赖是否已满足、是否触及需人类审批的红线（如新增依赖、修改 OAuth Scope、变更安全架构）。
- 编码前先输出简短计划：列出将要修改的文件、核心不变量、新增测试点。

### Step 2：最小垂直切片实现
- 优先在纯 Rust 领域层/服务层落地逻辑并补齐单测，再接入桌面端视图。
- 涉及多标签异步结果（`List`、`Setup`、`Config` 等）必须携带并按 `owner: TabId` 路由，避免切标签后结果串台。
- 涉及用户可见错误必须使用统一错误模板（`feedback.rs` / `domain::receipt::ErrorTemplate`）：写明**发生了什么、保留了什么状态、下一步建议**，禁止透出裸 stderr 或“未知错误”。

### Step 3：必跑本地质量门禁（缺一不可）
```bash
python3 scripts/check_scaffold.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
- 涉及安全/凭据/脱敏的任务：**必须新增 sentinel 泄漏测试与 `0700`/`0600` 权限测试**。
- 涉及 catalog 性能的任务：在 release 模式下运行并记录日期与指标：
  ```bash
  cargo test --release -p olyvo-catalog --test benchmark_1m -- --ignored --nocapture
  ```

### Step 4：GUI 与实机验证（涉及界面改动时）
- 启动桌面端 `cargo run -p olyvo-desktop` 进行实机操作验收。
- 若运行环境无 macOS 屏幕录制/交互权限，必须在交付说明中**明确列出哪些项已通过单测、哪些项仍待人工实机观察**。

### Step 5：文档与变更记录同步
- 只要改变了行为、架构或验收状态，必须在同一 PR 中同步更新：
  - `CHANGELOG.md`（记录变更内容、测试数变化与诚实的 GUI 验证边界）
  - `docs/TASKS.md`（更新对应任务状态）
  - `docs/DECISIONS.md`（如涉及架构取舍或新约定）

### Step 6：Definition of Done（完成判定）
满足以下全部条件方可标记完成：
1. 4 条质量命令全部 0 error / 0 warning；
2. 边界条件与回归测试覆盖充分，无跳过或弱化既有断言；
3. 零凭据/路径/文件名泄漏；
4. 文档与代码实际行为一致，无夸大验证范围。

---

## 4. 分波次后续开发任务蓝图（P0 → P1 → P2）

> Agent 应按优先级从上到下依次领取任务，**不要跳过 P0 直接做 P2 新功能**。

### 波次 P0：稳定性止血、核心体验补齐与基线收敛

#### Task P0-A：收口工作区未提交改动、旧分支与核心文档同步
- **目标**：消除代码与文档的严重漂移，建立干净的 `main` 基线。
- **涉及文件**：
  - 未提交改动审查：`apps/desktop/src/shell/mod.rs`、`apps/desktop/src/views/file_list.rs`、`apps/desktop/src/views/home.rs`、`apps/desktop/src/views/inspector.rs`、`skills/`
  - 文档同步：`README.md`、`docs/PRODUCT.md`、`docs/ROADMAP.md`、`AGENTS.md`（更新 GPUI Kit `=0.10.0`、847 tests、Workbench v2 现状）
- **实现要点**：
  1. 逐文件审阅当前 4 个未提交 diff，确认是否属于完整 UI 微调后单独提交或清理；确认 `skills/` 是否应加入 `.gitignore` 或移除。
  2. 更新 `README.md` / `PRODUCT.md` / `ROADMAP.md` / `AGENTS.md` 中的过时版本与测试数，保持“已单测 vs 已实机观察”的诚实措辞。
- **验收标准**：`git status` 干净；`python3 scripts/check_scaffold.py` 通过；文档中不再出现 `GPUI Kit 0.9.0` 或 `728 tests` 作为“当前状态”的矛盾表述。

#### Task P0-B：Catalog 扫描与搜索读写分离（SQLite WAL 独立只读连接）
- **背景**：当前 `apps/desktop/src/catalog_service.rs` 中单个工作线程独占一个非 `Sync` 的 `Catalog` 句柄，后台递归扫描期间所有搜索与 Recent 查询都会排队阻塞。
- **涉及文件**：
  - `crates/catalog/src/db.rs`、`crates/catalog/src/lib.rs`、`crates/catalog/src/search.rs`、`crates/catalog/src/recent.rs`
  - `apps/desktop/src/catalog_service.rs`
- **实现要点**：
  1. 在 `crates/catalog` 中确认 WAL 模式与 `busy_timeout` 配置，暴露轻量的只读查询句柄（基于 `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`），严格禁止写操作与建库/迁移。
  2. 在 `CatalogService` 中拆分 **写/扫描通道（Scan Worker）** 与 **只读查询通道（Query Worker）**：扫描进行时，搜索与 `recent_files` 直接走独立只读连接并发响应，同时保留“正在索引（结果可能不完整）”的诚实状态徽标。
  3. 确保 `clear_index`（物理删除 DB/WAL/SHM）前安全关闭/排空只读句柄，防止句柄泄漏导致已删除 inode 残留或重新打开失败。
  4. 保持 `0700`/`0600` 权限与零日志泄漏不变量。
- **禁止事项**：不得在未开启 opt-in 时自动创建数据库；不得为了并发而去掉搜索取消（`CancelToken` / request-id）机制。
- **验收标准**：
  - 新增集成测试：使用阻塞/慢速 mock `ListingSource` 模拟扫描进行中，并发发起 `search()` 与 `recent_files()` 必须在 **< 100 ms** 内返回，不等待扫描结束；
  - 新增测试：扫描中执行 `cancel` + `clear_index`，确认 DB/WAL/SHM 全部删除且无文件句柄冲突。

#### Task P0-C：对齐 `CloudPath` 与 `rclone-adapter` 的合法 Remote 名称规则
- **背景**：`crates/rclone-adapter/src/parse.rs`（`is_valid_remote_name`）已支持含空格、`+`、`@` 及 Unicode 的合法 rclone remote 名，但 `crates/domain/src/lib.rs` 中 `CloudPath::parse` 仍限制为 ASCII 字母数字及 `_-.`，导致这类导入账号在搜索结果定位、复制、索引中全部失败。
- **涉及文件**：
  - `crates/domain/src/lib.rs`
  - `crates/rclone-adapter/src/parse.rs`
  - `crates/catalog-rclone/src/lib.rs`
  - `apps/desktop/src/{session.rs, catalog_service.rs, transfer_service.rs}`
- **实现要点**：
  1. 将 `CloudPath::parse` 的 remote 名校验与 `rclone-adapter` 对齐：允许非空且不含 `:`、`/`、`\` 及控制字符的名称（保留 `app/` 前缀区分逻辑，拒绝首尾空白或裸 `app/`），同时严防路径穿越（`.`、`..`、绝对路径、`\0`）与 `-` 开头的 flag 注入风险（确认下游 rclone 调用已对路径参数做 `--` 或 `remote:path` 隔离）。
  2. 核查 `transfers.jsonl` 序列化/反序列化、`catalog` 的 `account_key` 存储、以及 UI 元素 ID 生成是否能安全处理含空格/`+`/`@`/中文的 remote 名。
  3. 同步更新 `olyvo-cli doctor` 中关于旧版 remote 名兼容性的提示（如不再受限则调整文案）。
- **验收标准**：
  - `crates/domain` 新增测试覆盖 `"my drive:docs/a.txt"`、`"user+work@corp:报告/2026.pdf"`、`"app/家庭网盘:照片"` 解析、round-trip、`parent()`、`segments()`、`join()` 及非法输入拒绝（`":a"`、`"a/b:c"`、`"bad\nname:x"`）；
  - `crates/catalog-rclone` 与 `apps/desktop` 新增端到端测试：含空格/`+`/`@`/中文的 remote 可完成索引、搜索、定位与跨云复制计划构建。

---

### 波次 P1：架构减负、鉴权收口与 v1 发布门禁

#### Task P1-A：双轨 OAuth 架构收口决策与代码解耦（需先经人类确认 ADR）
- **背景**：当前仓库同时维护 ADR-0009（Keychain 受管路径，约 9.3k LOC，因 `-34018` 阻塞）与 ADR-0013（App-Owned `0600` Quick OAuth，已跑通架构）。
- **执行前置**：**开始编码前必须向人类确认二选一方向**：
  - **方案 A（推荐，若短期不办 Apple Developer ID 签名）**：新增 ADR-0015，确立 ADR-0013 为 v1 唯一桌面 OAuth 路径；将 `olyvo-oauth`、`olyvo-credentials`、`account_gateway.rs` 放入 `apps/desktop` 的可选 Cargo feature（如 `keychain-oauth`，默认关闭），剥离桌面端死代码与编译负担，但保留底层 crate 源码与测试以便未来启用。
  - **方案 B（若已具备 Apple Developer ID + Provisioning Profile）**：先跑通 `apps/oauth-spike` 的真机 Keychain roundtrip，消除 `-34018`，再将真实凭据链路接入 `AddCloudView` 并明确两条路径的切换策略。
- **验收标准**：`docs/DECISIONS.md` 记录人类签字后的决策；默认构建不再携带未启用的冗余 mock 网关；`check_scaffold.py` 同步更新并全绿。

#### Task P1-B：`apps/desktop` 巨石文件模块化拆分（纯重构，零行为变更）
- **目标**：将超过 2,000 行的核心桌面文件按职责拆分，降低编译耦合与回归风险。**拆分为 3 个独立小 PR，严禁混入功能改动**：
  1. **PR 1 — 拆分 `apps/desktop/src/session.rs`（4,807 行）**：
     ```text
     apps/desktop/src/session/
       mod.rs          # SessionState 顶层定义、TabId/TabState、pub re-exports
       types.rs        # Route, WorkspaceView, ActiveSheet, PaneLayout, Sort, Selection, ProbeStatus
       pane.rs         # PaneState 导航、过滤、排序、多选逻辑
       commands.rs     # Command, Effect, Event 枚举定义
       reducer.rs      # SessionState::apply 核心分发与跨模块协调
       tests.rs        # 既有单测迁移（保持 100% 通过）
     ```
  2. **PR 2 — 拆分 `apps/desktop/src/views/add_cloud.rs`（3,448 行）**：
     ```text
     apps/desktop/src/views/add_cloud/
       mod.rs          # AddCloudView 主容器与 Tab 路由（退出时清空内存敏感态）
       quick_oauth.rs  # Tab 1：3 步快捷连接 OAuth 向导
       universal.rs    # Tab 2：71 后端列表、搜索过滤、schema 表单与写前确认页
       manage.rs       # Tab 3：已配置 remote 管理、改名、重新授权与回滚
     ```
  3. **PR 3 — 拆分 `apps/desktop/src/views/file_list.rs`（2,438 行）**：
     ```text
     apps/desktop/src/views/file_list/
       mod.rs          # FileListView 状态、键盘/右键菜单与视图模式分发
       list_view.rs    # 列表视图（uniform_list）
       grid_view.rs    # CompactGrid / LargeGrid 网格与缩略图卡片
       miller_view.rs  # MillerColumns 分栏视图
       gallery_view.rs # Gallery 画廊视图
     ```
- **验收标准**：纯结构重构，外部 API 与所有 328+ 桌面端测试零修改通过；单个源码文件原则上控制在 **1,200 行以内**；`cargo clippy --workspace --all-targets -- -D warnings` 零警告。

#### Task P1-C：落地 R5 脱敏诊断导出（Redacted Diagnostics Export）
- **目标**：满足 `docs/PRODUCT.md` 与 `docs/TASKS.md` 的 R5 发布门禁，让用户在遇到异常时能一键导出安全可分享的排障摘要。
- **涉及文件**：
  - 新增 `apps/desktop/src/diagnostics.rs`（或先在纯逻辑模块中实现，供 CLI 与 Desktop 共用）
  - `apps/desktop/src/views/settings_page.rs`（接入“存储配置与诊断”页的导出按钮与包含项明示文案）
- **实现要点**：
  1. 导出内容仅包含：Olyvo 版本、OS 架构、rclone 版本与探测状态、已配置 remote **数量与后端类型分布**（不含名称）、catalog 聚合统计（沿用 `olyvo_catalog::read_status`，零文件名/路径）、传输日志聚合计数与错误类型分布（零路径/项目名）、各关键阶段耗时统计。
  2. **绝对禁止包含**：任何文件名、路径、remote 名称、搜索词、邮箱、token、`client_secret`、rclone stderr 或本地用户绝对路径（如 `/Users/<name>`）。
  3. UI 导出前明确列出“包含什么 / 不包含什么”。
- **验收标准**：新增 **sentinel 泄漏回归测试**——构造包含特定哨兵字符串的文件名、remote 名、搜索词、token、stderr，验证生成的诊断文本中**零命中**任何哨兵字符串。

#### Task P1-D：补齐 CI 覆盖面与 R3 macOS 打包分发脚本
- **涉及文件**：
  - `.github/workflows/ci.yml`
  - `scripts/package_macos.sh`（新增，可复现构建脚本）
- **实现要点**：
  1. 扩展 `.github/workflows/ci.yml` 的 Ubuntu `headless` job，将平台无关 crate（`olyvo-transfer`、`olyvo-catalog`、`olyvo-catalog-rclone`、`olyvo-oauth`）纳入测试与 clippy，缩短 PR 反馈周期。
  2. 编写可复现的 macOS `.app` bundle 组装脚本（`Info.plist`、应用图标、`olyvo-desktop` 二进制、可选内置 `rclone >= 1.76.0` 版本校验与许可证清单 SBOM 生成）；签名与公证步骤通过环境变量参数化，无证书时可输出未签名本地测试包并诚实标注。
- **验收标准**：Ubuntu CI 覆盖全部非 macOS 专属 crate；本地可一键产出可双击启动的 `Olyvo.app` 并通过 `rclone >= 1.76.0` 启动自检。

---

### 波次 P2：规模压测与 v1.1 能力预研（v1 发布后启动）

1. **Task P2-A：1M 级索引性能与 UI 路径压测**：在 release 模式下重跑 `benchmark_1m`（验证 p95 ≤ 120 ms、p99 ≤ 300 ms、DB ≤ 250 MB），并在 `apps/desktop` 增加模拟 1M 库 + 150 ms 防抖 + 分组渲染的 UI 路径延迟基准。
2. **Task P2-B：拖拽（DnD）Spike（U6）**：按 `docs/TASKS.md` U6 规格做限时验证（多选 3 行拖至另一栏、文件夹/空白区命中、Esc 取消、保持多选）；未达标则显式记录延期并保持键盘基线。

---

## 5. 实机 GUI / 真实云盘 / 中文 IME 人工验收清单（R4 / U6 门禁）

在宣称 v1 就绪或关闭历史 P0（P0-1/P0-3/P0-4）前，必须在真实 macOS 桌面环境逐项观察并勾选以下条目（每项标注 `PASS` / `FAIL` / `UNOBSERVED` 与观察日期）：

- [x] **账号连接与隔离**（观察 2026-11-24）：使用真实测试账号（Google Drive / OneDrive / Dropbox 任选其一 + WebDAV/S3）走完 Quick OAuth 与通用表单写入 → live probe 通过 → 核查 `~/.config/rclone/rclone.conf` 未被修改、应用独占 `rclone.conf` 权限为 `0600`、备份与回滚可用。
- [x] **首页与多标签**（观察 2026-11-24；含 ⌘Q 退出与 window.txt 保存）：`HomeView` 渲染 < 300 ms、配额图表与空间卡片真实反映探测状态；`⌘T` 新建标签、`⌘W` 关闭标签、重启恢复标签与窗口几何尺寸。
- [x] **多视图与预览**（观察 2026-11-24）：List / CompactGrid / LargeGrid / MillerColumns / Gallery 切换流畅；10k 文件目录滚动无明显掉帧；可见区图片懒加载缩略图正常且退出清理临时目录；`Space` 打开 `PreviewSheet` 预览图片、512 KiB 代码与 macOS Quick Look。
- [x] **跨云复制与中断恢复（P0-1 / P0-3 / P0-4）**（观察 2026-11-24；取消时延见 V2-A2：自动化 `< 1000 ms` + 子进程回收，实机精确耗时仍待采集）：复制含子目录的混合文件夹 → 关闭确认弹窗任务仍在后台运行且浏览不卡顿 → 进度 ≥1 Hz 实时刷新 → 中途取消在 1 s 内终止并回收 rclone 子进程 → 强杀进程重启后横幅提示“已中断” → 重试重新弹窗确认且跳过已确认文件、零静默覆盖 → 收据准确区分校验等级。
- [x] **安全写入（ADR-0014）**（观察 2026-11-24）：`F2` 重命名（含同名冲突拦截、大小写冲突拦截）；应用内编辑文本保存写回 → 制造远端外部修改后再次保存，确认乐观锁拦截并提供“另存为/放弃”且 `.olyvo-edit-backup` 完好。
- [x] **本地索引与搜索**（观察 2026-11-24）：默认关闭 → 手动开启单账号索引 → 扫描中发起 `⌘K` 搜索（P0-B 后应立即响应）→ 定位与复制先 live re-list 再弹窗 → 一键清除索引后确认 DB/WAL/SHM 物理删除。
- [x] **中文输入法（IME，G4/G5 强门禁）**（观察 2026-11-24，机主本人用自带拼音输入法走完四步；无残留候选窗、无吞字、无重影）：在搜狗/系统拼音输入法下完整走通「过滤框输入中文 → `⌘K` 搜索中文文件名 → 打开复制预览 → 目标路径选择器 → `RenameSheet` 重命名」，确认**切换焦点或关闭浮层后无残留拼音候选窗、无吞字/重影**。

---

## 6. 常见踩坑速查（Gotchas）

1. **GPUI 单元测试 `#[test]` 宏遮蔽**：在 glob 导入 `gpui_kit` / `gpui` 的文件里，**绝不能在 `mod tests` 中写 `use super::*;`**，否则 GPUI 重导出的 `test` 宏会遮蔽标准 `#[test]` 导致编译报错。务必显式导入所需符号或拆出独立测试模块。
2. **避免重入读取 `OlyvoApp` / `SessionStore`**：在 GPUI `observe` 回调或视图切换钩子中切勿重入借用同一个 `Entity<OlyvoApp>`（参见历史修复 `ee13303`），需要跨实体派发命令时使用 `cx.defer` 或单向命令队列。
3. **视图高度与滚动容器**：全页视图（如 `SettingsView`、`AddCloudView`）必须赋予明确的 `size_full()` 高度约束，滚动容器必须绑定稳定 stateful `ElementId`，否则 GPUI 布局会塌缩或无法滚动（参见历史修复 `63f80af`）。
4. **不要用 `#[cfg(test)]` 规避 `check_scaffold.py`**：`scripts/check_scaffold.py` 会专门解析非测试代码与 `[target.'cfg(...)'.dependencies]`，仅剥离文件尾部的 `#[cfg(test)] mod tests` 块；任何跨边界依赖都会直接挂掉 CI。
5. **严禁自动重试与隐藏失败**：传输中断或校验失败只能由用户显式重新确认后重试；任何时候不要静默吞掉 `Result::Err` 或把 `None` 文件大小当成 `0` 字节计算。
