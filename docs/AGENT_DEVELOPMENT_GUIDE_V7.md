# Olyvo Agent 后续开发指导手册（V7 — 命令面板跃升、启动内存精调与工作流闭环篇）

> **适用对象**：Claude Code、Codex、Cursor、omp/Oh My Pi 及任何自主编码 Agent。  
> **生效基线**：`main` 分支 `a596c40`（2026-11-27），工作区 **1,063 passed / 3 ignored**（默认桌面 **446 passed**，`--features keychain-oauth` **463 passed**），全桌面非测试实现文件 **100% ≤ 1,200 行**（最大 `preview_sheet/mod.rs` 1,190 行），Release `olyvo-desktop` **18.62 MB** / Lite DMG **8.98 MB** / 1M 最慢中文 p95 **71.33 ms**。  
> **演进定位**：V1–V6 已建成完备的架构底座、超千项单测、底部状态栏、智能视图、按需哈希快查与 CLI `folder-diff`。本手册（V7）聚焦 **启动耗时与 SQLite 空间精调、Folder Diff + 哈希校验端到端闭环、`⌘K >` 动作命令面板与 `⇧⌘G` 路径直达、工作区多标签预设、视觉色标与微反馈抛光**，并持续推动 V3–V7 实机 GUI 验收清零。

---

## 1. 当前基线快照（`a596c40`）与 V7 突破点

| 维度 | V6 收官实测（`a596c40`） | V7 核心突破点 |
| --- | --- | --- |
| **工程与规模** | 全仓 ~112.9k LOC、**1,063 passed**、0 个桌面实现文件 > 1,200 行、`motion.rs` 零死代码 | 继续死守 ≤ 1,200 行与 `docs/TESTING.md` 纪律；新增模块优先独立成小文件 |
| **体积、启动与内存** | `olyvo-desktop` **18.62 MB**、Lite DMG **8.98 MB**、Full DMG **44.32 MB**、`olyvo.icns` **260 KB**、1M p95 **71.33 ms**；缺少启动阶段耗时观测与 SQLite 磁盘压缩 | 埋入纯内存微秒级启动耗时（汇入 `diagnostics`）、懒加载非首屏数据、新增索引空闲 `VACUUM`/孤儿账号清理、支持 `x86_64`/`arm64` 参数化打包 |
| **核心功能闭环** | Folder Diff 遇到 `SizeMismatch` 与单文件哈希快查（V6-5B）尚未打通；大任务规划未展示跳过节省量与限速耗时估算 | 打通 **Folder Diff 双侧哈希并行比对**；在 `CopySheet` 展示跳过节省量与基于限速的诚实耗时提示 |
| **界面与动效** | 组件统一、微动效齐全，但文件扩展名视觉区分度、时间线日期分组、复制成功按钮短时打钩反馈仍有提升空间 | 引入语义扩展名色标徽章、Transfers 日期分组头与比例条、复制按钮 `Copy → Check` 800 ms 微反馈 |
| **操作体验（UX）** | 已有 `⌘K` 文件搜索、`⌘1..⌘9`、`⇧⌘T`，但缺少全局快捷命令执行与 Finder 式路径直达 | 落地 **`⌘K >` 全局动作命令面板** 与 **`⇧⌘G` 路径直达（Go to Path）** |
| **只读新功能** | 多标签工作台每次只能维护一套当前会话 | 落地 **工作区多标签预设（Workspace Presets）**，一键在多套多标签/双栏布局间切换 |

---

## 2. 不可违背的红线（V7 延续）

1. **零破坏性安全红线**：严禁 `rclone sync`/`delete`/`purge`/跨 remote `move`/静默覆盖/RC server/触碰用户 `rclone.conf`/裸 stderr 与凭据泄漏。
2. **隐私与显式同意红线**：
   - 普通搜索历史与已关闭标签栈继续**纯内存、零落盘**；
   - 工作区预设（`workspaces.json`）仅在用户**显式点击“保存当前工作区”**后原子写入 `0600` 文件，仅存路由与云端目录路径（零凭据/零搜索词），且**绝不泄漏**进 `diagnostics` 导出。
3. **体量、依赖与无障碍红线**：全桌面非测试实现文件保持 **≤ 1,200 行**；严禁新增未经人类批准的 Cargo 直接依赖；纯图标按钮必带中文 `accessibility_label`；可能触发同实体刷新的回调走 `cx.defer`；GPUI 测试模块禁止 `use super::*;`；动效严格响应 `Reduce Motion`。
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

### Wave 1：启动耗时观测、SQLite 空间压缩与打包增强

