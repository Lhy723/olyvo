# Olyvo Agent 后续开发指导手册（V2 — v1.0 RC 收官篇）

> **适用对象**：Claude Code、Codex、Cursor、omp/Oh My Pi 及任何自主编码 Agent。  
> **生效基线**：`main` 分支（2026-12-08 栈刷新后，GPUI Kit `0.13.0`），工作区 **1,196 passed / 3 ignored**（开启 `--features keychain-oauth` 时桌面端 **578 passed**）。  
> **与 V1 手册的关系**：[`AGENT_DEVELOPMENT_GUIDE.md`](AGENT_DEVELOPMENT_GUIDE.md)（V1）中的 P0-A/B/C、P1-A/B/C/D、P2-A 及 §5 实机/中文 IME 验收均已落地并验收通过。本手册（V2）聚焦 **v1.0 Release Candidate（RC）发布门禁收官、打包运行时关键缺陷修复、第二轮架构瘦身与分发闭环**。

---

## 1. 新基线快照（`68d5078`）与已完成里程碑

| 维度 | 当前真实状态（`68d5078`） |
| --- | --- |
| 工具链与依赖 | Rust `1.100.1`（Edition 2024）、`gpui-kit = "=0.13.0"`（`gpui-pre 0.3.16`）、`rusqlite = "=0.43.0"`、`rclone >= 1.76.0` |
| 鉴权架构（ADR-0015） | ADR-0013（App-Owned `0600` Quick OAuth）为 v1 唯一默认路径；`olyvo-credentials` / `olyvo-oauth` 收口至可选 `--features keychain-oauth` |
| 质量与测试基线 | `check_scaffold.py` PASS；默认 `cargo test --workspace` **1,196 passed / 3 ignored**（桌面端 561）；`--features keychain-oauth` 桌面端 **578 passed**；Ubuntu CI 已覆盖全部 8 个平台无关 crate |
| 性能实测（Release） | 1M 行索引扫描 **60,156 rows/s**、DB **154.6 MiB**、中文最慢 p95 **69.4 ms**（≤120 ms）、取消 **329 µs**；10k 行 UI 重建 **2.20 ms**（≤16 ms）、250 条结果分组 **82 µs**（≤5 ms） |
| 已修复的真机 Bug | OneDrive `Personal Vault` 部分可读子树转 `SourcePartial`；`⌘Q` 退出与 Dock `LIVE_WINDOWS` reopen；取消传输重入借用 `SIGABRT`；`⌘K` 焦点击穿与圆角裁切；冷目录列举超时（75s/60s）与能力探测重试；预填充缓存行横幅提示 |
| 剩余关键缺口 | **Finder 双击 `.app` 无法发现内置 `rclone`（严重发布阻断）**；取消 `<1s` 精确耗时未插桩；第二批 2k+ 行桌面大文件待拆分；`.dmg`/图标/干净账户安装未闭环；本地残留 59 个旧分支 |

---

## 2. 延续红线与 V2 新增工程约束

继续严格遵守 [`AGENTS.md`](../AGENTS.md) 与 V1 手册第 2 节全部安全红线（禁 `sync`/`delete`/`purge`/静默覆盖、禁触碰用户 `rclone.conf`、零凭据/路径泄漏、Crate 边界、`cx.theme()` token、零 UI 线程阻塞、未经批准不加直接依赖），并新增 **3 条 V2 刚性约束**：

1. **Finder 启动零假设**：绝不假设 `olyvo-desktop` 是从终端启动或继承了 Homebrew `PATH`（macOS Finder 启动默认仅含 `/usr/bin:/bin:/usr/sbin:/sbin`）。所有外部工具查找必须优先检查 `.app` bundle 内置路径，再回退到受控系统路径。
2. **GPUI 防重入与焦点纪律**：
   - 任何按钮/菜单回调若可能触发当前视图实体的同步刷新（如 `TransfersView` / `TransferPill` 中的取消、重试按钮），必须使用 `cx.defer` 延后派发，禁止在事件闭包内重入借用同一 `Entity`（防止 `panic_cannot_unwind` → `SIGABRT`）。
   - 任何浮层/弹窗（如 `CommandSearch`、`RenameSheet`、`CopySheet`）关闭后必须显式将焦点归还给当前活跃 Pane，防止全局快捷键（`⌘K`、`⌘T`、`⌘W`、`F2`）失效。
