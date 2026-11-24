# Olyvo Agent 后续开发指导手册（V3 — 性能瘦身、视效体验与新功能演进篇）

> **适用对象**：Claude Code、Codex、Cursor、omp/Oh My Pi 及任何自主编码 Agent。  
> **生效基线**：`main` 分支 `37b5a1c`（2026-11-24），工作区 **881 passed / 3 ignored**（开启 `--features keychain-oauth` 时桌面端 345 passed）。  
> **演进定位**：V1 完成了安全/索引/架构收敛，V2 完成了内置 `rclone` 发现、批量复制（6.7x 提速）、孤儿进程清理、无障碍门禁、DMG 打包与第二轮文件瘦身。本手册（V3）聚焦 **打包体积与运行时内存压降、核心传输与索引再提速、界面与动效质感升级、高频交互体验打磨，以及安全可控的新功能扩展**。

---

## 1. 当前量化基线（`37b5a1c`）与核心优化机会

基于 `2026-11-24` 实测数据与源码审计，以下 5 处高杠杆改进点已精确定位：

| 维度 | 当前实测基线（`37b5a1c`） | 根因定位与 V3 目标 |
| --- | --- | --- |
| **打包体积** | `Olyvo.app` **120 MB**（`olyvo-desktop` **35 MB** + 内置 `rclone` **85 MB**）；`.dmg` **47 MB** | 根 `Cargo.toml` 尚无 `[profile.release]` 调优（无 LTO / strip / codegen-units）；`Contents/Resources/licenses` 为 `0B`（缺 `rclone-LICENSE`）。目标：`olyvo-desktop` 压至 **≤ 22 MB**，提供 Full/Lite 双构建模式 |
| **运行时内存** | `ThumbnailStore` 缓存最多 96 张未降采样的 20 MiB 原图；`DirListingCache` 仅按目录数（128）限流、无总条目数上限；Dock 常驻态未回收 SQLite 页缓存与非活跃标签缓存 | 引入缩略图后台降采样（≤320/640 px）+ 磁盘总字节预算（64 MiB）+ 切目录取消旧队列；`DirListingCache` 增加 `MAX_TOTAL_ENTRIES = 50_000`；无窗口常驻态主动 `PRAGMA shrink_memory` |
| **动效体系** | `apps/desktop/src/motion.rs` 顶部仍挂 `#![allow(dead_code)]`，`arc_ease_out()`、`micro_transition()`、`overlay_transition()` 均未接入视图 | 全面接入统一的 `panel_spring` / `arc_ease_out` 动效，严格遵守 `Reduce Motion`，移除 `#![allow(dead_code)]` |
| **核心功能** | 批量复制使用 `--stats=0`，大文件复制无实时 MB/s 与 ETA；浏览目录后的 live listing 尚未回写本地 Catalog | 引入受控 JSON stats 实时字节速率与 ETA；落地“浏览即增量更新索引”闭环 G5 #2 |
| **体验与新功能** | 仅支持纯文件名搜索、无置顶文件夹、无轻提示 Toast、无类型筛选芯片、预览图无缩放旋转 | 落地置顶文件夹、多维度搜索过滤、云盘空间洞察（只读本地聚合）、PreviewSheet 2.0 与全视图键盘一致性 |

---

## 2. 不可违背的红线（V3 延续）

1. **安全与隔离红线不变**：仍严禁 `rclone sync`/`delete`/`purge`/跨 remote `move`/静默覆盖/RC server/触碰用户 `rclone.conf`/裸 stderr 与凭据泄漏。
2. **区分“可直接落地的只读/本地功能”与“需人类 ADR 审批的写入功能”**：
   - Wave 1 ~ Wave 5A（性能、UI/动效、只读搜索过滤、空间洞察、置顶文件夹、预览增强）**不引入新破坏性操作，可直接按序开发**。
   - Wave 5B（新建文件夹入口、本地文件上传、Keep Both 冲突策略、DnD/本地磁盘）**必须先经人类确认新 ADR 后才允许编写代码**。
3. **依赖准入红线**：新增任何直接 Cargo 依赖仍须人类审批。缩略图降采样优先利用 macOS 系统原生 `sips`（零新 crate 依赖），避免引入重型编解码 crate 反向膨胀体积。
4. **每次提交必过 5 条门禁**（`python3` 需 3.11+）：
   ```bash
   python3 scripts/check_scaffold.py
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   cargo test -p olyvo-desktop --features keychain-oauth
   ```

