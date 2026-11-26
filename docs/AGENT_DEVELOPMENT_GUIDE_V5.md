# Olyvo Agent 后续开发指导手册（V5 — 实机验收闭环、极致体验与生产力增强篇）

> **适用对象**：Claude Code、Codex、Cursor、omp/Oh My Pi 及任何自主编码 Agent。  
> **生效基线**：`main` 分支 `752292c`（2026-11-26），工作区 **993 passed / 3 ignored**（默认桌面 **387 passed**，`--features keychain-oauth` **404 passed**）。  
> **演进定位**：V1–V4 已将 Olyvo 打磨到极高的工程水准——桌面根级目录收敛为 10 项、`civil_from_days` 唯一实现、Release 二进制从 35.2 MB 压降至 **18.4 MB（-48%）**、`olyvo.icns` 降至 **256 KB（-78%）**、Lite DMG 仅 **8.5 MB**，并落地了 Preview 2.0、FIFO 传输队列、Folder Diff 与共享组件库。本手册（V5）聚焦 **清零 V3/V4 实机 GUI 验收债、拆分最后 4 个超长文件、运行时内存曲线实测与窗口化优化、传输限速/Folder Diff 2.0/清单导出等高价值生产力新功能，以及界面动效最终抛光**。

---

## 1. 当前基线快照（`752292c`）与核心抓手

| 维度 | V4 收官实测（`752292c`） | V5 重点突破方向 |
| --- | --- | --- |
| **实机验证债（最高优）** | V3-4A 面包屑快切、V4-3B 内存水位、V4-4A Preview 2.0、V4-4B FIFO 队列、V4-5A/5B Toast/焦点环、V4-6A Folder Diff 均已单测通过，但**尚未在真机屏幕与真实云盘验证** | 先建立实机验收与 RSS 采样闭环，消化发现的真实交互边界问题，再叠加新能力 |
| **架构最后 4 块硬骨头** | 根级目录已达 10 项，但仍有 4 个 1,400+ 行实现文件：`store.rs`（1,877）、`preview_sheet.rs`（1,776）、`header.rs`（1,632）、`session/reducer.rs`（1,454） | 拆分剩余超长实现文件，彻底兑现“桌面业务实现文件 ≤ 1,200 行” |
| **体积与运行时内存** | `olyvo-desktop` **18.4 MB**（fat LTO）、`olyvo.icns` **256 KB**、Lite DMG **8.5 MB**；但尚未实测真机 RSS 曲线，且多标签后台页仍常驻 10k 行 `RowDisplayData` | 采集真机 5 阶段 RSS 基线；非活跃标签释放 `RowDisplayData`；限制并发预览/缩略图内存峰值 |
| **核心功能痛点** | 跨云复制会打满家庭宽带上行（无 `--bwlimit` 限速）；Folder Diff 仅限单层目录且无筛选芯片；多账号无一键健康巡检 | 新增**传输带宽限速（`--bwlimit`）**、**Folder Diff 筛选与受限递归只读对比**、**多账号一键健康巡检** |
| **界面、动效与 UX** | 共享组件库已建立，但 Home 空间洞察与 `⌘K` 尚未联动、Miller 分栏无列宽记忆、Preview 文本无 `⌘F` 页内查找、无 `⌘1..⌘8` 切标签 | 打通“点空间洞察类型直跳 `⌘K` 筛选”、补齐 `⌘1..⌘8` / 右键云盘快捷菜单 / Preview 页内查找与换行、精修动效细节 |
| **安全新功能** | 缺少只读清单导出与内存级搜索历史 | 落地**目录/搜索/Diff 清单导出（CSV/Markdown）**与**纯内存搜索历史（不落盘）** |

---

## 2. 不可违背的红线（V5 延续）

