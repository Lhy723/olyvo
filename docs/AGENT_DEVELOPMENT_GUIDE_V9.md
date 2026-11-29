# Olyvo Agent 后续开发指导手册（V9 — 死代码清零、对比度门禁与跨模块闭环篇）

> **适用对象**：Claude Code、Codex、Cursor、omp/Oh My Pi 及任何自主编码 Agent。  
> **生效基线**：`main` 分支 `6be968a`（2026-11-27），工作区 **1,149 passed / 3 ignored**（默认桌面 **517 passed**，`--features keychain-oauth` **534 passed**），全桌面非测试实现文件 **100% ≤ 1,200 行**（最大 `preview_sheet/mod.rs` 1,190 行），Release `olyvo-desktop` **19.00 MB** / Lite DMG **9.12 MB** / 1M 最慢中文 p95 **69.49 ms**。  
> **演进定位**：V8 已彻底清零 V7 审查的 F1–F5 瑕疵并交付了双栏任意两文件对比、CLI `hash`/`about` 与缩略图三档预算。本手册（V9）聚焦 **全桌面 15 处历史 `#![allow(dead_code)]` 清零与体积回压、FileCompare 媒体探测取消修复、启动遗留临时目录卫生、WCAG AA 对比度自动化单测、全应用快捷键冲突门禁，以及把“空间洞察 + 双文件哈希对比 + 报告导出”打通成完整闭环**。

---

## 1. V8 深度代码审查发现的 3 处新问题（Wave 1 优先处理）

| 编号 | 位置 | 实测问题与风险 |
| --- | --- | --- |
| **G1** | `apps/desktop/src/` 中 **15 个文件** | 仍残留 15 个全文件 `#![allow(dead_code)]`（`safe_write.rs`、`async_signal.rs`、`theme/{palette,root_plugin,mod}.rs`、`views/sheets/{copy,receipt,preview/mod,rename,help,download}_sheet.rs`、`views/{transfers,command_search/mod,transfer_pill,recent}.rs`），既掩盖死代码，也推动 `olyvo-desktop` 体积从 18.4 → 18.6 → 19.0 MB 持续微涨 |
| **G2** | `apps/desktop/src/views/sheets/file_compare_sheet.rs` | `Drop` 仅取消了 `self.hash`，但 `probe_media(0/1)` 后台执行的 `rclone cat --count` **缺少取消令牌**；若用户在慢速云盘大图上立即按 `Esc`，两个子进程会继续跑到超时才结束 |
| **G3** | `file_compare_sheet.rs` 顶部注释与路径显示 | 顶部注释写了 `hashsum`，但实际底层走的是 `lsjson --hash --stat`；另外当两个不同 remote 使用相同友好显示名时，缺少快捷复制原始云端路径的按钮 |

---

## 2. 不可违背的红线（V9 延续）

1. **零破坏性安全红线**：严禁 `rclone sync`/`delete`/`purge`/跨 remote `move`/静默覆盖/RC server/触碰用户 `rclone.conf`/裸 stderr 与凭据泄漏。
2. **代码卫生与体积红线**：全桌面非测试实现文件保持 **≤ 1,200 行**；严禁新增任何全文件 `#![allow(dead_code)]`（由 V9-1A 写入 `check_scaffold.py` 永久守护）；严禁新增未经人类批准的 Cargo 直接依赖；纯图标按钮必带中文 `accessibility_label`；可能触发同实体刷新的回调走 `cx.defer`；GPUI 测试模块禁止 `use super::*;`；动效严格响应 `Reduce Motion` 单帧坍缩。
3. **隐私与显式同意红线**：所有持久化均走 `infra/private_fs.rs` 的 `0600` 原子写入且绝不泄漏进 `diagnostics` 导出；普通搜索历史与已关闭标签栈继续纯内存零落盘。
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

### Wave 1（P0）：清零 15 处全文件 `dead_code`、修复 FileCompare 取消并回压体积

