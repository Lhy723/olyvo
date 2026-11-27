# Olyvo Agent 后续开发指导手册（V8 — 深度审查修复、复用收口与体验精雕篇）

> **适用对象**：Claude Code、Codex、Cursor、omp/Oh My Pi 及任何自主编码 Agent。  
> **生效基线**：`main` 分支 `cd677d7`（2026-11-27），工作区 **1,102 passed / 3 ignored**（默认桌面 **476 passed**，`--features keychain-oauth` **493 passed**），全桌面非测试实现文件 **100% ≤ 1,200 行**（最大 `preview_sheet/mod.rs` 1,190 行）。  
> **演进定位**：本手册（V8）首先**精准修复 V7 深度源码审查中发现的 5 处真实实现瑕疵与重复代码**，随后推进 **存储缓存可控化、传输历史搜索与收据导出、CLI 只读能力补齐、双栏任意两文件并排对比（Side-by-Side File Compare）与视觉动效最终精雕**。

---

## 1. V7 深度代码审查发现的 5 处待修瑕疵（Wave 1 优先清零）

在 V7 逐文件源码审计中，发现以下 5 处不影响单测绿灯、但影响代码整洁度或真实体验的具体问题，V8 必须第一时间修复：

| 编号 | 位置 | 实测问题 |
| --- | --- | --- |
| **F1** | `apps/desktop/src/infra/workspaces.rs` | `Workspace` 保存了 `pane_layout: PaneLayout::TwoPane`，但 `TabSnapshot` 仅保存单栏 `browse_path`，**双栏工作区预设切换回来会丢失右栏目录路径** |
| **F2** | `apps/desktop/src/views/sheets/go_to_path_sheet.rs` | 顶部挂了全文件 `#![allow(dead_code)]`；候选补全行仅支持鼠标点击，**不支持 `Tab` / `↑` / `↓` 键盘选择补全**，违背键盘优先定位 |
| **F3** | `apps/desktop/src/views/components/copyable_path.rs` | `CopyablePathRow` / `copyable_path_row` 全仓零调用（靠 `#![allow(dead_code)]` 隐藏），且其工厂函数在 `render` 中调用会每帧 `cx.new` 导致 800 ms 打钩状态丢失 |
| **F4** | `apps/desktop/src/infra/{workspaces,saved_searches,pinned,diagnostics,list_export}.rs` | 5 个模块各自重复手写了几乎一致的 `create_new(true)` + `0o600` + `ensure_private_file_mode` + `sync_all` + `rename` 原子写逻辑 |
| **F5** | `apps/desktop/src/models/command_actions.rs` & `services/catalog/` | `command_actions.rs` 存在拼音别名笔误（`qhssjjg` 应含 `qhssjchg`、`OpenAddCloud` 缺 `dktjyp`/`tjyp`、`ExportDiagnostics` 含过宽单字母 `z`）；需确认 `CatalogService` 的 `VACUUM` 维护操作与只读查询线程通过 `lifecycle` 锁互斥防 `SQLITE_BUSY` |

---

## 2. 不可违背的红线（V8 延续）

1. **零破坏性安全红线**：严禁 `rclone sync`/`delete`/`purge`/跨 remote `move`/静默覆盖/RC server/触碰用户 `rclone.conf`/裸 stderr 与凭据泄漏。
2. **隐私与显式同意红线**：普通搜索历史、已关闭标签栈继续**纯内存零落盘**；所有持久化配置与预设均走统一的 `0600` 原子写入助手且**绝不泄漏**进 `diagnostics` 导出。
3. **体量、依赖与无障碍红线**：全桌面非测试实现文件继续保持 **≤ 1,200 行**；严禁新增未经人类批准的 Cargo 直接依赖；禁止在新建文件顶部挂全文件 `#![allow(dead_code)]` 掩盖死代码；纯图标按钮必带中文 `accessibility_label`；可能触发同实体刷新的回调走 `cx.defer`；GPUI 测试模块禁止 `use super::*;`；动效严格遵循 `Reduce Motion` 单帧坍缩。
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

### Wave 1（P0）：清零 V7 深度审查发现的 5 处实现瑕疵