1. **零破坏性安全红线不变**：严禁 `rclone sync`/`delete`/`purge`/跨 remote `move`/静默覆盖/RC server/触碰用户 `rclone.conf`/裸 stderr 与凭据泄漏。
2. **隐私红线再强调**：新增的“搜索历史”必须**纯内存驻留（进程退出即清零）**，绝不写入任何磁盘文件；清单导出必须由用户显式触发并指定保存路径，绝不自动写入或包含凭据/token。
3. **测试与质量纪律**：严格遵循 `docs/TESTING.md`（不写重复/装饰性测试、时间断言不绑定宿主机性能）；严禁新增未经人类批准的 Cargo 直接依赖；纯图标按钮必须带中文 `accessibility_label`；任何可能重入借用同实体的回调走 `cx.defer`。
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

### Wave 1：最后 4 个超长文件瘦身与真机 RSS 观测闭环

#### Task V5-1A：拆分最后 4 个 1,400+ 行桌面实现文件（纯重构，零行为变更）
- **涉及文件与目标结构**（分 2 个独立机械提交，不混入功能改动）：
  1. `apps/desktop/src/store.rs`（1,877 行）→ `apps/desktop/src/store/{mod.rs, listing.rs, config.rs, transfer.rs, probes.rs}`
  2. `apps/desktop/src/views/sheets/preview_sheet.rs`（1,776 行）→ `apps/desktop/src/views/sheets/preview_sheet/{mod.rs, image_view.rs, text_view.rs, markdown.rs, tests.rs}`
  3. `apps/desktop/src/views/header.rs`（1,632 行）→ `apps/desktop/src/views/header/{mod.rs, breadcrumbs.rs, controls.rs, tests.rs}`
  4. `apps/desktop/src/session/reducer.rs`（1,454 行）→ 按 `browse` / `tabs` / `config_search` 拆分辅助子模块。
- **验收标准**：桌面端全部非测试实现文件 **≤ 1,200 行**；5 条门禁全绿，既有 993+ 测试零修改通过。

#### Task V5-1B：运行时内存深度优化（非活跃标签缓存回收 + RSS 实测基线）
- **涉及文件**：`apps/desktop/src/views/file_list/mod.rs`、`apps/desktop/src/infra/memory_reclaim.rs`、`apps/desktop/src/session/`、`docs/DEVELOPMENT.md`。
- **实现要点**：
  1. **非活跃标签 `RowDisplayData` 按需释放**：当用户打开 5–8 个标签页且部分标签浏览过 10k 行大目录时，切换离开标签页后保留轻量 `Vec<CloudEntry>`（或直接由 `DirListingCache` 回填），释放非活跃标签的预格式化 `RowDisplayData` 与视图缓存；切回该标签时在 2 ms 内按需重建（已在 `ui_path_bench` 验证 10k 行重建仅 2.2 ms）。
  2. **缩略图与预览协同上限**：在 `memory_reclaim.rs` 中将 `ThumbnailStore`、`DirListingCache` 与 `PreviewSheet` 纳入统一内存压力回调（无窗口常驻或 RSS 超过阈值时按 LRU 收缩）。
  3. **记录真机 5 阶段 RSS 基线**：通过已落地的 `diagnostics` `[运行水位]` 导出，实测记录「冷启动 → 浏览 10k 目录 → 连续预览 5 张大图 → 关闭预览 → 红叉关闭窗口常驻 Dock」5 个节点的 RSS（MB）与缓存水位，写入 `CHANGELOG.md`。
- **验收标准**：单测覆盖非活跃标签释放与切回重建；`CHANGELOG.md` 留下真实 5 阶段 RSS 观测表。

---

### Wave 2：核心功能深度增强（传输限速、Folder Diff 2.0 与账号巡检）

#### Task V5-2A：跨云传输带宽限速（`--bwlimit`）
- **背景**：在 3–10 Mbps 上行网络下，全速跨云复制容易占满上行带宽导致视频会议/网页卡顿。
- **涉及文件**：`apps/desktop/src/infra/settings.rs`、`crates/rclone-adapter/src/lib.rs`、`apps/desktop/src/infra/rclone_backend.rs`、`apps/desktop/src/services/transfer/`、`apps/desktop/src/views/settings_page/transfer.rs`。
- **实现要点**：
  1. 在 `settings.rs` 新增持久化选项 `TransferBandwidthLimit`（`Unlimited` / `LimitKiBps(u32)`，提供预设挡位：`不限速` / `512 KB/s` / `1 MB/s` / `2 MB/s` / `5 MB/s` / `10 MB/s`，严校验数值范围，绝不拼接原始用户输入字符串）。
  2. 仅当设置限速时，在 `rclone copy`/`copyto` argv 中以结构化参数追加 `--bwlimit` + `format!("{kib}K")`（只影响新启动的复制任务，提示清晰）。
  3. 在 `CopySheet` 预览页与 `TransferPill` 诚实标注当前是否限速（如 `已限速 2 MB/s`）。