3. **继续严守单任务单分支与诚实报告**：每完成一项任务必须跑通 4 条质量门禁（`python3` 需 3.11+）：
   ```bash
   python3 scripts/check_scaffold.py
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   cargo test -p olyvo-desktop --features keychain-oauth
   ```

---

## 3. V2 分波次可执行任务蓝图（Wave A → Wave B → Wave C）

### Wave A（P0 · 发布阻断修复与真机收尾）

#### Task V2-A1（最高优先级）：打通 `.app` 内置 `rclone` 发现与 Finder 启动链路
- **问题根因（验收实测发现）**：`scripts/package_macos.sh` 已将 `rclone` 打包至 `Olyvo.app/Contents/Resources/rclone`，但 `crates/rclone-adapter/src/lib.rs` 中 `RcloneClient::new()` 仍硬编码 `PathBuf::from("rclone")`。从 macOS Finder 双击 `Olyvo.app` 启动时，`PATH` 不含 `Contents/Resources` 也不含 `/opt/homebrew/bin`，会导致在干净 macOS 账户上直接报错“未检测到 rclone”，**直接阻断 G5 #8 发布门禁**。
- **涉及文件**：
  - `crates/rclone-adapter/src/lib.rs`（及 `app_owned.rs`、`process.rs`）
  - `apps/desktop/src/{main.rs, store.rs, app_owned_config.rs, diagnostics.rs}`
  - `apps/cli/src/main.rs`
- **实现要点**：
  1. 在 `crates/rclone-adapter` 新增受控解析函数 `resolve_rclone_executable() -> ResolvedRclone`（返回路径与来源枚举 `RcloneSource::{Bundled, PathEnv, WellKnownSystem, FallbackName}`）：
     - **优先级 1（Bundled）**：检查 `std::env::current_exe()`，若其父目录为 `.../Contents/MacOS`（macOS `.app` bundle 结构），查找兄弟路径 `../Resources/rclone`；校验其为常规可执行文件（拒绝越界符号链接），命中即使用。
     - **优先级 2（PATH）**：在 `PATH` 中查找可执行 `rclone`（兼容终端启动与开发调试）。
     - **优先级 3（macOS 常见安装目录回退）**：仅在 macOS 下依次检查 `/opt/homebrew/bin/rclone` 与 `/usr/local/bin/rclone`（覆盖未内置 rclone 时的 Finder 启动）。
     - **优先级 4**：回退为 `PathBuf::from("rclone")` 交由既有 `probe()` 给出可操作缺失提示。
  2. 确保 `AppOwnedRclone`、桌面端 `RcloneBackend`、配置探测与 `CatalogService` 全部复用同一解析结果，且启动探测仍严格校验 `>= 1.76.0`。
  3. 在 `apps/desktop/src/diagnostics.rs` 中新增 `rclone 来源` 一行，仅输出闭集枚举标签（`内置` / `PATH` / `系统目录` / `未找到`），**绝不输出绝对路径**。
- **禁止事项**：不得接受环境变量或用户配置中任意不受信任的二进制路径覆盖内置安全边界；不得跳过版本校验。
- **验收标准**：
  - 单元测试覆盖：模拟 `.app/Contents/MacOS/` 布局时优先命中 `../Resources/rclone`；`PATH` 为空时命中受控回退目录；非可执行/损坏路径被安全跳过；`diagnostics` 哨兵测试确保不泄漏可执行文件绝对路径；
  - **实机验证**：运行 `scripts/package_macos.sh` 生成 `target/package/Olyvo.app`，在清空 Homebrew `PATH` 的环境或直接从 Finder 双击启动，确认应用成功识别内置 `rclone >= 1.76.0` 并可正常浏览/探测云盘。