#### Task V8-1A：统一 `infra/private_fs.rs` 私有原子写入并清理死代码（修复 F3、F4、F5）
- **涉及文件**：新增 `apps/desktop/src/infra/private_fs.rs`，修改 `apps/desktop/src/infra/{mod.rs, workspaces.rs, saved_searches.rs, pinned.rs, diagnostics.rs, list_export.rs}`、`apps/desktop/src/views/components/{mod.rs, copyable_path.rs}`、`apps/desktop/src/models/command_actions.rs`、`apps/desktop/src/services/catalog/`。
- **实现要点**：
  1. 在 `infra/private_fs.rs` 沉淀两个唯一私有文件落盘助手：`write_private_atomic(path, bytes)`（`0700` 父目录 + 唯一临时文件 `0600` + `sync_all` + 原子 `rename` + 失败清理）与 `write_private_new(path, bytes)`（`create_new` 防覆盖 + `0600` + `sync_all`），统一替换上述 5 个模块中的重复实现。
  2. 在 `views/components/copyable_path.rs` 中移除 `#![allow(dead_code)]` 与零调用的 `CopyablePathRow` / `copyable_path_row`，仅保留并精简真正被 `inspector.rs` 和 `fingerprint.rs` 复用的 `COPY_CONFIRM_MS`、`CopyConfirmation`、`CopyFeedbackState`。
  3. 修正 `models/command_actions.rs` 拼音首字母别名（补 `qhssjchg`、`dktjyp`/`tjyp`，移除单字母 `z` 并补回归断言“单字母 `z` 不应误匹配诊断”）。
  4. 核查并确保 `CatalogService` 执行 `prune_removed_accounts` / `compact_database` 时持有 `lifecycle` 互斥锁，杜绝并发只读查询触发 `SQLITE_BUSY`。
- **验收标准**：`infra/` 中私有 `0600` 原子写入仅剩 `private_fs.rs` 一处实现；`copyable_path.rs` 零 `allow(dead_code)`；全量测试与 `clippy -D warnings` 全绿。

#### Task V8-1B：完善双栏工作区预设恢复与 `GoToPathSheet` 键盘补全（修复 F1、F2）
- **涉及文件**：`apps/desktop/src/infra/{settings.rs, workspaces.rs, workspaces_tests.rs}`、`apps/desktop/src/session/`、`apps/desktop/src/views/sheets/{go_to_path_sheet.rs, go_to_path_sheet_tests.rs}`。
- **实现要点**：
  1. **双栏工作区完整保存**：在 `TabSnapshot`（或 `Workspace` 的 tab 序列化结构）中增加可选字段 `secondary_browse_path: Option<String>`（向后兼容不含该字段的旧 `workspaces.json` 与 `window.txt`），双栏模式保存时同步记录左右两栏路径，恢复预设时完整还原双栏两侧目录。
  2. **`GoToPathSheet` 键盘优先闭环**：移除顶部 `#![allow(dead_code)]`；支持 `↑`/`↓` 移动候选高亮、`Tab` 将选中候选填入输入框并继续补全、`Enter` 校验跳转；候选路径构造改用 `CloudPath::join` 替代字符串拼接。
- **验收标准**：新增单测覆盖双栏工作区左右路径 round-trip 与旧 JSON 向后兼容、`GoToPathSheet` `↑`/`↓`/`Tab` 键盘补全循环与 `CloudPath::join` 安全过滤。

---

### Wave 2：打包体积复测与内存/缓存用户可控化

#### Task V8-2A：缩略图缓存可视化管理与三档磁盘预算配置
- **涉及文件**：`apps/desktop/src/infra/settings.rs`、`apps/desktop/src/services/thumbnail_service.rs`、`apps/desktop/src/views/settings_page/storage_diag.rs`。
- **实现要点**：
  1. 在 `settings.rs` 新增 `ThumbnailCacheBudget`：`Small32MiB` / `Default64MiB`（默认）/ `Large128MiB`（`0600` 持久化），接入 `ThumbnailStore` 动态上限并在缩小时立即执行 LRU 淘汰。
  2. 在设置页“存储配置与诊断”展示缩略图缓存实时状态（当前张数 + 实际字节数 / 预算上限）并提供“清空缩略图缓存”一键按钮（弹出确认 Toast）。
- **验收标准**：单测覆盖预算从 64 MiB 下调至 32 MiB 立即淘汰最旧项、一键清空后目录为空且 `0700` 权限不变。

