# Olyvo Agent 后续开发指导手册（V4 — 架构重组、复用性提升与产品力跃升篇）

> **适用对象**：Claude Code、Codex、Cursor、omp/Oh My Pi 及任何自主编码 Agent。  
> **生效基线**：`main` 分支 `e079c44` + 工作区 V3-4A 面包屑快切（2026-11-25），工作区 **919+ passed / 3 ignored**（桌面端 **373 passed / 2 ignored**）。  
> **演进定位**：V1–V3 已完成安全底座、批量复制（6.7×）、内置 `rclone`、DMG 双模式打包（`olyvo-desktop` 35.2 → 21.2 MB；Lite DMG 8.8 MB）、缩略图降采样（62× 空间压降）、实时传输速率、多维搜索、空间洞察与置顶文件夹。本手册（V4）聚焦 **代码架构分层与存放结构重组、跨 Crate 复用性治理、二次体积/内存深挖、Preview 2.0 闭环、界面动效精修与杀手级只读新功能（跨云目录对比）**。

---

## 1. 当前架构审计与量化基线（2026-11-25）

通过实测打包产物与全仓源码扫描，V4 锁定了 6 类最值得投入的工程与产品杠杆：

| 维度 | 当前实测现状 | 核心问题与 V4 目标 |
| --- | --- | --- |
| **代码存放结构** | `apps/desktop/src/` 根级直接平铺 **36 个文件/目录**，Service、Model、Infra 混放；新出现 3 个 2,000+ 行文件：`views/command_search.rs`（2,302）、`views/home.rs`（2,246）、`catalog_service.rs`（2,171） | 将 `apps/desktop/src/` 按 `services/`、`models/`、`infra/`、`session/`、`shell/`、`theme/`、`views/` 清晰分层，并拆分 3 个 2,000+ 行热点文件 |
| **代码复用性** | 重复工具函数遍布全仓：`civil_from_days` 复制 **7 份**、`now_unix` **6 份**、`format_bytes` **4 份**、`ensure_private_dir` **3 份**；视图层卡片/徽标/空态/路径行样式重复 | 沉淀无重依赖的公共工具层（`crates/domain::fmt_time` 或轻量 `crates/support`）+ 桌面端共享 UI 组件库 `views/components/`，消除跨模块复制粘贴 |
| **打包体积与内存** | `Olyvo.app` **108 MB**（`olyvo-desktop` **21 MB** + `rclone` **85 MB** + `olyvo.icns` **1.1 MB**）；Full DMG **42 MB** / Lite DMG **8.8 MB**；`PreviewSheet` 关闭后缓冲区与运行时 RSS 尚无统一观测指标 | 压缩 `.icns` 体积、评估 `lto = "fat"` 与无用特征裁剪；Preview 关闭即刻释放解码/文本缓冲；在 `diagnostics.rs` 增加纯数值 RSS 与缓存水位指标 |
| **核心功能** | 跨云复制仅支持单任务串行、无多任务排队；`HomeView` 空间洞察无法直接唤起 `PreviewSheet`（因视图拿不到 Shell 实体）；V3-5C Preview 交互层（缩放/旋转/切图/Markdown）因未接线已撤回 | 落地 FIFO 传输队列、通过 `SessionStore` Command 解耦“任意视图唤起 Preview”、补全 PreviewSheet 2.0 交互层 |
| **界面与动效** | `motion.rs` 已零死代码，但页面切换、面包屑/Toast 堆叠、列表选中微反馈与正式品牌图标仍有打磨空间 | 引入 `theme/tokens.rs` 统一间距/圆角/层级、补全微动效与正式图标定稿、完成未测 GUI 项实机复核 |
| **高价值新功能** | 跨云搬运目前靠人工肉眼比对两侧目录 | 落地**只读跨云目录对比（Folder Diff）**——一键对比两个云端目录的新增/缺失/大小差异，并一键生成 `--ignore-existing` 安全复制计划 |

---

## 2. 不可违背的红线（V4 延续与新增）

1. **先提交当前未提交工作区**：开工前请先将当前未提交的 V3-4A Part 2 改动（`CHANGELOG.md`、`apps/desktop/src/views/header.rs`、`docs/DECISIONS.md`、`docs/TASKS.md`）做一次独立提交，确保 `git status` 干净后再切分支。
2. **安全与隔离红线零妥协**：严禁 `rclone sync`/`delete`/`purge`/跨 remote `move`/静默覆盖/RC server/读写用户 `rclone.conf`/裸 stderr 与凭据泄漏。
3. **测试纪律（遵循 `docs/TESTING.md`）**：不写重复或装饰性测试；优先写契约测试、不变量测试、边界与哨兵泄漏测试；单测时间断言不绑定宿主机 CPU 速度。
4. **纯重构与功能改动严格分离**：目录重组（Wave 1）和文件拆分必须单独提交、零行为变更，便于审阅与回滚。
5. **每次提交必过 5 条门禁**（`python3` 需 3.11+）：
   ```bash
   python3 scripts/check_scaffold.py
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   cargo test -p olyvo-desktop --features keychain-oauth
   ```