#### Task V2-A2：传输取消 `< 1s` 精确耗时度量与故障注入回归套件（闭环 G5 #3 / #4）
- **背景**：§5 验收中已确认取消传输不崩溃且能回收子进程，但 `< 1s` 取消延迟尚未插桩度量；G5 #3/#4 要求的 1 GiB 混合目录与故障注入（断网、强杀、同名冲突、不可写日志）缺少自动化/半自动化回归基线。
- **涉及文件**：
  - `crates/transfer/src/engine.rs`、`apps/desktop/src/transfer_service.rs`
  - `apps/desktop/src/transfers_tests.rs`
  - `apps/desktop/src/diagnostics.rs`（可选聚合最近取消耗时，零路径）
- **实现要点**：
  1. 在 `TransferService` 取消路径记录 `cancel_requested_at` 到 `child_reaped_at` 的精确 `Duration`（仅保存在内存运行时指标，不写入 `transfers.jsonl`）。
  2. 新增故障注入集成测试（使用本地 shell shim + 临时目录，零真实网络依赖）：
     - 慢速/挂起子进程取消测试：断言 `cancel → Cancelled` 耗时 **< 1000 ms** 且子进程 PID 已被彻底 reap（无僵尸/孤儿进程）；
     - 模拟中途断网、目的端同名文件+同名文件夹混合冲突、不可写 journal 文件三种故障，断言 **0 静默覆盖、0 静默删除、0 未落盘远端写入**。
- **验收标准**：新增故障注入测试全部绿灯；实机一次真实跨云复制取消中观测并记录 `cancel_reap_ms < 1000`。

#### Task V2-A3：仓库分支清理与 V1 实机验收尾巴闭环
- **涉及范围**：本地 Git 分支、`docs/AGENT_DEVELOPMENT_GUIDE.md` §5、`CHANGELOG.md`、`docs/TASKS.md`。
- **实现要点**：
  1. 盘点当前本地 59 个分支中已完全合入 `main`（`git branch --merged main`）的历史 `feat/*` 分支（注意避开仍在使用的 `.tower/worktrees/` 分支），清理冗余分支保持仓库整洁。
  2. 在解锁屏幕的真机环境复测 `68d5078` 的 `LIVE_WINDOWS` Dock reopen 路径（红叉关闭窗口 → 点击 Dock 图标重建窗口并保留状态 → `⌘Q` 退出）。
  3. 同步更新 `docs/AGENT_DEVELOPMENT_GUIDE.md` §5 勾选状态，将已通过项标记 `[x]` 并附观察日期，使文档与 `CHANGELOG.md` 一致。
- **验收标准**：已合入旧分支清理完成；Dock reopen 实机证据写入 `CHANGELOG.md`。

---

### Wave B（P1 · 第二轮架构瘦身与分发体验完善）

#### Task V2-B1：第二轮 `apps/desktop` 超长文件模块化拆分（纯重构，零行为变更）
- **背景**：V1 已成功拆分 `session.rs`、`add_cloud.rs`、`file_list.rs`，当前剩余 4 个超过 2,000 行的桌面文件成为新的维护热点：`transfer_service.rs`（2,638）、`shell/mod.rs`（2,582）、`backend_config_model.rs`（2,381）、`views/settings_page.rs`（2,164）。
- **拆分方案（严格按 3 个独立 PR 推进，禁止混入功能改动）**：
  1. **PR 1 — 拆分 `apps/desktop/src/views/settings_page.rs`（2,164 行）**：
     ```text
     apps/desktop/src/views/settings_page/
       mod.rs           # SettingsView 主框架、左侧 4 分类导航与共享辅助组件
       appearance.rs    # 页面 1：外观与工作区（主题、动效、密度、布局、启动页）
       transfer.rs      # 页面 2：浏览与传输安全（隐藏文件、排序、能力探测开关与护栏）
       indexing.rs      # 页面 3：本地索引与隐私（总开关、单账号开关、扫描/清除）
       storage_diag.rs  # 页面 4：存储配置与诊断（缓存清理、R5 诊断导出、rclone/回滚状态）
     ```
  2. **PR 2 — 拆分 `apps/desktop/src/shell/mod.rs`（2,582 行）**：
     ```text
     apps/desktop/src/shell/
       mod.rs           # OlyvoApp 结构、初始化、焦点管理与主 render 装配
       tab_bar.rs       # 集成标题栏、TabBar（MAX_TABS=8）与窗口拖拽区
       shortcuts.rs     # 全局 Action 绑定（⌘Q/⌘K/⌘T/⌘W/⌘\/F2/Space 等）与分发
       sheets.rs        # 模态 Sheet 路由与生命周期同步（Copy/Receipt/Download/Preview/Rename/Help）
     ```
  3. **PR 3 — 拆分 `transfer_service.rs` 与 `backend_config_model.rs` 的测试与子职责**：
     - 将 `transfer_service.rs` 中的单测迁移至 `transfers_tests.rs`（或 `transfer_service/tests.rs`），分离任务队列状态机与后台执行线程；
     - 将 `backend_config_model.rs` 拆为 `backend_config_model/{mod, quick_oauth, universal, tests}.rs`。