---

## 3. 分波次可执行任务蓝图（Wave 1 → Wave 5）

### Wave 1：打包体积与运行时内存压降（高 ROI 基础设施）

#### Task V3-1A：Release 编译瘦身、双模式 DMG 分发与许可证资产补齐
- **涉及文件**：`Cargo.toml`、`scripts/package_macos.sh`、`docs/DEVELOPMENT.md`。
- **实现要点**：
  1. 在工作区 `Cargo.toml` 增加发布配置（保留完整 panic 信息策略需注意：`panic = "abort"` 会影响 `catch_unwind`，**先验证 `gpui-kit` 与 `rusqlite` 无 `catch_unwind` 依赖**，若不安全则仅启用 `lto = "thin"` + `codegen-units = 1` + `strip = "symbols"` + `opt-level = "s"` 或 `3`）：
     ```toml
     [profile.release]
     lto = "thin"
     codegen-units = 1
     strip = "symbols"
     ```
     对比实测 `opt-level = 3` vs `opt-level = "s"` 的二进制大小与 `benchmark_1m` / `ui_path` 性能，保留“体积显著下降且 1M p95 仍远低于 120 ms”的最优组合。
  2. 在 `scripts/package_macos.sh` 中：
     - 支持 `OLYVO_VARIANT=full|lite`（`full` 内置 `rclone`；`lite` 不内置 `rclone`，产出 ~15–20 MB 轻量包供已装 Homebrew rclone 的用户选用，并在包名明确区分 `Olyvo-<ver>-<arch>-lite.dmg`）；
     - 补全 `rclone-LICENSE` 查找路径（覆盖 Homebrew `/opt/homebrew/Cellar/rclone/*/COPYING` 与 `/opt/homebrew/opt/rclone/COPYING`），消除 `licenses` 目录为空（`0B`）的缺口。
- **验收标准**：实测记录优化前后 `olyvo-desktop`、`Olyvo.app`、`.dmg` 精确字节数与 `benchmark_1m` 耗时；`Contents/Resources/licenses/rclone-LICENSE` 非空；`check_scaffold.py` 与全量测试通过。

#### Task V3-1B：`ThumbnailStore` 后台降采样、总字节预算与切目录取消
- **背景**：当前 `apps/desktop/src/thumbnail_service.rs` 直接缓存最多 96 张未缩放原图（单张上限 20 MiB），既占磁盘又大幅拉高 GPUI 纹理内存；且切走目录或退出 Grid/Gallery 时旧队列仍继续拉取。
- **涉及文件**：`apps/desktop/src/thumbnail_service.rs`、`apps/desktop/src/views/file_list/{grid_view.rs, gallery_view.rs, mod.rs}`、`apps/desktop/src/shell/mod.rs`。
- **实现要点**：
  1. **后台降采样（零新依赖）**：在 macOS 上下载原图到 `0600` 临时文件后，于后台线程调用系统 `/usr/bin/sips -Z 512 --setProperty format jpeg --setProperty formatOptions 82`（非动画 PNG/JPEG/HEIC/WebP 视支持情况，失败则安全保留原图）生成轻量缩略图，随即删除原始大图并确保缩略图文件模式 `0600`。
  2. **双上限 LRU 淘汰**：除 `MAX_CACHED_THUMBNAILS = 96` 外，新增 **`MAX_CACHE_BYTES = 64 * 1024 * 1024`（64 MiB）** 硬上限，按实际文件字节数追踪并在写入后立即淘汰最久未使用项。
  3. **目录切换与视图切换剪枝**：新增 `ThumbnailStore::cancel_outside(active_parent: Option<&CloudPath>)`（或 generation 令牌），当用户离开 Grid/Gallery 视图、切换目录或关闭窗口时，清空 `queue` 中不属于当前可见目录的待拉取任务，避免浪费带宽与内存。
- **验收标准**：新增单测验证总字节预算淘汰、`cancel_outside` 清空非当前目录队列、降采样失败回退安全且不留临时原图、`0700`/`0600` 权限不退化。