---

## 3. 分波次可执行任务蓝图（Wave 1 → Wave 6）

### Wave 1：项目代码架构与存放结构重组（纯结构重构，零行为变更）

#### Task V4-1A：`apps/desktop/src/` 顶层目录分层重组
- **背景**：当前 `apps/desktop/src/` 根级平铺 36 个模块，新人与 Agent 定位代码成本高。
- **目标目录结构**：
  ```text
  apps/desktop/src/
    main.rs
    store.rs                 # 应用顶层 Store 编排
    session/                 # 纯状态机与 reducer（已有）
    shell/                   # 窗口壳、TabBar、快捷键、Sheet 调度（已有）
    theme/                   # 主题、色板、设计 Token（已有）
    motion.rs                # 统一动效原语（已有）
    models/                  # 纯数据结构与视图模型（零 I/O）
      mod.rs
      accounts.rs            # 原 accounts_model.rs + accounts_contract.rs
      backend_config/        # 原 backend_config_model/
      download.rs            # 原 download_model.rs
      index.rs               # 原 index_model.rs
      recent.rs              # 原 recent_model.rs
      search.rs              # 原 search_model.rs
      setup.rs               # 原 setup_model.rs
      receipt.rs             # 原 receipt.rs
      feedback.rs            # 原 feedback.rs
    services/                # 拥有后台线程/子进程/数据库句柄的应用服务
      mod.rs
      catalog/               # 原 catalog_service.rs（见 V4-1B 拆分）
      transfer/              # 原 transfer_service/
      download.rs            # 原 download_service.rs
      thumbnail.rs           # 原 thumbnail_service.rs
      onboarding.rs          # 原 onboarding_service.rs
      account_gateway.rs     # #[cfg(feature = "keychain-oauth")]
    infra/                   # 本地安全文件、缓存、进程与诊断基础设施
      mod.rs
      async_signal.rs
      app_owned_config.rs
      app_owned_meta.rs
      diagnostics.rs
      listing_cache.rs
      media_meta.rs
      memory_reclaim.rs
      orphan_sweep.rs
      pinned.rs
      rclone_backend.rs
      safe_write.rs
      settings.rs
    views/                   # GPUI 视图层（含新增 components/）
  ```
- **实现要点**：
  1. 分 2–3 个机械移动 PR（先移 `models/`，再移 `infra/`，再移 `services/`），同步更新 `scripts/check_scaffold.py` 中的路径扫描规则（特别是 `no console output` 与 `icon_button_label_offenders`）。
  2. 保持 `keychain-oauth` feature 编译与测试零退化。
- **验收标准**：`apps/desktop/src/` 根级文件/目录数从 **36 降至 ≤ 10**；全量默认测试与 `--features keychain-oauth` 测试 100% 零修改通过；`check_scaffold.py` 绿灯。

#### Task V4-1B：拆分新膨胀的 3 个 2,000+ 行文件
- **涉及文件与目标拆分**：
  1. `views/command_search.rs`（2,302 行）→ `views/command_search/{mod.rs, filters.rs, results.rs, tests.rs}`
  2. `views/home.rs`（2,246 行）→ `views/home/{mod.rs, overview.rs, charts.rs, insights.rs, tests.rs}`
  3. `services/catalog`（原 `catalog_service.rs`，2,171 行）→ `services/catalog/{mod.rs, scan_worker.rs, query_worker.rs, tests.rs}`
- **验收标准**：纯结构拆分，业务实现单文件均控制在 **1,200 行以内**，全量测试零修改通过。

---

### Wave 2：跨 Crate 与 UI 复用性治理（消除复制粘贴）