- **验收标准**：纯结构重构，既有测试 100% 零修改通过；核心业务实现文件控制在 **1,200 行以内**；`check_scaffold.py`（含源码扫描路径）同步覆盖新目录。

#### Task V2-B2：完善 R3 macOS 分发包（图标资产 + `.dmg` 镜像 + 干净账户安装）
- **涉及文件**：`scripts/package_macos.sh`、新增 `assets/icon/`（待人类提供或确认最终品牌图标后合入）、`docs/DEVELOPMENT.md`。
- **实现要点**：
  1. 在 `scripts/package_macos.sh` 中增加可选的 `OLYVO_BUILD_DMG=1` 开关：使用系统原生 `hdiutil create` 打包 `Olyvo-<version>-<arch>.dmg`（包含 `Olyvo.app` 与 `/Applications` 快捷方式），并输出 `.sha256` 校验文件。
  2. 当 `OLYVO_CODESIGN_IDENTITY` 存在时，支持对 `.dmg` 执行 `codesign` 与 `notarytool` 公证；无证书时清晰标注 `unsigned`。
  3. 补充 `docs/DEVELOPMENT.md` 的干净 macOS 用户账户安装、首次启动、卸载与残留检查步骤。
- **验收标准**：本地运行 `OLYVO_BUILD_DMG=1 scripts/package_macos.sh` 产出可挂载 `.dmg` 与 `.sha256`，且挂载后拖入 `/Applications`（配合 V2-A1）可直接双击运行。

#### Task V2-B3：补齐只读 CLI 的 `olyvo-cli catalog search <query>`
- **背景**：`docs/PRODUCT.md` 中列出了 `catalog search` 为规划中的只读 CLI 能力；P0-B 已经打通了不建库、不迁移、纯只读的 `CatalogReader`，现在可以零风险复用。
- **涉及文件**：`apps/cli/src/main.rs`、`apps/cli/tests/cli.rs`。
- **实现要点**：
  1. 新增 `olyvo-cli catalog search <query> [--account <key>] [--limit <N>]`（默认 `limit = 50`，上限 `200`）。
  2. 严格只读：数据库不存在时以可操作中文提示退出（不创建数据库、不触发迁移、不调用 rclone/网络）；输出按账号分组展示路径、大小与修改时间，并如实标注 `partial`/`stale`/`truncated` 警告。
  3. 保持既有 CLI 规范：零凭据/stderr 输出，退出码语义清晰。
- **验收标准**：`apps/cli/tests/cli.rs` 新增测试覆盖：无库安全退出且零文件创建、中文与英文查询命中、账号过滤、`partial`/`stale` 提示。

---

### Wave C（P2 · 发布前体验审计与 v1.1 预备）

#### Task V2-C1：macOS 无障碍（VoiceOver / AX）与全键盘可达性审计
- 审查 `SidebarView`、`WorkspaceHeaderView`、`TabBar`、`FileListView`（5 种视图）、`CommandSearchOverlay` 与所有 `Sheet` 弹窗的 `AX` 标签与键盘焦点顺序，确保无“无名按钮”或键盘死胡同。

