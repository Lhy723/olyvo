# Olyvo Agent 后续开发指导手册（V6 — 体验跃升、智能视图与发布前打磨篇）

> **适用对象**：Claude Code、Codex、Cursor、omp/Oh My Pi 及任何自主编码 Agent。  
> **生效基线**：`main` 分支 `db46ff9`（2026-11-27），工作区 **1,019 passed / 3 ignored**（默认桌面 **407 passed**，`--features keychain-oauth` **424 passed**），全桌面非测试实现文件 **100% ≤ 1,200 行**（最大 `shell/mod.rs` 1,198 行）。  
> **演进定位**：V1–V5 已建立极其干净的分层架构、超千项自动化测试与完整的只读/安全复制工作台能力。本手册（V6）聚焦 **Release 产物复测与后台失焦内存自动回收、核心功能深化（可选定时增量索引 / FIFO 排队置顶 / CLI `folder-diff`）、视觉层级与命中高亮、高频标签 UX（`⇧⌘T` 恢复标签 / 列宽记忆）、零破坏性高价值新功能（智能视图 Saved Searches + 按需云端哈希快查），以及 V3–V6 实机验收总清零**。

---

## 1. 当前基线快照（`db46ff9`）与 V6 关键抓手

| 维度 | V5 收官现状（`db46ff9`） | V6 核心突破点 |
| --- | --- | --- |
| **工程与测试质量** | 1,019 tests 全绿、桌面根级 10 项、全部非测试实现文件 ≤ 1,200 行、`motion.rs` 零死代码 | 维持 ≤ 1,200 行红线与 `docs/TESTING.md` 纪律，防止新功能引起任何文件重新膨胀 |
| **打包体积与内存** | V4 实测 `olyvo-desktop` **18.4 MB** / Lite DMG **8.5 MB** / Full DMG **42 MB**，但 V5 新增 3.7k 行代码后尚未重跑 Release 打包与 1M 基准；无窗口失焦后的自动轻度内存回收 | 重建并校验 V5/V6 Release 产物与 1M p95；为失焦空闲态增加自动轻度回收；优化 512 KiB 文本预览分块渲染内存 |
| **核心功能深化** | 索引需手动触发；FIFO 队列不可调序；CLI 尚无 `folder-diff` 子命令 | 增加**可选定时增量索引**（默认关闭）、**FIFO 排队任务一键置顶**、**`olyvo-cli folder-diff`** 复用 `domain::diff` + `domain::export` |
| **界面与动效** | 组件已统一收口，但 `⌘K` 搜索命中词无高亮、Home 配额无高占用预警色、无统一底部状态栏槽位 | 落地 `⌘K` 关键词安全高亮、统一底部状态栏、配额 85%/95% 预警色与视图/图表切换微动效 |
| **用户操作体验** | 已有 `⌘1..⌘9`、内存搜索历史与 `⌘F` 查找，但误关标签无法撤销、List 列宽不可调、快捷键页不可搜 | 增加 **`⇧⌘T` 恢复刚关闭的标签页**、标签右键菜单（复制/关闭其他）、**List 列宽拖动与 `0600` 持久化**、`⌘/` 快捷键搜索 |
| **高价值只读新功能** | 复杂多维搜索每次都要重选芯片；Folder Diff 遇到同名异元数据无法一键确认内容是否真不同 | 落地 **智能视图（Saved Searches，显式保存）** 与 **按需单文件云端哈希快查（File Fingerprint）** |

---

## 2. 不可违背的红线（V6 延续）

1. **零破坏性安全红线**：严禁 `rclone sync`/`delete`/`purge`/跨 remote `move`/静默覆盖/RC server/触碰用户 `rclone.conf`/裸 stderr 与凭据泄漏。
2. **隐私与显式同意红线**：
   - 普通搜索历史继续**纯内存驻留、零落盘**；
   - “智能视图（Saved Searches）”仅在用户**显式点击“保存为智能视图”**后写入 `0600` `saved_searches.json`，且允许一键删除与清空；
   - “定时增量索引”**默认关闭**，仅针对用户已手动开启索引的账号生效，严禁静默扫描未开启索引的账号。