#### Task V9-1A：清零 15 处全文件 `#![allow(dead_code)]` 并加装脚手架守卫（修复 G1）
- **涉及文件**：上述 15 个含 `#![allow(dead_code)]` 的桌面源码文件、`scripts/check_scaffold.py`。
- **实现要点**：
  1. 逐文件移除全部 15 个全文件 `#![allow(dead_code)]`，借助 `cargo clippy --workspace --all-targets -- -D warnings` 与 `--features keychain-oauth` 精准暴露所有真正未使用的死函数、死字段与死分支并清理删除（仅对确属跨 feature 边界或保留契约的极少数单一项使用带原因注释的项级 `#[allow(dead_code)]`）。
  2. 在 `scripts/check_scaffold.py` 中新增规则：禁止 `apps/desktop/src/` 出现新的全文件 `#![allow(dead_code)]`，永久杜绝死代码回潮。
- **验收标准**：`grep -rn "#!\[allow(dead_code)\]" apps/desktop/src/` 返回 **0 条**；默认与 `--features keychain-oauth` 两条构建均零警告通过。

#### Task V9-1B：修复 `FileCompareSheet` 媒体探测取消与路径复制（修复 G2、G3）
- **涉及文件**：`apps/desktop/src/views/sheets/{file_compare_sheet.rs, file_compare_state.rs, file_compare_sheet_tests.rs}`。
- **实现要点**：
  1. 为 `probe_media(0/1)` 接入共享 `media_cancel: Arc<AtomicBool>`，传递至底层有界读头调用，并在 `Drop for FileCompareSheet` 中同时取消 `hash` 与 `media_cancel`，确保按 `Esc` 后所有子进程即时终止并回收。
  2. 修正模块顶部注释（准确写明 `lsjson --hash --stat`），并在左右两栏路径旁提供带 `accessibility_label` 与 800 ms `CopyFeedbackState` 的“复制路径”按钮。
- **验收标准**：新增单测验证 `Drop` 触发 `media_cancel` 且已取消令牌直接跳过媒体读头。

---

### Wave 2：打包体积回压与启动临时目录卫生

#### Task V9-2A：启动死亡 PID 遗留临时目录清理（Startup Temp Hygiene）
- **涉及文件**：新增 `apps/desktop/src/infra/temp_hygiene.rs`（≤ 250 行），接入 `apps/desktop/src/main.rs` 与 `apps/desktop/src/infra/diagnostics.rs`。
- **实现要点**：
  1. 启动时在后台线程扫描系统临时目录中严格匹配 Olyvo 私有前缀（`olyvo-thumb-*`、`olyvo-preview-*`、`olyvo-download-*`）的遗留目录：仅当目录名中编码的 PID 已不再存活（非当前进程且 `kill(pid, 0)` 返回 `ESRCH`）且为当前用户所有、非符号链接时安全删除。
  2. 将本次清理释放的目录数与字节数（纯数值，零路径）记入内存运行时指标并汇总至 `diagnostics`（附哨兵测试）。
- **验收标准**：单测覆盖“存活 PID 目录绝不删除”、“非 Olyvo 前缀绝不触碰”、“符号链接拒绝跟随”、“死亡 PID 残留目录成功清理”。

#### Task V9-2B：Release 体积回压复测与 `ui_path` 内存分配守卫
- **涉及文件**：`apps/desktop/src/infra/ui_path_bench.rs`、`CHANGELOG.md`。
- **实现要点**：
  1. 清理 15 处死代码后重跑 Full & Lite `scripts/package_macos.sh` 与 Release 1M `benchmark_1m`，对比记录 `olyvo-desktop` 体积变化（目标回压至 **≤ 18.8 MB**）与 1M p95（≤ 120 ms）。
  2. 审计 `RowDisplayData` 与 `CloudEntry` 高频热路径，消除不必要的重复 `String` 分配。

---

### Wave 3：核心功能深化（侧边栏对象管理与传输洞察）