#### Task V7-1A：冷启动阶段微秒耗时埋点与非首屏懒加载
- **涉及文件**：`apps/desktop/src/main.rs`、`apps/desktop/src/shell/new.rs`、`apps/desktop/src/infra/diagnostics.rs`。
- **实现要点**：
  1. 在启动路径记录 4 个纯数值微秒耗时（仅存内存，零路径）：`settings_load_ms`、`journal_fold_ms`、`window_open_ms`、`first_probe_ms`，并以固定标签输出至 `diagnostics.rs` 的 `[启动耗时]` 小节（加入哨兵零泄漏测试）。
  2. 审计启动时同步读取项：确保 `rclone config providers`（71 后端 schema）与非首屏历史数据严格在进入对应路由时按需触发，不拖慢冷启动首帧。
- **验收标准**：`diagnostics` 单测验证 `[启动耗时]` 仅输出纯毫秒数值且哨兵零命中；冷启动路径零同步子进程调用。

#### Task V7-1B：Catalog 孤儿账号索引清理、磁盘压缩（VACUUM）与双架构打包参数
- **涉及文件**：`crates/catalog/src/{db.rs, lib.rs}`、`apps/desktop/src/services/catalog/`、`apps/desktop/src/views/settings_page/indexing.rs`、`scripts/package_macos.sh`。
- **实现要点**：
  1. 在 `crates/catalog` 新增两个受控维护方法（仅在无活跃扫描时执行，守住 `0600` 权限，不自动触发）：
     - `prune_removed_accounts(active_accounts: &[String]) -> Result<usize>`：物理删除已从配置中移除的旧账号残留索引行；
     - `compact_database() -> Result<(u64, u64)>`：执行 `VACUUM` 回收删除/清理后的空闲页，返回压缩前后字节数。
  2. 在设置页“本地索引与隐私”提供“整理并压缩索引库”按钮，完成后弹出 Toast 展示释放空间（如 `索引库已压缩：154 MB → 118 MB`）。
  3. 在 `scripts/package_macos.sh` 支持 `OLYVO_ARCH=arm64|x86_64` 参数化构建，补全 `Info.plist` 中的 `NSHumanReadableCopyright` 与版本元数据。
- **验收标准**：`crates/catalog` 新增集成测试验证清理孤儿账号与 `VACUUM` 后 DB 文件体积下降且模式保持 `0600`、活动账号数据完好无损。

---

### Wave 2：核心功能深化（Folder Diff 双侧哈希闭环 + CopySheet 估算增强）

#### Task V7-2A：Folder Diff 双侧单文件哈希并行比对（打通 V4-6A + V6-5B）
- **核心价值**：在 `FolderDiff` 看到 `SizeMismatch`（同名但大小或修改时间不同）行时，一键确认两边文件内容到底是不是完全一致，补齐跨云核对的最后一块拼图。
- **涉及文件**：`apps/desktop/src/views/folder_diff.rs`、`apps/desktop/src/store/diff.rs`、`crates/domain/src/diff.rs`。
- **实现要点**：
  1. 在 `FolderDiff` 中对每一条 `SizeMismatch` 行提供按需按钮“核对哈希”（绝不自动批量探测）。
  2. 点击后在后台并行调用两侧 `probe_file_hashes`（复用 V6-5B 15 s 超时/可取消/零 stderr 实现），比对两边共有的最强哈希算法（优先 `SHA-256`，其次 `MD5` / `QuickXorHash`）：
     - 共有算法哈希完全相同 → 诚实标注 `内容一致（仅元数据不同 · <算法>）`；
     - 共有算法哈希不同 → 标注 `内容已变化（<算法> 不一致）`；
     - 无共有算法或任一侧不支持 → 诚实展示各自可用哈希或 `无法通过哈希比对`。
- **验收标准**：`crates/domain/src/diff.rs` 新增纯函数 `compare_hash_maps` 单测覆盖 SHA-256 优先、大小写归一化、内容一致/不一致/无交集四种分支。

#### Task V7-2B：`CopySheet` 跳过节省统计与基于限速的诚实耗时提示
- **涉及文件**：`crates/domain/src/lib.rs`（或 `models/`）、`apps/desktop/src/views/sheets/copy_sheet.rs`。
- **实现要点**：
  1. 在 `CopySheet` 顶部摘要清晰拆分：`待复制 X 个文件（已知大小 Y）· 跳过同名 Z 个（已省 W）`，含未知大小文件时诚实附注“另含 N 个未知大小文件”。
  2. 仅当用户开启了 `TransferBandwidthLimit::LimitKiBps(kib)` 且全部待复制文件大小已知时，给出基于限速上限的理论最短耗时提示（如 `按当前 2 MB/s 限速，理论至少需约 3m 30s`）；不限速或存在未知大小时绝不编造网速或虚假耗时。