3. **文件体量与依赖纪律**：不得让任何桌面非测试实现文件重新超过 **1,200 行**；未经人类批准严禁新增 Cargo 直接依赖；纯图标按钮必须带中文 `accessibility_label`；可能触发同实体刷新的回调走 `cx.defer`；GPUI 测试模块禁止 `use super::*;`。
4. **每次提交必过 5 条门禁**（Python 3.11+）：
   ```bash
   python3 scripts/check_scaffold.py
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   cargo test -p olyvo-desktop --features keychain-oauth
   ```

---

## 3. 分波次可执行任务蓝图（Wave 1 → Wave 6）

### Wave 1：打包体积复测与运行时内存再优化

#### Task V6-1A：Release 体积回归防线与依赖/编译审计
- **涉及文件**：`scripts/package_macos.sh`、`docs/DEVELOPMENT.md`。
- **实现要点**：
  1. 在 `scripts/package_macos.sh` 打包完成后输出清晰体积摘要（`olyvo-desktop`、`.app`、`.dmg`、`.icns` 精确字节与 MB），并在 `olyvo-desktop` 超过 **22 MB** 或 `.icns` 超过 **400 KB** 时打印醒目回归警告（不中断构建，作为可观测防线）。
  2. 审计 `apps/desktop/Cargo.toml` 及工作区各 crate 的默认 feature，确认无冗余启用特性；重跑 Full & Lite 打包与 Release 1M `benchmark_1m`，将最新实测数字记录到 `CHANGELOG.md`。
- **验收标准**：`package_macos.sh` 实测产出最新 Full/Lite `.dmg` 并记录精确字节数；1M 最慢中文 p95 仍 ≤ 120 ms。

#### Task V6-1B：后台失焦自动轻度内存回收与长文本预览分块渲染
- **涉及文件**：`apps/desktop/src/infra/memory_reclaim.rs`、`apps/desktop/src/infra/listing_cache.rs`、`apps/desktop/src/views/sheets/preview_sheet/text_view.rs`。
- **实现要点**：
  1. **窗口失焦空闲回收**：当主窗口持续失焦超过 5 分钟且无活跃传输/扫描时，自动执行一次轻度回收（清理已过 TTL 的 `DirListingCache` 条目、清理 `ThumbnailStore` 失败记录、在空闲只读 `Catalog` 上执行 `PRAGMA shrink_memory`），绝不干扰后台任务或重置用户当前页面状态。
  2. **长文本预览虚拟化/按行渲染**：将 `PreviewSheet` 只读文本/代码预览改为基于 `uniform_list` 的按行虚拟化渲染（复用已有 `find.rs` 命中行高亮与 Word Wrap），避免 512 KiB 长文件一次性构建数千个 GPUI 文本节点导致的内存与布局峰值。
- **验收标准**：单测覆盖“有活跃传输时跳过空闲回收”、“过 TTL 目录被回收而当前目录保留”、“长文本行切片与 `⌘F` 匹配行定位”；`ui_path` 性能无退化。

---

### Wave 2：核心功能深化（定时增量索引、队列调优与 CLI 扩展）

#### Task V6-2A：可选定时增量索引（默认关闭、空闲触发）
- **涉及文件**：`apps/desktop/src/infra/settings.rs`、`apps/desktop/src/services/catalog/`、`apps/desktop/src/views/settings_page/indexing.rs`、`apps/desktop/src/store/`。
- **实现要点**：
  1. 在 `settings.rs` 新增持久化选项 `AutoIndexRefreshInterval`：`Off`（**唯一默认值**）/ `Every6Hours` / `Every12Hours` / `Every24Hours`（`0600` 持久化）。
  2. 仅当 **全局索引开启 + 定时选项非 `Off` + 无活跃传输 + 无正在进行的扫描** 时，检查已启用索引且 `last_scan_finished_at` 超过间隔的账号，按顺序逐个温和发起后台刷新；关闭开关或退出应用时立即取消。
  3. 在设置页“本地索引与隐私”诚实说明触发条件，不轮询空转（使用单次下一次到期时间计算）。
- **验收标准**：单测覆盖默认 `Off` 零自动触发、活跃传输中推迟触发、仅扫描已 opt-in 且过期账号、关闭开关立即取消。