#### Task V8-2B：Release 产物与 1M 性能复测基线更新
- **涉及文件**：`CHANGELOG.md`、`docs/TASKS.md`。
- **实现要点**：在 Wave 1–2 完成后重跑 Full & Lite `scripts/package_macos.sh` 与 Release `benchmark_1m`，验证 `olyvo-desktop` 保持 **≤ 20 MB**（远低于 22 MB 警戒线）、Lite DMG **≤ 9.5 MB**、1M 最慢中文 p95 **≤ 120 ms**。

---

### Wave 3：核心功能深化（传输历史检索/收据导出 + CLI 完整只读矩阵）

#### Task V8-3A：`TransfersView` 历史搜索过滤与收据安全导出
- **涉及文件**：`apps/desktop/src/views/transfers.rs`、`apps/desktop/src/views/sheets/receipt_sheet.rs`、`crates/domain/src/export.rs`。
- **实现要点**：
  1. 在 `TransfersView` 顶部筛选栏旁增加关键字过滤框（按来源/目标目录、状态或失败原因即时过滤统一时间线，零 I/O）。
  2. 在 `ReceiptSheet` 底部增加“导出收据（CSV / Markdown）”按钮，复用 `domain::export` 防公式注入转义与 `infra/private_fs::write_private_new`，输出每条文件的相对路径、结果状态（`已校验` / `已跳过` / `失败`）与原因（零凭据、零本机绝对路径），成功后弹带“在 Finder 中显示”的 Toast。
- **验收标准**：单测覆盖时间线关键字过滤、收据 CSV/Markdown 防公式注入与零凭据泄漏。

#### Task V8-3B：补齐只读 CLI 的 `olyvo-cli hash` 与 `olyvo-cli about`
- **涉及文件**：`apps/cli/src/main.rs`、`apps/cli/tests/cli.rs`。
- **实现要点**：
  1. 新增 `olyvo-cli hash <remote:path>`：复用 `rclone-adapter::probe_file_hashes`（15 s 超时、只读、零裸 stderr），输出提供商返回的多算法校验和；不支持时以清晰中文提示退出。
  2. 新增 `olyvo-cli about <remote>`：复用 `rclone-adapter::probe_storage_about`，输出已用/总容量/剩余空间及使用率；不支持时诚实提示。
- **验收标准**：`apps/cli/tests/cli.rs` 新增集成测试覆盖正常输出、不支持提示、非法路径退出码与零凭据/stderr 泄漏。

---

### Wave 4：界面视觉与动效精雕

#### Task V8-4A：`HomeView` 快速继续条与空状态视觉层次升级
- **涉及文件**：`apps/desktop/src/views/home/{mod.rs, overview.rs}`、`apps/desktop/src/views/components/empty_state.rs`。
- **实现要点**：
  1. 在 `HomeView` 顶部（仅当用户已保存至少 1 个工作区预设或智能视图时渲染，零数据时完全折叠不占空间）展示紧凑的“快速继续”胶囊条，一键切换常用工作区或打开智能视图。
  2. 统一优化无账号、无索引、无搜索结果、无差异项的 `empty_state` 视觉层次（柔和图标底圆 + 清晰主副文案 + 最多 1 个主行动按钮），保持深浅双主题 WCAG AA 对比度。
- **验收标准**：所有按钮通过 `check_scaffold.py` 无障碍命名门禁；零硬编码 hex。

#### Task V8-4B：精细状态过渡动效（全量响应 `Reduce Motion`）
- **涉及文件**：`apps/desktop/src/motion.rs`、`apps/desktop/src/views/{folder_diff.rs, home/overview.rs, sheets/go_to_path_sheet.rs}`。
- **实现要点**：
  1. 为 `FolderDiff` 哈希比对状态切换（检测中 → 内容一致/已变化徽标）、`GoToPathSheet` 候选高亮切换与 `HomeView` 配额进度条更新补齐 `micro_transition`（135 ms，`arc_ease_out`）。
  2. 严守 `Reduce Motion` 单帧坍缩，保持 `motion.rs` 零 `allow(dead_code)`。

---

### Wave 5：高频操作体验与零破坏性杀手级新功能

#### Task V8-5A：多选批量路径复制、仅导出所选项与快捷排序
- **涉及文件**：`apps/desktop/src/views/file_list/mod.rs`、`apps/desktop/src/views/header/controls.rs`、`apps/desktop/src/shell/shortcuts.rs`、`apps/desktop/src/views/sheets/help_sheet.rs`。
- **实现要点**：
  1. 在 Browse 多选（≥ 2 项）右键菜单新增“复制所选全部云端路径（每行一条）”与“导出所选项清单（CSV / Markdown）”（复用 `domain::export`）。
  2. 在 Browse 工具栏增加清晰的排序方向指示器与快捷键（`⌘⌥1` 按名称、`⌘⌥2` 按大小、`⌘⌥3` 按修改时间，重复按切换升降序），同步更新 `HelpSheet`。