#### Task V9-3A：置顶文件夹与智能视图支持内联改名与上下排序
- **涉及文件**：`apps/desktop/src/infra/{pinned.rs, saved_searches.rs}`、`apps/desktop/src/views/sidebar.rs`。
- **实现要点**：
  1. 为 `PinnedStore` 与 `SavedSearchStore` 增加 `rename(id, new_title)` 与 `move_up(id)` / `move_down(id)`，统一通过 `infra/private_fs::write_private_atomic` 落盘，严控名称长度与控制字符过滤。
  2. 在侧边栏对应项右键菜单（或紧凑操作区）提供“重命名”、“上移”、“下移”、“移除”入口（全带中文 `accessibility_label`，回调走 `cx.defer`）。
- **验收标准**：单测覆盖改名去重/非法名拒绝、首尾项越界移动 no-op 与原子落盘 `0600` 保持。

#### Task V9-3B：`TransfersView` 累计洞察摘要条
- **涉及文件**：`apps/desktop/src/views/transfers.rs`、`crates/domain/src/lib.rs`（或 `models/`）。
- **实现要点**：
  1. 在 `TransfersView` 顶部增加紧凑汇总条（纯内存折叠现有时间线记录，零额外 I/O）：展示 `累计运行 N 次 · 已确认文件 X · 跳过同名 Y · 待处理/失败 Z`。
  2. 点击 `待处理/失败 Z` 可一键切到“失败/中断”筛选视图，缩短排障路径。
- **验收标准**：纯函数单测覆盖混合完成/中断/取消/失败记录的准确累加与文件夹根记录不重复计数。

---

### Wave 4：界面视觉对比度门禁与动效统一收口

#### Task V9-4A：深/浅双主题 WCAG AA 对比度自动化单测
- **涉及文件**：`apps/desktop/src/theme/palette.rs`。
- **实现要点**：
  1. 在 `theme/palette.rs` 测试模块中编写纯 Rust WCAG 2.1 相对亮度与对比度计算函数，对深色与浅色两套 `Palette` 中的核心前景色/背景色组合（`text / card_bg`、`text_muted / card_bg`、`accent_text / card_bg`、6 组文件语义色、成功/警告/危险色）执行自动化断言，确保核心正文对比度 **≥ 4.5:1**、大号/图标语义色 **≥ 3.0:1**；若发现不达标色值则微调至达标。
- **验收标准**：双主题对比度回归单测全绿，未来任何主题微调都不会意外引入低对比度回归。

#### Task V9-4B：全弹窗 `overlay_transition` 统一收口
- **涉及文件**：`apps/desktop/src/shell/sheets.rs`、`apps/desktop/src/views/sheets/{file_compare_sheet.rs, go_to_path_sheet.rs}`、`apps/desktop/src/views/folder_diff.rs`。
- **实现要点**：
  1. 为 `FileCompareSheet`、`GoToPathSheet`、`FolderDiff` 统一接入 `motion::overlay_transition(reduce_motion)` 进场过渡，使全应用所有模态浮层动效曲线与时长完全一致，并在 `Reduce Motion` 开启时 100% 单帧完成。
- **验收标准**：`motion.rs` 零死代码、`clippy -D warnings` 全绿。

---

### Wave 5：高频 UX 门禁与只读跨模块闭环新功能

#### Task V9-5A：扩展 `⌘K >` 动作面板 + 全应用快捷键冲突检测单测
- **涉及文件**：`apps/desktop/src/models/command_actions.rs`、`apps/desktop/src/shell/shortcuts.rs`、`apps/desktop/src/views/sheets/help_sheet.rs`。
- **实现要点**：
  1. 在 `command_actions.rs` 增补 V8 新增的 4 项高频动作：`跳转到路径（⇧⌘G）`、`对比所选两文件`、`清空缩略图缓存`、`导出当前目录清单（CSV）`（总计 14 项，全部真实已实现，拼音别名经单测验证无过宽误匹配）。
  2. 新增**全应用快捷键唯一性测试**：校验同一 key context 下不存在两个不同 Action 绑定到完全相同的按键组合，防止未来迭代静默覆盖快捷键（如 V8 中刚调整的 `⌘⌥1/2/3` 与 `⌘⌥←/→`）。
- **验收标准**：14 项动作全部可搜可执行；快捷键唯一性单测在人为制造冲突时能准确失败。