#### Task V4-2A：提取公共时间、字节格式化与私有文件权限原语
- **背景**：实测全仓存在 **7 份 `civil_from_days`**、**6 份 `now_unix`**、**4 份 `format_bytes`**、**3 份 `ensure_private_dir`**。
- **涉及文件**：
  - `crates/domain/src/fmt_util.rs`（新增纯无 I/O 模块，供 `domain`/`rclone-adapter`/`cli`/`desktop`/`oauth-spike` 复用：`civil_from_days`、`format_unix_utc`、`format_bytes_human`、`format_duration_compact`、`now_unix_secs`——注意保持 `domain` 零外部新依赖，仅用 `std::time` 与纯算术）；
  - `crates/journal/src/lib.rs`（复用已有的 `ensure_data_dir` / `ensure_private_file_mode`，统一替代 `app_owned_config.rs`、`thumbnail_service.rs` 中重复的 `ensure_private_dir`；`crates/catalog` 若因边界不依赖 `journal` 则在注释中显式说明或抽轻量 `crates/fs-private`——优先不新增 crate 以免复杂化依赖树）。
- **验收标准**：全仓 `civil_from_days` 仅保留 **1 份**唯一实现；`format_bytes` 在桌面端统一走 `views/format.rs`（封装 `domain::fmt_util`）；删除全部重复实现且零行为回归。

#### Task V4-2B：沉淀桌面端共享 UI 组件原语库（`views/components/`）
- **涉及文件**：新增 `apps/desktop/src/views/components/{mod.rs, card.rs, badge.rs, empty_state.rs, copyable_path.rs}`，并重构 `views/home/`、`views/command_search/`、`views/inspector.rs`、`views/transfers.rs`、`views/recent.rs` 复用之。
- **实现要点**：
  1. 封装统一风格的可复用构建器：`section_card`（统一圆角/边框/内边距）、`status_badge`（已连接/部分/过期/失败语义色）、`empty_or_error_panel`（统一图标/标题/原因/下一步按钮，符合 `feedback.rs` 契约）、`copyable_path_row`（带 `accessibility_label` 与点击触发 Toast）。
  2. 配套新增 `apps/desktop/src/theme/tokens.rs`，集中管理间距（`SPACE_XS/SM/MD/LG`）、圆角（`RADIUS_SM/MD/LG`）、字号与 z-index 层级，避免视图里散落魔数。
- **验收标准**：至少 4 个核心视图切换至共享组件原语；`check_scaffold.py` 图标按钮无障碍门禁全绿；视图代码总行数净减少。

---

### Wave 3：打包体积与运行时内存二次深挖

#### Task V4-3A：二进制、图标与 Lite 分发体验再优化
- **涉及文件**：`Cargo.toml`、`assets/icon/build_icns.sh`、`scripts/package_macos.sh`、`apps/desktop/src/views/add_cloud/`（或 rclone 缺失引导页）。
- **实现要点**：
  1. **压缩 `.icns` 资产**：当前 `olyvo.icns` 为 **1.1 MB**，检查 `build_icns.sh` 中 PNG 位深/冗余尺寸（移除不必要的非标准分辨率或用 macOS 自带 `sips`/无损压缩减小 PNG 体积），目标降至 **≤ 350 KB**。
  2. **评估 `lto = "fat"` 与符号裁剪**：实测对比 `lto = "thin"` vs `lto = "fat"` 对 `olyvo-desktop`（当前 21.2 MB）的进一步缩减幅度与编译时长，仅当体积降幅 ≥ 10% 且 1M p95 仍 ≤ 120 ms 时采用。
  3. **优化 Lite 版首次启动引导**：当用户安装 **8.8 MB Lite DMG** 且本机未装 rclone 时，在缺失提示页提供一键复制 `brew install rclone`（触发 Toast）与“重新检测”快捷入口。
- **验收标准**：实测记录 `.icns`、`olyvo-desktop`、Full DMG、Lite DMG 前后体积对比；验证 Lite 包在无 rclone 环境下的引导文案与重试流程。

#### Task V4-3B：Preview 内存即时释放与运行时内存可观测性
- **涉及文件**：`apps/desktop/src/views/sheets/preview_sheet.rs`、`apps/desktop/src/infra/diagnostics.rs`（原 `diagnostics.rs`）、`apps/desktop/src/infra/memory_reclaim.rs`。
- **实现要点**：
  1. **Preview 关闭即刻回收**：关闭 `PreviewSheet` 时立即 `drop` 图片本地临时预览文件（或交还 `ThumbnailStore` 管理）及文本/代码编辑器缓冲区，避免预览几个 512 KiB 文本或大图后常驻内存不降。
  2. **运行时内存与缓存水位可观测**：在 `diagnostics.rs` 增加纯数值运行水位（**零路径/零文件名**）：当前进程常驻内存 RSS（macOS `mach_task_basic_info` 或 `getrusage`）、`DirListingCache` 当前目录数与总条目数、`ThumbnailStore` 当前张数与字节数，便于长期回归监控内存泄漏。
- **验收标准**：`diagnostics` 哨兵测试确保新指标零敏感信息泄漏；单测验证 Preview 关闭后内存缓冲状态归零。