- **验收标准**：adapter 单测验证 `Unlimited` 不传 `--bwlimit`、限速时精确传入 `--bwlimit <N>K` 且拒绝非法/零值；设置持久化 `0600` 权限与回读测试通过。

#### Task V5-2B：Folder Diff 2.0（快捷筛选芯片 + 可选受限递归只读对比）
- **涉及文件**：`crates/domain/src/diff.rs`、`apps/desktop/src/views/folder_diff.rs`、`apps/desktop/src/store/`。
- **实现要点**：
  1. **差异筛选与搜索**：在 `FolderDiff` 弹窗顶部增加筛选芯片（`全部差异` / `仅左侧` / `仅右侧` / `大小或时间不同` / `显示一致项`）与关键字过滤，支持大目录差异快速定位。
  2. **可选受限递归对比（只读）**：提供“包含子目录（最多 5,000 项 / 30 秒超时，可随时取消）”开关，复用 `rclone-adapter` 已有的流式 `lsjson -R`（带 `--files-only --no-mimetype` 与取消 kill+reap），按相对路径对比两侧文件树；达到上限或超时时诚实标注 `部分对比（已达上限）`，**严禁假装完整**。
  3. 一键安全复制仍严格投影单侧独有文件进入 `CopySheet`（`--ignore-existing`），绝不覆盖同名差异项。
- **验收标准**：`crates/domain` 新增相对路径递归 diff 与截断标识单测；桌面端测试验证取消递归对比立即回收子进程且单侧复制计划零覆盖。

#### Task V5-2C：多账号一键健康巡检（Connection Health Check）
- **涉及文件**：`apps/desktop/src/views/home/overview.rs`、`apps/desktop/src/views/add_cloud/manage.rs`、`apps/desktop/src/store/probes.rs`。
- **实现要点**：
  1. 在 `HomeView` 与 `AddCloudView`（已连接管理页）增加“全部重新检测”按钮，复用既有有界并发探测（最多 4 并发）刷新全部已配置 remote 的连通性与 `rclone about` 配额。
  2. 巡检完成后弹出汇总 Toast（如 `巡检完成：3 个正常，1 个需重新授权`），对授权失效账号提供一键跳转“重新授权”入口。
- **验收标准**：单测覆盖混合状态（正常/超时/需重授权）汇总逻辑与并发上限；无凭据/stderr 泄漏。

---

### Wave 3：界面视觉抛光与微动效进阶

#### Task V5-3A：Home 洞察联动 `⌘K` 与全视图视觉细节升级
- **涉及文件**：`apps/desktop/src/views/home/{charts.rs, insights.rs}`、`apps/desktop/src/views/file_list/miller_view.rs`、`apps/desktop/src/views/components/`、`apps/desktop/src/theme/tokens.rs`。
- **实现要点**：
  1. **空间洞察 → `⌘K` 一键钻取**：点击 `HomeView` 文件类型占比中的任意分类（如“视频”或“图片”），自动打开 `⌘K` 并预填对应类型筛选芯片，实现从宏观图表到具体文件的无缝钻取。
  2. **MillerColumns 体验升级**：支持记住列宽比例、优化长文件名省略号与悬浮完整路径提示（遵循 250 ms `HOVER_DWELL_MS`）。
  3. **未迁移视图全面收口到 `views/components/`**：将 `AddCloudView`、`FolderDiff`、`SettingsView` 中的卡片/徽标/空态统一收口至共享原语，确保全应用圆角、边框、间距与深浅色对比度完全一致。
- **验收标准**：所有按钮继续通过 `check_scaffold.py` 无障碍命名检查；无硬编码 hex。