#### Task V6-2B：FIFO 传输队列置顶优先与 `olyvo-cli folder-diff`
- **涉及文件**：`apps/desktop/src/services/transfer/mod.rs`、`apps/desktop/src/views/transfers.rs`、`apps/cli/src/main.rs`、`apps/cli/tests/cli.rs`。
- **实现要点**：
  1. **FIFO 排队任务一键置顶**：在 `TransfersView` 对处于 `Queued` 状态且排在第 2 位及之后的任务提供“优先执行”按钮（带 `accessibility_label`），将其移至等待队列队首（不中断当前正在运行的任务，纯内存队列操作）。
  2. **新增只读 `olyvo-cli folder-diff <left> <right> [--format text|csv|markdown]`**：复用 `olyvo_rclone` 只读列举 + `olyvo_domain::diff::compare_directories` + `olyvo_domain::export` 渲染器，支持命令行一键对比两个云端目录并输出文本/CSV/Markdown（严格只读、零凭据/stderr 输出）。
- **验收标准**：桌面单测覆盖排队 3 个任务将第 3 个置顶后按 `1 → 3 → 2` 执行；CLI 集成测试覆盖 `folder-diff` 文本/CSV/Markdown 输出与非法路径退出码。

---

### Wave 3：软件界面视觉层级与动效精修

#### Task V6-3A：统一底部状态栏、`⌘K` 关键词高亮与配额预警色
- **涉及文件**：`apps/desktop/src/views/status_bar.rs`（新增，≤ 350 行）、`apps/desktop/src/views/command_search/results.rs`、`apps/desktop/src/views/home/overview.rs`、`apps/desktop/src/shell/mod.rs`。
- **实现要点**：
  1. **统一底部状态栏（Status Bar）**：在主工作区底部收敛 28 px 轻量状态条：左侧显示当前目录总数 / 筛选命中数 / 多选聚合摘要；右侧显示当前账号索引状态徽标、限速状态（如有）与舒适/紧凑行高一键切换按钮。
  2. **`⌘K` 搜索命中关键词高亮**：对文件名命中片段按安全 UTF-8 字符边界切分并以主题强调色高亮（支持中英文混合、大小写不敏感、永不因字节切片 panic）。
  3. **`HomeView` 配额高占用预警色**：当 `rclone about` 返回真实 `used / total` 时，配额进度条按 `<85%` 主色、`85%–95%` 琥珀警告色、`≥95%` 危险红色呈现；无配额数据时诚实置灰不画假进度条。
- **验收标准**：纯函数单测覆盖中文/Emoji/大小写混合的关键词高亮切分零 panic、配额阈值配色边界；所有新按钮通过无障碍门禁。

#### Task V6-3B：视图与图表切换微动效精修
- **涉及文件**：`apps/desktop/src/motion.rs`、`apps/desktop/src/views/file_list/mod.rs`、`apps/desktop/src/views/home/charts.rs`、`apps/desktop/src/views/command_search/mod.rs`。
- **实现要点**：
  1. 为 `BrowseViewMode` 切换、Filter Chips 切换、Home 图表维度切换（已用空间 / 索引文件数 / 连通状态）以及 `⌘K` 结果列表刷新补齐轻量 `micro_transition`（135 ms，`arc_ease_out`）。
  2. 确保 `Reduce Motion` 开启时 100% 单帧完成，且不触发额外重绘循环。
- **验收标准**：`motion.rs` 零死代码、`clippy -D warnings` 全绿。

---

### Wave 4：高频用户操作体验（UX）细节打磨

#### Task V6-4A：标签页闭环体验（`⇧⌘T` 恢复关闭标签 + 右键菜单）
- **涉及文件**：`apps/desktop/src/session/{mod.rs, types.rs, commands.rs, reducer.rs, tests.rs}`、`apps/desktop/src/shell/{tab_bar.rs, shortcuts.rs}`、`apps/desktop/src/views/sheets/help_sheet.rs`。
- **实现要点**：
  1. **恢复刚关闭的标签页（`⇧⌘T`）**：在 `SessionState` 维护纯内存 `closed_tabs: VecDeque<TabSnapshot>`（上限 8，不落盘），关闭标签时压栈，按 `⇧⌘T` 立即恢复原路由与目录（受 `MAX_TABS = 8` 约束）。
  2. **标签页右键菜单**：支持“复制此标签页”、“关闭此标签页”、“关闭其他标签页”、“关闭右侧标签页”。
  3. 同步更新 `HelpSheet` 快捷键清单。