---

### Wave 4：核心功能深化与 PreviewSheet 2.0 闭环

#### Task V4-4A：补全 PreviewSheet 2.0 交互层 + 全局任意视图唤起预览
- **背景**：V3-5C 的媒体元信息已落地，但缩放/旋转/切图/Markdown/JSON 渲染被刻意撤回；且 `HomeView` 空间洞察（V3-5B）因拿不到 Shell 实体而无法提供“预览”按钮。
- **涉及文件**：`apps/desktop/src/session/{commands.rs, reducer.rs}`、`apps/desktop/src/shell/sheets.rs`、`apps/desktop/src/views/sheets/preview_sheet.rs`、`apps/desktop/src/views/home/insights.rs`。
- **实现要点**：
  1. **通过 `SessionStore` Command 解耦预览唤起**：新增 `Command::RequestPreview { path: CloudPath, entry: CloudEntry }`（或 `Effect::OpenPreview`），由 `Shell` 统一订阅执行，使 `HomeView` 空间洞察、Recent、CommandSearch、FileList 均可一键唤起 `PreviewSheet`。
  2. **图片交互**：支持 `⌘+` / `⌘-` / `⌘0` 缩放、适应窗口 / 1:1 切换、90° 顺逆时针预览旋转（纯渲染变换，绝不改动云端文件），以及同目录内 `←`/`→` 键切换上一张/下一张可预览文件。
  3. **Markdown 与 JSON 友好预览**：`.md` 支持“结构化阅读 / 源码编辑”切换（纯安全子集解析：标题、列表、代码块、行内代码、链接文本，**严禁加载任何远程图片或外部资源**）；`.json` 支持一键美化只读视图（解析失败则诚实提示并回退原文）。
- **验收标准**：无任何未接线死代码；单测覆盖缩放边界、同目录前后项切换、JSON 容错与 Markdown 零外部资源加载；`HomeView` 大文件 Top 20 行可直接点“预览”。

#### Task V4-4B：FIFO 跨云传输排队与部分失败一键精准重试
- **涉及文件**：`apps/desktop/src/services/transfer/{mod.rs, worker.rs}`、`apps/desktop/src/views/{transfers.rs, transfer_pill.rs}`。
- **实现要点**：
  1. **有界 FIFO 传输队列**：当已有跨云复制在运行、用户又审批确认了第二个复制任务时，新任务进入 `Queued` 状态排队等待（显示“排队中 · 前方 1 个任务”），支持在排队态随时取消（零子进程开销），前一个任务结束后自动拉起下一个。
  2. **失败项精准重试**：在 `TransfersView` 与 `ReceiptSheet` 中，若任务仅部分文件失败，突出展示“仅重试失败的 N 个文件”入口（仍严格走重新审批确认弹窗与 `--ignore-existing`，绝不自动执行）。
- **验收标准**：单测覆盖 2 个任务 FIFO 顺序执行、取消排队中任务不影响运行中任务、失败项重试清单仅包含未确认文件。

---

### Wave 5：界面精致度、动效细节与用户操作体验（UX）

#### Task V4-5A：微动效精修与双主题视觉细节打磨
- **涉及文件**：`apps/desktop/src/theme/{palette.rs, tokens.rs}`、`apps/desktop/src/views/{toast.rs, header.rs, sidebar.rs, file_list/}`。
- **实现要点**：
  1. **Toast 堆叠与平滑退场**：多条 Toast 同时存在时具备平滑位移过渡；支持点击 Toast 上的操作按钮（如复制完成后点击“查看收据”、导出诊断后点击“在 Finder 中显示”）。
  2. **面包屑与视图切换微反馈**：统一选中行/卡片的焦点环（Focus Ring，闭环 `docs/A11Y_AUDIT.md` 人工项）、悬停态过渡（`micro_transition`）与深/浅色主题边框层次，确保高对比度下无模糊感。
  3. **正式品牌图标定稿**（需人类提供或确认最终视觉稿后替换 `assets/icon/icon.svg`）。
- **验收标准**：`Reduce Motion` 开启时全动效坍缩为单帧；实机核验双主题与焦点环清晰度。