#### Task V5-3B：微动效进阶（全部遵循 `Reduce Motion`）
- **涉及文件**：`apps/desktop/src/motion.rs`、`apps/desktop/src/shell/tab_bar.rs`、`apps/desktop/src/views/{sidebar.rs, inspector.rs, folder_diff.rs}`。
- **实现要点**：
  1. 为新建/关闭标签页、置顶文件夹增删、Folder Diff 分组折叠展开与 Inspector 切换文件补齐轻量 `micro_transition`（135 ms，`arc_ease_out`），避免生硬闪现。
  2. 开启系统或应用内 `Reduce Motion` 时，所有新增动效自动归零为单帧切换。
- **验收标准**：`motion.rs` 零死代码、`clippy -D warnings` 全绿；实机在正常与减弱动态两种模式下无闪烁掉帧。

---

### Wave 4：用户操作体验（UX）细节打磨

#### Task V5-4A：效率快捷键矩阵与侧边栏云盘右键菜单
- **涉及文件**：`apps/desktop/src/shell/shortcuts.rs`、`apps/desktop/src/views/sidebar.rs`、`apps/desktop/src/views/sheets/help_sheet.rs`。
- **实现要点**：
  1. **数字键直切标签**：支持 `⌘1`–`⌘8` 切换第 1–8 个标签页（`⌘9` 切至最后一个标签页），同步更新 `HelpSheet` 快捷键清单。
  2. **侧边栏云盘右键菜单**：在侧边栏任意云盘项右键，提供快捷操作：`在新标签页打开`、`仅在此云盘中搜索（打开 ⌘K 并锁定 in:<remote>）`、`刷新状态与配额`、`立即增量索引`、`重命名显示名`。
  3. **纯内存搜索历史（零落盘）**：`⌘K` 搜索框在空输入状态下支持 `↑`/`↓` 回溯本次会话最近 8 条查询（严格保存在内存中，进程退出即销毁，不写任何磁盘文件，严守隐私承诺）。
- **验收标准**：单测覆盖 `⌘1..⌘9` 边界夹紧、内存搜索历史去重与上限 8 且零文件 I/O、`HelpSheet` 绑定同步。

#### Task V5-4B：PreviewSheet 文本/代码页内查找与自动换行
- **涉及文件**：`apps/desktop/src/views/sheets/preview_sheet/{mod.rs, text_view.rs}`。
- **实现要点**：
  1. 在文本/代码只读预览与源码视图中增加页内查找栏（`⌘F` 唤起、`Enter`/`Shift+Enter` 跳下一个/上一个匹配、显示 `第 X/Y 处`、`Esc` 先关查找栏再关预览窗）。
  2. 增加“自动换行（Word Wrap）”开关与“复制全部内容”按钮（触发 Toast）。
- **验收标准**：纯 Rust 查找引擎单测覆盖中英文大小写不敏感匹配、空查询、无匹配与循环跳转；`Esc` 分层关闭行为有测试覆盖。

---

### Wave 5：零破坏性安全新功能

#### Task V5-5A：目录 / 搜索 / Diff 清单导出（CSV / Markdown）
- **背景**：用户经常需要将某个云盘目录的文件列表、跨云搜索结果或 Folder Diff 差异表发给同事核对或留档。
- **涉及文件**：新增 `crates/domain/src/export.rs`（纯格式化器：RFC 4180 安全 CSV 转义 + Markdown 表格，防 CSV 公式注入如 `=`/`+`/`-`/`@` 开头加单引号转义）、`apps/desktop/src/views/{header.rs, command_search/, folder_diff.rs}`。
- **实现要点**：
  1. 在 Browse 工具栏（更多菜单）、`⌘K` 结果页与 `FolderDiff` 弹窗提供“导出清单（CSV / Markdown）”操作：写入 `0600` 文件至用户选定目录或复制到剪贴板并弹出带“在 Finder 中显示”的 Toast。
  2. **安全规则**：仅导出文件名、相对路径、类型、大小与修改时间，**严禁包含任何凭据、token、本机绝对配置路径**；CSV 严格防公式注入。