#### Task V3-1C：`DirListingCache` 总条目预算与无窗口常驻态内存回收
- **涉及文件**：`apps/desktop/src/listing_cache.rs`、`crates/catalog/src/db.rs`、`apps/desktop/src/catalog_service.rs`、`apps/desktop/src/main.rs`、`apps/desktop/src/store.rs`。
- **实现要点**：
  1. `DirListingCache` 新增 `max_total_entries: usize`（默认 `50_000`），写入大目录时按 LRU 淘汰最旧目录直至总条目数受控（单个目录超过上限时不缓存或截断拒绝缓存，避免把其他热点目录全部挤出）。
  2. 当最后一个窗口关闭（`LIVE_WINDOWS == 0`，应用进入 Dock 常驻态）时，触发一次轻量内存回收：
     - 清空过期 `DirListingCache` 条目；
     - 清理 `ThumbnailStore` 失败记录与非活跃缓存；
     - 在 `Catalog` 空闲只读连接上执行 `PRAGMA shrink_memory;` 归还 SQLite 闲置页缓存。
- **验收标准**：新增 `DirListingCache` 总条目预算单测（写入 6 个 10k 行目录后总条目严格 ≤ 50,000）；实机用 `Activity Monitor` 或 `ps -o rss=` 记录大目录浏览后关闭窗口前后的 RSS 对比。

---

### Wave 2：核心功能深度优化（实时传输反馈与索引新鲜度闭环）

#### Task V3-2A：传输实时字节速率、单文件进度与 ETA（结构化 JSON Stats）
- **背景**：当前 `rclone copy`/`copyto` 传入 `--stats=0`，复制大文件（如 500 MB 视频）时界面只能看到已耗时，看不到实时速率与进度百分比。
- **涉及文件**：`crates/rclone-adapter/src/lib.rs`、`crates/rclone-adapter/src/parse.rs`、`crates/transfer/src/{backend.rs, engine.rs}`、`apps/desktop/src/transfer_service/{mod.rs, worker.rs}`、`apps/desktop/src/views/{transfer_pill.rs, transfers.rs}`。
- **实现要点**：
  1. 在 `rclone-adapter` 复制命令中将 `--stats=0` 升级为 `--stats 1s --stats-one-line --use-json-log --log-level NOTICE`（或解析 `--use-json-log` stderr 中的结构化 `stats` JSON 对象），**仅解析数值字段** `bytes`、`totalBytes`、`speed`、`eta`，其余任意日志行直接丢弃，**严禁将原始 stderr 文本传出 adapter**。
  2. 为解析结果设置严格诚实规则：仅当 `totalBytes > 0` 且处于运行态时展示字节进度条（上限封顶 99%，**校验完成前绝不显示 100%**）；`speed`/`eta` 为 0 或缺失时显示“计算中”，绝不编造数字。
  3. 在 `TransferPill` 与 `TransfersView` 展示实时吞吐（如 `4.2 MB/s · 剩余约 1m 20s`），采用等宽数字（`tnum`）防止数值跳动。
- **验收标准**：adapter 单元测试覆盖正常 JSON stats、非法/混合 stderr 行丢弃（含哨兵文本不泄漏测试）、`bytes == totalBytes` 未校验不报 100%；实机跨云复制 50 MB+ 文件可见 ≥1 Hz 实时速率刷新。

#### Task V3-2B：浏览即刷新索引（Event-Driven Catalog Upsert，闭环 G5 #2）
- **背景**：`docs/PRODUCT.md` G5 #2 要求“浏览某目录后，其本地索引条目在 5 分钟内保持新鲜”。当前浏览产生的 live `lsjson` 结果仅进入内存 `DirListingCache`，未增量写回已启用索引的 `Catalog`。
- **涉及文件**：`crates/catalog/src/scan.rs`（复用或完善目录级 upsert API）、`apps/desktop/src/catalog_service.rs`、`apps/desktop/src/store.rs`。
- **实现要点**：
  1. 仅当 **全局索引已开启 且 当前账号已启用索引 且 不在全盘扫描中** 时，浏览目录成功拿到 live listing 后，向 `CatalogService` 投递异步 `UpsertDirectorySnapshot { account, dir_path, entries, listed_at }`（丢弃式非阻塞，绝不拖慢 Browse）。
  2. 仅更新该目录的直接子项与 `last_listed_at`，删除该目录下已不存在的直接子项，**绝不触碰子目录子树**；未开启索引的账号严格零写入、零建库。
- **验收标准**：新增集成测试验证“浏览目录后立即在 `CatalogReader` 中搜到新增文件、搜不到已删文件”，且未开启索引时 DB 文件仍不存在。

---

### Wave 3：软件界面与动效全面升级