- **验收标准**：纯函数单测覆盖混合已知/未知大小、不限速不输出耗时、限速准确计算下界耗时。

---

### Wave 3：软件界面视觉抛光与微动效反馈

#### Task V7-3A：扩展名语义色标、时间线日期分组与 Diff 色带
- **涉及文件**：`apps/desktop/src/theme/palette.rs`、`apps/desktop/src/views/file_list/{list_view.rs, grid_view.rs}`、`apps/desktop/src/views/transfers.rs`、`apps/desktop/src/views/folder_diff.rs`。
- **实现要点**：
  1. 在 `theme/palette.rs` 定义 6 组深/浅双主题高对比度文件类型语义色（图片、视频、音频、文档、代码、压缩包），在 List/Grid 行中为文件图标或微型扩展名胶囊应用柔和语义色（零硬编码 hex）。
  2. 为 `TransfersView` 统一时间线增加按日期分组标题（`今天` / `昨天` / `更早`）与紧凑的成功/跳过/失败三段比例条。
  3. 为 `FolderDiff` 列表行增加 3 px 左侧语义色带（仅左侧/仅右侧/元数据差异），提升长列表扫读速度。
- **验收标准**：所有颜色均来自 `Palette` / `cx.theme()`；日期分组纯函数有边界单测（跨午夜/跨年）。

#### Task V7-3B：复制动作短时打钩微反馈与侧边栏折叠微动效
- **涉及文件**：`apps/desktop/src/views/components/copyable_path.rs`、`apps/desktop/src/views/{inspector.rs, sidebar.rs, status_bar.rs}`、`apps/desktop/src/views/sheets/preview_sheet/image_view.rs`。
- **实现要点**：
  1. `copyable_path` 与哈希复制按钮点击后，图标短暂切换为打钩态（`800 ms` 后自动复原），配合 Toast 给出清晰触觉级确认反馈。
  2. 为侧边栏“智能视图 / 常用位置”折叠展开、StatusBar 状态切换与 Preview 图片缩放按钮反馈接入 `micro_transition`，严守 `Reduce Motion` 单帧坍缩。
- **验收标准**：`motion.rs` 零死代码；单测覆盖打钩状态到期复原与 `Reduce Motion` 行为。

---

### Wave 4：高频操作体验（UX）效率跃升

#### Task V7-4A：全局命令面板动作模式（`⌘K >` Command Palette）
- **核心价值**：让重度键盘用户像使用 Raycast / VS Code 一样，按 `⌘K` 输入 `>` 即可秒搜并执行几乎全部高频动作。
- **涉及文件**：新增 `apps/desktop/src/models/command_actions.rs`（≤ 300 行），接入 `apps/desktop/src/views/command_search/` 与 `apps/desktop/src/shell/`。
- **实现要点**：
  1. 在 `⌘K` 输入框以 `>` 开头时自动切换为“快捷命令模式”（或提供顶部一键切换芯片 `搜文件 / 搜命令`），支持中英文拼音首字母/关键字过滤以下内置只读/安全命令：
     - `切换深色/浅色主题`、`切换舒适/紧凑行高`、`新建标签页`、`恢复刚关闭的标签页`、`对比两栏目录`、`全部重新检测账号`、`打开设置`、`打开添加云盘`、`导出脱敏诊断`、`整理并压缩索引库`。
  2. 支持 `↑`/`↓` 选择、`Enter` 立即执行并自动关闭面板归还焦点；命令列表纯静态定义，绝不包含未实现的“敬请期待”项。
- **验收标准**：单测覆盖 `>` 前缀模式切换、中英文模糊过滤、空查询展示全部命令与执行后焦点归还。

#### Task V7-4B：Finder 式路径直达（`⇧⌘G` Go to Path）
- **涉及文件**：新增 `apps/desktop/src/views/sheets/go_to_path_sheet.rs`（≤ 350 行），接入 `apps/desktop/src/shell/{shortcuts.rs, sheets.rs}`、`apps/desktop/src/views/sheets/help_sheet.rs`。
- **实现要点**：
  1. 绑定 `⇧⌘G`（非 macOS `Ctrl+Shift+G`）唤起轻量路径直达弹窗，预填当前活跃 Pane 的 `CloudPath`；支持粘贴完整 `remote:path/to/dir`（完整兼容含空格/`+`/`@`/中文的合法 `CloudPath`）或仅输入当前 remote 下的相对路径。
  2. 输入时实时通过 `CloudPath::parse` 校验格式，非法路径立即给出可操作提示（不发网络请求）；提供已连接 remote 前缀与 `DirListingCache` 缓存子目录的轻量候选补全。
  3. 同步更新 `HelpSheet` 快捷键清单；`Esc` 关闭后焦点归还活跃 Pane。