- **验收标准**：`session/tests.rs` 覆盖 `⇧⌘T` LIFO 恢复、达 `MAX_TABS` 保护、“关闭其他/右侧标签”边界与至少保留 1 个标签不变量。

#### Task V6-4B：List 视图列宽拖动记忆与 `⌘/` 快捷键搜索
- **涉及文件**：`apps/desktop/src/infra/settings.rs`、`apps/desktop/src/views/file_list/list_view.rs`、`apps/desktop/src/views/sheets/help_sheet.rs`。
- **实现要点**：
  1. **List 视图列宽拖动与持久化**：允许拖动“大小 / 修改时间”列分隔线调整宽度（设置安全最小/最大像素夹紧，双击分隔线复位默认值），持久化至 `0600` `settings.txt`。
  2. **快捷键帮助页即时过滤**：在 `HelpSheet`（`⌘/`）顶部增加轻量搜索框，支持按中文功能名或按键（如 `搜索`、`标签`、`⌘K`）即时过滤快捷键条目。
- **验收标准**：单测覆盖列宽夹紧与 `0600` 持久化、快捷键过滤中英文匹配。

---

### Wave 5：零破坏性高价值新功能

#### Task V6-5A：智能视图 / 已保存搜索筛选器（Saved Searches）
- **核心价值**：用户可把高频跨云多维搜索（如“近 7 天 PDF”、“>100MB 视频”、“某工作云盘代码”）固化到侧边栏一键直达，进一步放大“Search-First”核心定位。
- **涉及文件**：新增 `apps/desktop/src/infra/saved_searches.rs`（≤ 350 行）、`apps/desktop/src/views/sidebar.rs`、`apps/desktop/src/views/command_search/`、`apps/desktop/src/infra/diagnostics.rs`。
- **实现要点**：
  1. 仅在用户于 `⌘K` 搜索浮层**显式点击“保存为智能视图”**时，将 `(id, title, query_string)` 原子写入 `0600` `saved_searches.json`（上限 12 项，损坏降级为空列表）。
  2. 侧边栏新增可折叠的“智能视图”分区，点击即打开 `⌘K` 并带入已保存的筛选条件执行实时本地索引检索；每项提供带 `accessibility_label` 的删除按钮。
  3. **隐私守护**：`diagnostics.rs` 哨兵测试新增断言，确保已保存搜索标题与查询词**绝不泄漏**进诊断导出。
- **验收标准**：单测覆盖 `0600` 原子持久化、去重与 12 项上限、损坏容错与诊断哨兵零泄漏。

#### Task V6-5B：按需单文件云端哈希快查（File Fingerprint Inspector）
- **核心价值**：当用户在 `FolderDiff` 或双栏浏览中看到两个云盘存在同名同大小（或元数据不同）的文件时，可一键只读核对云端真实校验和，彻底消除“这两个文件到底一不一样”的焦虑。
- **涉及文件**：`crates/rclone-adapter/src/lib.rs`、`apps/desktop/src/views/inspector.rs`、`apps/desktop/src/views/sheets/preview_sheet/mod.rs`。
- **实现要点**：
  1. 在 `rclone-adapter` 新增只读有界命令 `probe_file_hashes(path, timeout)`：调用 `rclone lsjson --hash --stat <remote:path>`（带 `--config=`、15 s 超时、可取消、null stdin、绝不暴露裸 stderr），解析提供商返回的校验和映射（`SHA-256` / `MD5` / `QuickXorHash` 等）。
  2. 在 `Inspector` 与 `PreviewSheet` 信息区提供按需按钮“核对云端哈希”（绝不自动批量请求，避免消耗 API 配额），返回后以等宽字体展示哈希值并提供一键复制按钮（触发 Toast）；若后端不支持哈希则诚实显示“该云盘未提供校验和”。