#### Task V3-3A：统一动效系统落地（清理 `motion.rs` 死代码）
- **涉及文件**：`apps/desktop/src/motion.rs`、`apps/desktop/src/shell/{mod.rs, sheets.rs, tab_bar.rs}`、`apps/desktop/src/views/{sidebar.rs, inspector.rs, command_search.rs, transfer_pill.rs}`。
- **实现要点**：
  1. 移除 `motion.rs` 顶部的 `#![allow(dead_code)]`，将 `panel_spring()`、`arc_ease_out()`、`micro_transition()`、`overlay_transition()` 真正接到以下交互：
     - **侧边栏折叠/展开（`⌘\`）**与 **Inspector 详情抽屉滑入/滑出**：使用 `effective_spring(reduce_motion)`（200–220 ms 临界阻尼弹簧，零回弹）；
     - **`⌘K` 命令面板与各 Modal Sheet 进出场**：使用 `overlay_transition(reduce_motion)`（160 ms 轻缩放 + 淡入）；
     - **传输浮标（TransferPill）展开/折叠**与 **TabBar 切换高亮**：使用 `micro_transition(reduce_motion)`（135 ms）。
  2. 严格遵循系统与用户 `MotionPreference::{System, Enabled, Reduced}`：开启减弱动态效果时所有动效时长归零直接切换，零中间帧。
- **验收标准**：`motion.rs` 无 `#![allow(dead_code)]` 且 `cargo clippy -- -D warnings` 全绿；实机验证开启/关闭“减弱动态效果”两套行为均丝滑无卡顿。

#### Task V3-3B：界面视觉精致度、骨架屏与轻提示 Toast 体系
- **涉及文件**：新增 `apps/desktop/src/views/toast.rs`、`apps/desktop/src/views/file_list/{mod.rs, list_view.rs, grid_view.rs}`、`apps/desktop/src/views/header.rs`、`apps/desktop/src/theme/palette.rs`。
- **实现要点**：
  1. **轻量 Toast 反馈系统**：在窗口底部居中/右下角（避让 `TransferPill`）提供自动消失（2.5 s，悬停暂停，可手动关闭，带 AX `accessibility_label`）的非阻塞 Toast，用于“已复制路径”、“已加入剪贴板（⌘V 粘贴复制）”、“目录已刷新”、“诊断摘要已导出并复制”等高频操作反馈。
  2. **骨架屏（Skeleton Rows / Cards）**：目录首次冷加载超过 `SPINNER_DELAY_MS`（300 ms）且无缓存预填时，在 List/Grid 视图渲染与真实行高一致的骨架占位块，替代孤立旋转菊花，消除加载完成时的视觉跳变。
  3. **Browse 快捷筛选芯片（Filter Chips）**：在工具栏/过滤栏旁增加一键筛选芯片（`全部` / `文件夹` / `图片` / `文档` / `视频` / `大文件 >50MB`），纯内存过滤当前目录（零网络请求），与关键字过滤组合生效并支持一键清除。
  4. **应用图标资产管线**：在仓库 `assets/icon/` 沉淀一套简洁现代的矢量源图（SVG）与生成脚本，接入 `scripts/package_macos.sh` 默认 `OLYVO_ICON`，让 `Olyvo.app` 在 Dock、Finder 与 DMG 中拥有高辨识度原生视觉（需人类确认最终配色/图形）。
- **验收标准**：单测覆盖 Filter Chips 组合过滤、Toast 队列/超时逻辑与无名图标按钮门禁；实机观察深色/浅色双主题下对比度 ≥ WCAG AA（4.5:1）。

---

### Wave 4：用户操作体验（UX）精细打磨

#### Task V3-4A：全视图二维键盘导航、面包屑快切与焦点闭环
- **涉及文件**：`apps/desktop/src/session/{pane.rs, reducer.rs}`、`apps/desktop/src/views/file_list/{mod.rs, grid_view.rs, gallery_view.rs, miller_view.rs}`、`apps/desktop/src/views/header.rs`、`apps/desktop/src/shell/sheets.rs`。
- **实现要点**：
  1. **二维网格键盘导航**：在 `CompactGrid` / `LargeGrid` / `Gallery` 视图中支持 `←`/`→`/`↑`/`↓` 按列数精确移动焦点，`Shift + 方向键` 连续多选，`Space` 预览、`Enter` 进入目录、`F2` 重命名与 List 视图完全一致。
  2. **面包屑下拉子目录快切**：点击面包屑中任意祖先目录旁的轻触发区（或右键面包屑），弹出同级目录快切菜单（基于 `DirListingCache` / 已缓存快照），一步跨分支跳转。
  3. **全弹窗焦点回归闭环**：补齐 `docs/A11Y_AUDIT.md` 遗留项——确保 `CopySheet`、`RenameSheet`、`PreviewSheet`、`ReceiptSheet`、`DownloadSheet`、`HelpSheet` 在 `Esc` 关闭后均自动把焦点归还给触发前的活跃 Pane。