- **验收标准**：单测覆盖绝对 `CloudPath`、当前 remote 相对路径、非法路径拒绝与缓存路径候选补全。

---

### Wave 5：零破坏性高价值新功能

#### Task V7-5A：工作区多标签预设（Workspace Presets）
- **核心价值**：经常需要在“工作多云双栏”与“个人媒体多标签”之间切换的用户，可以一键保存/恢复整套多标签与双栏布局。
- **涉及文件**：新增 `apps/desktop/src/infra/workspaces.rs`（≤ 350 行），接入 `apps/desktop/src/views/sidebar.rs`、`apps/desktop/src/session/`、`apps/desktop/src/infra/diagnostics.rs`。
- **实现要点**：
  1. 仅在用户显式点击“保存当前工作区”时，将 `(id, name, pane_layout, tabs: Vec<TabSnapshot>, active_index)` 原子写入 `0600` `workspaces.json`（上限 8 组，损坏降级为空列表，零凭据、零搜索词）。
  2. 侧边栏提供紧凑的“工作区预设”折叠区（或标题栏下拉入口），点击某预设一键切换至对应标签组合（受 `MAX_TABS = 8` 约束），支持删除预设。
  3. 扩充 `diagnostics.rs` 哨兵测试，断言工作区预设名称与目录路径**绝不泄漏**进诊断导出。
- **验收标准**：单测覆盖 `0600` 原子写入、8 组上限、去重/损坏容错、切换恢复双栏与多标签、诊断哨兵零泄漏。

---

### Wave 6：V3–V7 实机验收总清零 & 写入能力审批门禁

#### Task V7-6A：执行一站式真机 GUI 验收剧本（必做，清零累计验证债）
在真实 macOS 桌面环境与真实云盘账号下，结合 V6 Wave 6A 的 15 分钟剧本，额外补测 V7 新增项并更新 `CHANGELOG.md`：
1. **启动耗时与 5 阶段 RSS 采样**：导出 `diagnostics` 记录 `[启动耗时]` 与 5 阶段 `[运行水位]` RSS。
2. **核心交互链路**：`⌘K >` 执行 3 个快捷命令、`⇧⌘G` 跳转深层中文路径、Folder Diff `SizeMismatch` 行点击“核对哈希”并观察双侧比对结果、保存并切换一次工作区预设、在设置页运行一次“整理并压缩索引库”。
3. **V3–V6 遗留项一并勾销**：面包屑快切、Preview 2.0（缩放/旋转/切图/`⌘F`/虚拟化长文本）、FIFO 排队置顶与限速、`⇧⌘T` 恢复标签、List/Miller 列宽拖动、CSV/MD 导出与 Finder 显示、VoiceOver 听觉过一遍。

#### Wave 6B：仍待人类新 ADR 审批的写入/范围扩展（⚠️ 未经签字禁止开工）
1. **交互式新建文件夹**（复用 W4D `rclone mkdir` + 冲突拒绝 + journal 审计）
2. **受控本地文件上传（Local → Cloud）**（预览 → 确认 → `--ignore-existing` → 收据）
3. **跨云复制“保留两者（Keep Both）”自动重命名冲突策略**
4. **U6 拖拽（DnD）实机 Spike 与本地磁盘浏览位置**
5. **正式品牌名、正式应用图标视觉稿、公开主页与隐私政策**

---

## 4. V7 量化验收总表

| 指标项 | V6 基线（`a596c40`） | V7 目标值 | 验收方式 |
| --- | --- | --- | --- |
| 桌面端单文件最大实现行数 | 1,190（`preview_sheet/mod.rs`） | **维持 ≤ 1,200** | `find apps/desktop/src ... \| wc -l` |
| 冷启动耗时可观测性 | 无埋点 | `diagnostics` 输出纯毫秒 `[启动耗时]`（零路径） | 哨兵单测 + 实机导出 |
| SQLite 索引空间回收 | 无清理/压缩入口 | 支持孤儿账号清理 + `VACUUM` 且保持 `0600` | `crates/catalog` 集成测试 |
| 核心闭环与新功能 | Diff 与哈希独立 / 无 `>` 命令 / 无 `⇧⌘G` / 无工作区预设 | 全部落地 + 全量哨兵零泄漏 | 5 条门禁 + 边界单测 |
| 实机 GUI 验收债 | V3–V6 累计未观察 | 走完真机剧本并在 `CHANGELOG.md` 留下实测证据 | 真实 macOS + 真实云盘 |
| 质量门禁 | 1,063 passed / scaffold PASS | 5 条门禁 100% 绿灯 | `check_scaffold` + fmt + clippy + tests |