- **验收标准**：adapter 单测覆盖多算法 JSON 解析、无哈希返回空表、超时取消与裸 stderr 零泄漏。

---

### Wave 6：V3–V6 一站式实机验收剧本 & 审批门禁

#### Task V6-6A：15 分钟一站式实机 GUI 验收与 RSS 采样（清零 V3–V6 累计验收债）
在真实 macOS 桌面环境与真实云盘账号下按以下顺序一次走完并回填 `CHANGELOG.md`：
1. **启动与打包（2 分钟）**：从 Finder 双击最新 Full `Olyvo.app` 启动，核对 `diagnostics` 中 `来源: 内置` + 记录 **阶段 1 冷启动 RSS**。
2. **浏览、列宽、面包屑与筛选（3 分钟）**：进入 10k 级目录记录 **阶段 2 RSS** → 拖动 List 列宽并复位 → 点击面包屑 chevron 切换缓存兄弟目录 → 试用 Filter Chips → 切 Miller 拖动列宽 → 测试 `⌘1..⌘9`、`⌘W` + `⇧⌘T` 恢复标签。
3. **预览、查找与哈希（3 分钟）**：从 `HomeView` 空间洞察点击“图片”钻取 `⌘K`（观察关键词高亮）→ 连续预览 5 张图片（缩放/旋转/同目录 `←`/`→`）记录 **阶段 3 RSS** → 打开文本/MD/JSON 试 `⌘F` 页内查找与换行 → 在 Inspector 点一次“核对云端哈希” → 关闭 Preview 记录 **阶段 4 RSS**。
4. **传输、限速、Folder Diff 与导出（4 分钟）**：设置 `2 MB/s` 限速 → 双栏打开 Folder Diff（试用筛选与递归取消）→ 一键发送单侧复制 + 再发第 2 个复制验证 FIFO 排队与置顶 → 观察限速速率与完成 Toast“查看收据” → 导出一次 CSV/Markdown 清单并点“在 Finder 中显示”。
5. **常驻回收与 VoiceOver（3 分钟）**：红叉关窗等待常驻回收记录 **阶段 5 RSS** → Dock reopen 恢复 → 开启 macOS VoiceOver 快速扫过侧栏、状态栏与 `⌘K` 确认无无名按钮。

#### Wave 6B：仍待人类新 ADR 审批的写入/范围扩展（⚠️ 未经签字禁止开工）
1. **交互式新建文件夹**（复用 W4D `rclone mkdir` + 冲突拒绝 + journal 审计）
2. **受控本地文件上传（Local → Cloud）**（预览 → 确认 → `--ignore-existing` → 收据）
3. **跨云复制“保留两者（Keep Both）”自动重命名冲突策略**
4. **U6 拖拽（DnD）实机 Spike 与本地磁盘浏览位置**
5. **正式品牌名、正式应用图标视觉稿、公开主页与隐私政策**

---

## 4. V6 量化验收总表

| 指标项 | V5 基线（`db46ff9`） | V6 目标值 | 验收方式 |
| --- | --- | --- | --- |
| 桌面端单文件最大实现行数 | 1,198（`shell/mod.rs`） | **维持 ≤ 1,200** | `find apps/desktop/src ... \| wc -l` |
| `olyvo-desktop` / Full / Lite DMG | 18.4 MB / 42 MB / 8.5 MB（V4 测） | 重建复测无异常膨胀（≤ 22 MB） | `scripts/package_macos.sh` |
| 5 阶段真机 RSS 曲线 | 未采集 | 完整记录 5 阶段实测 MB + 失焦回收验证 | `diagnostics` `[运行水位]` |
| 核心与生产力新功能 | 无定时刷新/无智能视图/无哈希快查/无 CLI Diff | 全部落地 + 哨兵零泄漏 + 隐私默认关闭 | 全量单测 + CLI 集成测试 |
| V3–V6 实机 GUI 验收债 | 12 项待观察 | 走完 15 分钟一站式真机剧本并更新 `CHANGELOG.md` | 真实 macOS + 真实云盘观察 |
| 质量门禁 | 1,019 passed / scaffold PASS | 5 条门禁 100% 绿灯 | `check_scaffold` + fmt + clippy + tests |