- **验收标准**：`crates/domain` 单测覆盖含逗号/引号/换行/中文及 `=CMD()` 公式注入的 CSV 转义与 Markdown 管道符转义；零凭据泄漏。

---

### Wave 6：实机 GUI 验收清零与 v1.1+ 审批门禁

#### Task V5-6A：清零 V3/V4/V5 累计实机 GUI 验收清单（人工/真机必做）
在真实 macOS 桌面环境与真实云盘账号下，逐项观察并更新 `CHANGELOG.md`：
- [ ] **V3-4A 面包屑下拉快切**：点击非当前段 chevron 弹出缓存兄弟目录、跨分支跳转、`Esc`/外部点击关闭。
- [ ] **V4-3B 运行时 RSS 5 阶段采样**：记录冷启动 → 10k 目录 → 预览 5 张大图 → 关闭预览 → 关窗常驻 Dock 的实测 RSS。
- [ ] **V4-4A Preview 2.0 + V5-4B 页内查找**：图片缩放/旋转/同目录 `←`/`→` 切图、Markdown 阅读/源码切换、JSON 美化、文本 `⌘F` 查找、`HomeView` 大文件一键预览。
- [ ] **V4-4B FIFO 传输队列 + V5-2A 带宽限速**：连发 2 个跨云复制观察排队与自动接力、取消排队项、部分失败项“仅重试失败 N 项”、开启 `2 MB/s` 限速观察实时速率受控。
- [ ] **V4-5A/5B 动效与交互**：Toast 堆叠退场与“查看收据”按钮、双主题焦点环清晰度、`⇧⌘C` 复制路径、多选聚合状态栏、`⌘1..⌘8` 切标签。
- [ ] **V4-6A & V5-2B Folder Diff 2.0**：双栏对比两个真实云盘目录（含递归对比取消测试），一键生成单侧安全复制计划并确认同名差异项被安全跳过。
- [ ] **VoiceOver 听觉过一遍（`docs/A11Y_AUDIT.md` 尾项）**：开启 macOS VoiceOver 走一遍侧栏、工具栏、列表与 `⌘K`，确认无无名按钮。

#### Wave 6B：仍待人类新 ADR 审批的写入/范围扩展（⚠️ 未经批准禁止开工）
以下 4 项继续受人工审批门禁保护，待人类在 `docs/DECISIONS.md` 签发对应 ADR 后再立项：
1. **交互式新建文件夹**（复用 W4D `rclone mkdir`）
2. **受控本地文件上传（Local → Cloud）**
3. **跨云复制“保留两者（Keep Both）”冲突策略**
4. **U6 拖拽（DnD）实机 Spike 与本地磁盘浏览位置**
5. **正式品牌名、正式应用图标视觉定稿、公开主页与隐私政策**（Apple 公证与 Google OAuth 生产验证前置）

---

## 4. V5 量化验收总表

| 指标项 | V4 基线（`752292c`） | V5 目标值 | 验收方式 |
| --- | --- | --- | --- |
| 桌面端单文件最大实现行数 | 1,877（`store.rs`） | **≤ 1,200**（全部非测试实现文件） | `find apps/desktop/src ... \| wc -l` |
| 运行时内存 5 阶段 RSS 基线 | 仅单测、无真机采样 | 完整记录 5 阶段 RSS + 关窗常驻显著回落 | `diagnostics` `[运行水位]` 实测 |
| 跨云传输带宽限速 | 不支持 | 支持 5 挡 `--bwlimit` + UI 诚实标注 | adapter 单测 + 实机速率观察 |
| Folder Diff 能力 | 单层对比、无筛选 | 筛选芯片 + 可取消受限递归只读对比 | `domain` + 桌面单测 + 实机验证 |
| 生产力新功能 | 无清单导出 / 无 `⌘F` / 无巡检 | CSV/MD 安全导出 + Preview `⌘F` + 一键巡检 + 内存历史 | 全量单测 + 零公式注入/零落盘断言 |
| 质量门禁 | 993 passed / scaffold PASS | 全部 5 条门禁 100% 绿灯 | `check_scaffold` + fmt + clippy + tests |