#### Task V4-5B：高频操作效率打磨
- **涉及文件**：`apps/desktop/src/shell/shortcuts.rs`、`apps/desktop/src/views/file_list/mod.rs`、`apps/desktop/src/views/inspector.rs`。
- **实现要点**：
  1. **补全高频快捷键**：`⌘I` 开关 Inspector、`⌘⇧C` 复制当前选中项云端路径（附带 Toast 提示）、`⌘⇧N` 保留给未来的新建文件夹（当前不绑定未实现功能，严守“无 coming soon”原则）。
  2. **多选聚合状态栏**：选中 ≥ 2 项时，底部状态栏与 Inspector 展示聚合信息（`已选 N 项 · 文件 X / 文件夹 Y · 已知大小 Z`，含目录或未知大小时诚实注明“含文件夹/未知大小”）。
  3. **完成 V3-4A 面包屑快切弹窗的实机 GUI 验收**，补齐 `CHANGELOG.md` 中的未观察记录。
- **验收标准**：快捷键同步自动反映在 `HelpSheet` 中；多选聚合计算有边界单测（含 `None` 大小不按 0 计算）。

---

### Wave 6：高价值安全新功能与 v1.1+ 审批门禁路线

#### 6A：零破坏性杀手级新功能（可直接开发）

##### Task V4-6A：跨云目录对比视图（Folder Diff — 只读对比 + 一键安全增量复制）
- **核心价值**：解决用户“两个云盘里各有一份项目文件夹，不知道哪边缺了哪些文件、哪些文件大小不一样”的高频痛点，**100% 契合 Olyvo 安全只读对比 + 非覆盖复制的定位**。
- **涉及文件**：
  - `crates/domain/src/diff.rs`（新增纯领域模型：`FolderDiffEntry::{OnlyInLeft, OnlyInRight, SizeMismatch, Identical}`、`FolderDiffSummary`，零 I/O）
  - `apps/desktop/src/views/folder_diff.rs`（新增只读对比视图/弹窗，可在双栏模式下点击工具栏“对比两栏目录”一键进入）
- **实现要点**：
  1. 对比两侧目录的**当前 live listing**（明确标注仅对比当前层级或可选受限递归，且绝不自动写入）。
  2. 分组展示：`仅左侧存在`、`仅右侧存在`、`同名但大小/修改时间不同`、`完全一致（默认折叠）`。
  3. 提供两个安全操作按钮：**“将仅左侧文件复制到右侧”** 与 **“将仅右侧文件复制到左侧”**——点击后**严格走现有 `CopySheet` 预览 → 确认 → `--ignore-existing` → 逐文件收据流程**；对 `SizeMismatch` 项默认跳过并诚实提示“当前版本不覆盖同名文件”。
- **验收标准**：`crates/domain` 单测覆盖同名大小不同、大小写差异、未知大小（`None` 不误判为一致）、空目录对比；桌面端测试验证一键生成的复制计划仅包含单侧独有项且严守不覆盖红线。

#### 6B：需人类新 ADR 审批的写入/范围扩展（⚠️ 未经签字禁止开工）

以下 4 项仍处于人类审批门禁，Agent 在 `docs/DECISIONS.md` 出现对应已批准 ADR 前严禁编码：
1. **ADR 候选 — 交互式新建文件夹**（复用 W4D `rclone mkdir` + 冲突拒绝 + journal 审计）
2. **ADR 候选 — 受控本地上传（Local → Cloud）**（预览 → 确认 → `--ignore-existing` → 收据）
3. **ADR 候选 — 跨云复制“保留两者（Keep Both）”自动重命名冲突策略**
4. **ADR 候选 — U6 拖拽（DnD）实机 Spike 与本地磁盘浏览位置**

---

## 4. V4 量化验收总表（Acceptance Scorecard）

| 指标项 | V3 基线（`e079c44`） | V4 目标值 | 验收方式 |
| --- | --- | --- | --- |
| `apps/desktop/src/` 根级条目数 | 36 | **≤ 10**（清晰分层） | `ls -1 apps/desktop/src/ \| wc -l` |
| 桌面端单文件最大实现行数 | 2,302（`command_search.rs`） | **≤ 1,200**（不含纯测试文件） | `find ... \| wc -l` |
| 全仓 `civil_from_days` 重复份数 | 7 份 | **1 份** | `grep -rn "fn civil_from_days"` |
| `olyvo.icns` 体积 | 1.1 MB | **≤ 350 KB** | `du -sh .../olyvo.icns` |
| 运行时内存可观测性 | 无 RSS / 缓存水位 | `diagnostics` 输出纯数值 RSS + 缓存水位（零路径） | 哨兵单测 + 实机导出 |
| Preview 2.0 & Folder Diff | Preview 交互撤回 / 无 Diff | Preview 缩放切图/MD/JSON 全闭环；Folder Diff 上线 | 单测 + 实机 GUI 观察 |
| 安全与无障碍门禁 | 919+ tests / scaffold PASS | 全绿（含 `--features keychain-oauth`） | 5 条门禁命令 |