- **验收标准**：`session/tests.rs` 新增 Grid 二维方向键移动与多选测试；实机验证 `F2 → Esc → Space → Esc → ⌘K → Esc` 全链路无需鼠标点击。

#### Task V3-4B：置顶文件夹 / 收藏夹（Pinned Folders）
- **涉及文件**：新增 `apps/desktop/src/pinned.rs`、`apps/desktop/src/views/sidebar.rs`、`apps/desktop/src/views/file_list/mod.rs`、`apps/desktop/src/session/{types.rs, commands.rs, reducer.rs}`。
- **实现要点**：
  1. 纯本地 `0600` JSON 文件（`default_data_dir()/pinned_folders.json`）存储用户置顶的 `(CloudPath, 可选自定义别名)`，最多 20 项，零凭据、零网络。
  2. 支持在目录右键菜单、面包屑或 Inspector 一键“置顶到侧边栏”；侧边栏新增可折叠的“常用位置”分区，点击直达对应云盘目录（支持中键或 `⌘+点击` 在新标签页打开）；若对应 remote 已断开则诚实提示并允许一键移除。
- **验收标准**：单测覆盖持久化 `0600` 权限、损坏文件降级容错、去重与上限保护、diagnostics 哨兵测试确保置顶路径不泄漏到诊断导出。

---

### Wave 5：丰富新功能（区分安全直做 vs 需 ADR 审批）

#### 5A：零破坏性、可直接落地的安全新功能

##### Task V3-5A：多维度高级搜索过滤（Desktop `⌘K` + CLI `catalog search`）
- **背景**：`catalog.sqlite3` 的 `entries` 表已包含 `size_bytes`、`modified_at`、`account_id`、`name` 等完整元数据，无需修改表结构即可大幅提升“找得到”的核心体验。
- **涉及文件**：`crates/catalog/src/search.rs`、`apps/desktop/src/views/command_search.rs`、`apps/cli/src/main.rs`。
- **实现要点**：
  1. 在 `SearchOptions` 中扩展可选过滤条件：`account: Option<String>`、`extensions: Vec<String>`（如 `pdf`/`png`/`rs`）、`min_bytes: Option<u64>`、`max_bytes: Option<u64>`、`modified_after: Option<i64>`。
  2. 在 `⌘K` 搜索浮层提供紧凑筛选条（账号下拉、类型芯片、大小预设 `>10MB` / `>100MB`、时间预设 `7天内` / `30天内`），同时支持快捷语法（如 `ext:pdf`、`size:>10mb`、`in:onedrive`）。
  3. `olyvo-cli catalog search` 同步支持 `--ext`、`--min-size`、`--days` 参数。
- **验收标准**：`crates/catalog` 新增过滤组合召回测试，确保仍满足 p95 ≤ 120 ms 且过滤条件不产生 SQL/FTS 注入风险。

##### Task V3-5B：云盘空间洞察（Storage Insights，纯本地索引只读分析）
- **涉及文件**：`crates/catalog/src/insights.rs`（新增，纯只读 `CatalogReader` 聚合查询）、`apps/desktop/src/catalog_service.rs`、`apps/desktop/src/views/home.rs`。
- **实现要点**：
  1. 基于本地已启用索引的数据（零网络请求、不建库），提供三组只读洞察：
     - **文件类型体积占比**（图片 / 视频 / 音频 / 文档 / 压缩包 / 代码 / 其他）——接入 `HomeView` 现有图表区；
     - **全云盘最大文件 Top 20**——点击直接“定位到目录”或“预览”；
     - **跨云同名文件只读检视**（按 `normalized_name` + `size_bytes` 聚合展示可能重复的副本，**严格只读展示，不提供删除/自动去重**，严守 v1 非破坏性承诺）。
  2. 若索引未开启或处于 `partial`/`stale`，界面诚实标注“仅基于当前本地索引快照”。