#### Task V9-5B：空间洞察重复候选 → 一键报告导出 & 一键双文件哈希对比闭环
- **核心价值**：把 V3-5B（Home 跨云同名同大小只读检视）、V5-5A（安全 CSV/Markdown 导出）和 V8-5B（`FileCompareSheet` 双文件并排哈希对比）三大能力无缝打通！
- **涉及文件**：`apps/desktop/src/views/home/insights.rs`、`apps/desktop/src/session/{commands.rs, reducer.rs}`、`apps/desktop/src/shell/sheets.rs`。
- **实现要点**：
  1. 在 `HomeView` 的“跨云同名候选”卡片顶部增加“导出重复候选报告（CSV / Markdown）”按钮（复用 `domain::export` + `infra/private_fs::write_private_new`，严格只读、防公式注入、零凭据）。
  2. 对每组 ≥ 2 个副本的同名候选组，提供“对比前两项”按钮：直接打开 `FileCompareSheet` 并排展示这两个跨云副本的元数据与一键并行云端哈希核对——让用户一眼确认是“真重复副本”还是“同名异内容”。
- **验收标准**：单测覆盖从重复候选组构造 `FileComparePair`（含边界校验）、报告导出防公式注入与 `0600` 落盘。

---

### Wave 6：强烈建议的真机总验收门禁 & v1.1 写入 ADR 审批表

#### Task V9-6A：清偿 V3–V9 真机 GUI 联调债（强烈建议在开启下一轮新功能前完成）
- 已累计 1,149+ 项自动化测试且连续 6 轮未在真机屏幕完整走查，建议在 V9 完成后执行一次 20 分钟真机全链路联调并回填 `CHANGELOG.md`：
  1. 导出 `diagnostics` 记录真实 `[启动耗时]`、`[运行水位]` 5 阶段 RSS 与临时目录清理统计；
  2. 走查 `⌘K >`（14 项动作）、`⇧⌘G`（含 `Tab` 补全）、双栏工作区预设保存/切换（验证右栏恢复）、Home 同名候选 → 一键打开 `FileCompareSheet` 实测真实云盘哈希比对、CSV/MD 收据导出与 VoiceOver 听觉检查。

#### Wave 6B：仍待人类新 ADR 审批的写入/范围扩展（⚠️ 未经签字禁止开工）
1. **交互式新建文件夹**（复用 W4D `rclone mkdir` + 冲突拒绝 + journal 审计）
2. **受控本地文件上传（Local → Cloud）**（预览 → 确认 → `--ignore-existing` → 收据）
3. **跨云复制“保留两者（Keep Both）”自动重命名冲突策略**
4. **U6 拖拽（DnD）实机 Spike 与本地磁盘浏览位置**
5. **正式品牌名、正式应用图标视觉稿、公开主页与隐私政策**

---

## 4. V9 量化验收总表

| 指标项 | V8 基线（`6be968a`） | V9 目标值 | 验收方式 |
| --- | --- | --- | --- |
| 全文件 `#![allow(dead_code)]` 数量 | 15 个文件 | **0 个**（并入 `check_scaffold.py` 永久守卫） | `grep -rn "#!\[allow(dead_code)\]"` |
| `FileCompareSheet` 取消完整性 | 仅取消 hash，未取消 media 读头 | `Drop` 同时取消 hash 与 media 读头 | 单元测试 + 源码审查 |
| 桌面端单文件最大实现行数 | 1,190（`preview_sheet/mod.rs`） | **维持 ≤ 1,200** | `find apps/desktop/src ... \| wc -l` |
| `olyvo-desktop` Release 体积 | 19.00 MB | 清理死代码后回压（目标 **≤ 18.8 MB**） | `scripts/package_macos.sh` |
| 主题对比度与快捷键唯一性 | 人工目测 | WCAG AA 自动化单测 + 快捷键无冲突单测 | `cargo test --workspace` |
| 质量门禁 | 1,149 passed / scaffold PASS | 5 条门禁 100% 绿灯 | `check_scaffold` + fmt + clippy + tests |