- **验收标准**：单测覆盖多选路径拼接顺序、仅导出所选子集与排序快捷键循环切换。

#### Task V8-5B：双栏任意两文件并排对比（Side-by-Side File Compare，只读）
- **核心价值**：当用户在双栏模式左右两栏各选中 1 个文件（**即使文件名不同**，例如 `report_v1.pdf` 与 `report_final.pdf`），可一键打开并排对比卡，秒看双方元数据、媒体信息与云端真实哈希，彻底解决“改名后的文件到底是不是同一份”的痛点！
- **涉及文件**：新增 `apps/desktop/src/views/sheets/file_compare_sheet.rs`（≤ 400 行），接入 `apps/desktop/src/views/header/controls.rs` 与 `apps/desktop/src/shell/sheets.rs`。
- **实现要点**：
  1. 仅当双栏模式且左右两栏各自精确选中 1 个**文件**（非文件夹）时，工具栏激活“对比所选两文件”按钮。
  2. 并排展示左右文件的：文件名、所属云盘与相对路径、精确字节大小（标出差值）、修改时间、按需读取的媒体元信息（复用 `media_meta`）以及一键并行触发的云端哈希比对（复用 `compare_hash_maps` + `probe_file_hashes`）。
  3. 严格只读，零写入、零覆盖，`Esc` 关闭后焦点归还活跃 Pane。
- **验收标准**：纯逻辑单测覆盖字节差值格式化（含 `None` 未知大小）、仅双栏单文件激活门禁、并行哈希比对状态流转。

---

### Wave 6：实机 GUI 验收总清零 & 写入能力审批门禁

#### Task V8-6A：强制真机 GUI 联调与 5 阶段 RSS 基线归档（强烈建议 V8 完成后立即执行）
- 已连续迭代至 **1,102 项自动化测试**，请务必在真实 macOS 桌面与真实云盘账号下走完 **V6-6A + V7-6A + V8 新增项** 的 20 分钟实机验收剧本，将实测 5 阶段 RSS、`[启动耗时]`、真实云盘哈希比对、双栏工作区恢复、VoiceOver 听觉检查结果正式归档至 `CHANGELOG.md`。

#### Wave 6B：仍待人类新 ADR 审批的写入/范围扩展（⚠️ 未经签字禁止开工）
1. **交互式新建文件夹**（复用 W4D `rclone mkdir` + 冲突拒绝 + journal 审计）
2. **受控本地文件上传（Local → Cloud）**（预览 → 确认 → `--ignore-existing` → 收据）
3. **跨云复制“保留两者（Keep Both）”自动重命名冲突策略**
4. **U6 拖拽（DnD）实机 Spike 与本地磁盘浏览位置**
5. **正式品牌名、正式应用图标视觉稿、公开主页与隐私政策**

---

## 4. V8 量化验收总表

| 指标项 | V7 基线（`cd677d7`） | V8 目标值 | 验收方式 |
| --- | --- | --- | --- |
| V7 审查 5 处瑕疵（F1–F5） | 5 项待修 | **5/5 全部清零**（零死代码 `CopyablePathRow`、双栏工作区保存右栏、`GoToPath` 支持 `Tab`/方向键、唯一 `private_fs.rs`） | 代码审查 + 单测 |
| 桌面端单文件最大实现行数 | 1,190（`preview_sheet/mod.rs`） | **维持 ≤ 1,200** | `find apps/desktop/src ... \| wc -l` |
| `olyvo-desktop` / Lite DMG / 1M p95 | 18.62 MB / 8.98 MB / 71.33 ms（V6 测） | 重测保持 **≤ 20 MB / ≤ 9.5 MB / ≤ 120 ms** | `package_macos.sh` + `benchmark_1m` |
| 核心与只读新能力 | 无收据导出 / 无 CLI `hash`/`about` / 无跨名文件对比 | 全部落地 + 防公式注入 + 哨兵零泄漏 | 全量单测 + CLI 集成测试 |
| 质量门禁 | 1,102 passed / scaffold PASS | 5 条门禁 100% 绿灯 | `check_scaffold` + fmt + clippy + tests |