- **验收标准**：纯只读查询单测（含空库、大库性能 < 50 ms、脱敏 `Debug` 断言）；无任何写入或删除入口。

##### Task V3-5C：PreviewSheet 2.0 预览体验升级
- **涉及文件**：`apps/desktop/src/views/sheets/preview_sheet.rs`、`apps/desktop/src/media_meta.rs`。
- **实现要点**：
  1. **图片交互增强**：支持滚轮/快捷键（`⌘+`/`⌘-`/`⌘0`）缩放、适应窗口 / 1:1 切换、90° 顺逆时针预览旋转（纯视图变换，不修改云端文件），以及同目录内 `←`/`→` 快速切换上一张/下一张图片。
  2. **Markdown / JSON 友好视图**：对 `.md` 文件提供“源码编辑 / 结构化阅读”切换视图；对 `.json` 文件支持一键美化格式化只读预览。
  3. **音视频信息卡**：基于 `media_meta.rs` 展示时长、分辨率/编码提示，并提供醒目的“用 Quick Look 播放（空格）”按钮。
- **验收标准**：单测覆盖目录内前后项切换边界、JSON 格式化容错与 Markdown 解析安全（零外部资源加载）；实机观察缩放与切换流畅度。

---

#### 5B：需人类新 ADR 审批的 v1.1+ 写入/扩展功能（⚠️ 审批门禁，未经批准禁止开工）

以下功能会扩展 Olyvo 的写入边界或产品范围，Agent **在人类于 `docs/DECISIONS.md` 签发新 ADR 前严禁编码**：

| 候选任务 | 能力说明 | 所需安全护栏与审批前提 |
| --- | --- | --- |
| **V3-6A：交互式新建文件夹** | 在 Browse 工具栏与右键菜单开放“新建文件夹” | 复用已合入的 W4D `rclone mkdir`；单段名称校验 + 同名冲突拒绝 + `transfers.jsonl` 审计；需确认是否允许在 `drive.readonly` 账号灰显提示 |
| **V3-6B：受控本地上传（Local → Cloud）** | 支持选择本地文件或拖入文件上传到当前云盘目录 | 必须走「预览 → 确认 → `--ignore-existing` → 逐文件校验收据 → journal 审计」完整流水线；绝不静默覆盖 |
| **V3-6C：跨云“保留两者（Keep Both）”** | 复制遇到同名冲突时，除“跳过”外可选自动追加 ` (1)` 后缀 | 需定义大小写不敏感冲突、多扩展名（`.tar.gz`）命名规则与完整边界测试 |
| **V3-6D：U6 拖拽（DnD）与本地磁盘位置** | 双栏拖拽 3 行文件触发跨云复制弹窗；可选浏览本地目录 | 需先完成 U6 限时 Spike（多选保持、文件夹/空白区命中、Esc 取消）并经人类确认是否纳入 v1.1 |

---

## 4. V3 量化验收仪表盘（Acceptance Scorecard）

V3 各波次完成后，需在 `CHANGELOG.md` 中如实填入以下实测前后对比：

| 指标项 | V2 基线（`37b5a1c`） | V3 目标值 | 验收方式 |
| --- | --- | --- | --- |
| `olyvo-desktop` Release 体积 | 35 MB | **≤ 22 MB** | `ls -lh target/release/olyvo-desktop` |
| `Olyvo.app` / `.dmg`（Full / Lite） | 120 MB / 47 MB | Full 明显下降；Lite `.dmg` **≤ 20 MB** | `scripts/package_macos.sh` |
| 缩略图临时磁盘上限 | 无上限（理论 ~1.9 GB） | **≤ 64 MiB**（降采样 + 字节预算） | 单测 + 实机 Grid 浏览 `du -sh` |
| 大目录浏览后无窗口常驻 RSS | 未基线化 | 记录具体 MB 并验证关闭窗口后显著回落 | `ps -o rss=` 实测 |
| 1M 索引最慢中文 p95 | 69.4 ms | **≤ 120 ms**（调优编译选项后不退化） | `benchmark_1m`（Release） |
| 动效死代码与 Reduce Motion | `motion.rs` 含 `allow(dead_code)` | **0 死代码**，全动效响应系统减弱动态 | `clippy -D warnings` + 实机观察 |
| 新增安全/脱敏回归 | 881 tests | 全量绿灯 + JSON stats / 置顶路径零泄漏 | `cargo test --workspace` + sentinel 测试 |