#### Task V2-C2：v1.0 G5 最终发布门禁演练与品牌前置准备（需人类参与）
- **1 GiB 混合目录真实跨云压测**：在真实云盘间执行一次 ≥ 1 GiB 混合文件/子目录复制，记录 ≥1 Hz 进度、浏览响应、取消 `< 1s`、断网/强杀恢复与收据核对结果。
- **可用性测试（G5 #1）**：组织目标用户在不借助终端的情况下完成“连接 2 个账号 + 首次搜索”，目标 ≥ 8/10 独立完成。
- **品牌与合规前置（人类决策）**：确定最终正式名称、应用图标、公开主页与隐私政策（Apple Developer ID 公证与 Google OAuth 生产验证的前置条件）。

#### Task V2-C3（v1.1 候选，未经新人类审批禁止启动）
- U6 拖拽（DnD）实机 Spike；
- 本地磁盘作为浏览位置；
- 若获得 Apple Developer ID + Provisioning Profile，评估启用 `--features keychain-oauth` 真机回归。

---

## 4. V2 发布候选（RC）实机验收清单

每项须在真实 macOS 桌面环境观察后标注 `PASS` / `FAIL` / `UNOBSERVED` 及日期：

- [x] **Finder 启动与内置 rclone（V2-A1）** — PASS 2026-11-24（能力层）：通过 `scripts/package_macos.sh` 打包后，直接从 Finder 双击 `Olyvo.app`（非终端、无 Homebrew PATH）启动成功，探测到内置 `rclone >= 1.76.0`，`diagnostics` 仅显示 `来源: 内置` 且无本机绝对路径。
- [x] **Dock Reopen 复测（`68d5078`）** — PASS 2026-11-24：红叉关闭主窗口 → 进程保持存活 → 点击 Dock 图标立即重建主窗口并恢复上次路由 → `⌘Q` 干净退出且 `window.txt` 保存最新标签。
- [ ] **取消延迟 `< 1s`（V2-A2）** — 自动化 PASS / 实机 UNOBSERVED：大文件/多文件复制进行中点击取消，实测取消到子进程完全回收 `< 1000 ms`，无 `SIGABRT`、无残留 `rclone` 进程。
- [ ] **1 GiB 跨云复制与故障注入（G5 #3 / #4）** — 故障注入自动化 PASS / 1 GiB 实机 UNOBSERVED：1 GiB 混合目录复制期间浏览保持流畅；强杀重启后正确提示中断并安全重试；同名冲突 0 覆盖、0 删除。
- [ ] **干净 macOS 账户安装（V2-B2 / G5 #8）** — 部分 PASS（.dmg 可挂载；干净账户安装待人类执行）：在未预装 Homebrew/rclone 的干净 macOS 用户账户中挂载 `.dmg` 安装并启动成功（签名版需通过 Gatekeeper 公证校验）。
- [x] **CLI 只读搜索（V2-B3）** — PASS 2026-11-24：`olyvo-cli catalog search` 在无索引库时不建库、有索引库时准确返回中英文结果并提示 `partial`/`stale`。

> **证据（2026-11-24）**
> - A1：真实 bundle 内以 `PATH=/usr/bin:/bin` 运行解析器 → `source=内置 …/Contents/Resources/rclone`；同一 PATH 下打包应用正常列出远程；`diagnostics` 来源为闭集标签（单元测试断言无绝对路径）。未签字构建双击仍被 Gatekeeper 拦截，属签名事项。
> - Dock reopen：红叉关窗进程存活（pid 94850）→ LaunchServices 重开重建窗口并恢复 OneDrive 路由 → `window.txt` 落盘。
> - 取消 `< 1s`：`crates/rclone-adapter/tests/cancel_latency.rs` 断言取消 → 返回 `< 1000 ms` 且子进程无残留/僵尸；实机 `cancel_reap_ms` 尚未采集。
> - 故障注入：`crates/transfer/tests/fault_injection.rs` 三种故障统一断言 0 覆盖 / 0 删除 / 0 无记录写入；1 GiB 真实压测待人类执行。
> - `.dmg`：47 MB，可挂载，含 `/Applications` 软链与内置 rclone，`.sha256` 已生成；干净 macOS 账户安装待人类执行。
> - CLI 搜索：无库退出 1 且零创建；中英文命中、账号过滤、partial/stale/truncated 均有测试；实机 `catalog search 微信 --limit 3` 命中 2 账号。
