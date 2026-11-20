# Olyvo 桌面端前端重构与技术栈升级设计规范（方案 A：Arc 浮岛空间）

- **日期**：2026-11-20
- **状态**：Ready for Owner Approval (Builder Check passed & resolved)
- **目标基线**：`main` `2c92ddc` → **Wave 0 升级后基于 `gpui-kit = "=0.10.0"`**（`gpui-pre = 0.3.12`，默认稳定渲染后端，不启用实验性 `gpui-fast`）+ Rust `1.99.1` + 最新稳定版 workspace 依赖
- **项目规模分类**：**技术栈升级前置（Wave 0）+ 完整桌面前端重构项目（Wave 1+）**——彻底重写 `apps/desktop` 的窗口壳层、视觉主题令牌、动效体系、虚拟化文件列表与异步事件唤醒链路；完整保留全部 8 个 Rust 后端 crate（`domain`、`journal`、`rclone-adapter`、`transfer`、`catalog`、`catalog-rclone`、`credentials`、`oauth`）、`apps/cli` 与桌面端核心业务服务模型。

---

## 1. 意图与背景（Why）

项目已在底层构建了可靠的跨云传输安全引擎、本地防丢日志、SQLite FTS5 + CJK 二元组检索与多云接入能力，但桌面端的使用感受长期不理想。项目所有者在 2026-11-20 的核心反馈为：

> “界面不美观，界面布局很不符合操作逻辑，用起来很麻烦。”

同时明确了期望达到的软件质感参考：**[Ray-lea/Argus](https://github.com/Ray-lea/Argus)**（同栈 Rust + GPUI Kit 的高帧率、低内存、细腻层级与克制交互）与 **[Ciao1019/ArcMD](https://github.com/Ciao1019/ArcMD)**（Arc 风格半透明侧栏空间、圆角浮岛工作区、双栏分屏聚焦环与舒适微动效），并明确希望将底层技术栈同步升级到最新稳定版本（包括 `gpui-kit = 0.10.0`）。

### 现有桌面端核心病灶（基于 `2c92ddc` 源码审计）

1. **8～9 层固定横栏堆叠与空间浪费**：`apps/desktop/src/app.rs` 与 `browse.rs` 在浏览页纵向叠放 `TitleBar`（34px）+ `TabBar` + `Toolbar`（44px）+ `InterruptedBanner` + 面包屑行 + 常驻过滤框 + 表头 + 页脚 + `Transfer Dock` + `StatusBar`，静态边框吃掉约 260–270px（占 600px 最小窗口高度近 45%）。
2. **信息重复与操作绕路**：当前路径重复 4 次，选中数重复 3 次，连接/传输状态重复 2–3 次；侧栏硬编码不可折叠的 7 个扁平路由，启动先落入堆满 6 张卡片的 Home 页而非直接看云盘文件；每行搜索/最近结果常驻 3～4 个文字按钮，视觉嘈杂。
3. **深色模式色彩令牌破裂与对比度 Bug**：`apps/desktop/src/design.rs` 将背景提亮至 `#27272a`，却将 Kit 的 `table`/`list`/`popover` 留在 `#0a0a0a`（死黑抠图），`border`/`muted` 为 `#262626`（比背景更暗导致卡片几乎不可见）；深色主按钮白字配亮青 `#22d3ee` 对比度仅 ~1.67:1（违反 WCAG 4.5:1）。
4. **单文件巨石、Idle 空转轮询与 UI 阻塞 I/O**：`app.rs`（4,777 行）无 `.cached()` 区域隔离；`catalog_poll`（60ms）与 `poll`（500ms）在完全空闲时仍持续唤醒重绘；`open_with_default_app`、`rollback_state()` 与 `settings.txt`/`window.txt` 均在 UI 线程同步 I/O，且配置写入未收紧 `0600`。

---

## 2. 目标、非目标与反目标（Goals / Non-Goals / Anti-Goals）

### 2.1 目标（Goals）
- **Wave 0 技术栈最新化**：在不动业务布局前，先将 `gpui-kit` 从 `=0.9.0` 升级至 `=0.10.0`（2026-11-16），并同步刷新全部已批准的 workspace 直接依赖至最新稳定版本，解决 CVE-2026-111943 并解锁 `0.10.0` 原生能力。
- **方案 A（Arc 浮岛空间）单窗架构**：启用 macOS 原生毛玻璃（`WindowBackgroundAppearance::Blurred`）与透明集成红绿灯，将红绿灯直接融入可折叠 `220px` 半透明侧栏；右侧主工作区收进 `12px` 圆角浮岛卡片（`8px` 呼吸留白、顶部仅保留 **1 条 44px** 统一控制栏）。
- **直觉操作流重构**：只要存在已配置云盘，启动即直接打开上次/首个云盘文件列表；随时按 `⌘K` 呼出居中跨云搜索浮层；悬停文件行才淡入轻量图标操作（打开/复制/详情）；双栏分屏采用 ArcMD 独立浮岛双卡（`10px` 毛玻璃间距 + `2px` 活动焦点描边 + 悬停拖拽条）；传输状态收拢为右下角动态胶囊。
- **Argus 级视觉与字体规范**：后置 `OlyvoRootPlugin` + 线程局部缓存 `Palette::current(cx)` 接管 Light / Dark 全量语义色板，所有组合满足 WCAG ≥ 4.5:1；全局 `tnum` 等宽数字、macOS 原生字体 + `PingFang SC` 回退、`1.4` 紧凑行高；菜单/Tooltip/Popover 严格 `.shadow_none()` + `1px` 细线边框。
- **物理级流畅动效（零闲置帧）**：基于 `gpui-kit 0.10.0` 的 `with_spring`、`gpui_kit::base::motion::{transition, Presence}` 及 0.10.0 显式减弱动效支持（`#3881`），`120–160ms` 微交互、`~200–220ms` 临界阻尼滑入、`250ms` 悬停防抖，静止后发射零帧。
- **低内存、高帧率与零空闲唤醒**：拆解 `app.rs` 为 `.cached()` 区域实体；浏览列表用 GPUI 原生 `uniform_list` + 预计算 `RowDisplayData` 替代 `DataTable` + `EchoTracker`；以零依赖 `std::future::Future` 唤醒桥取代 60ms/500ms 空转轮询；全部阻塞 I/O 移出 UI 线程并收紧 `settings.txt`/`window.txt` 为 `0600`。

### 2.2 非目标（Non-Goals，留待后续独立任务波）
- 不增加删除、移动、重命名、覆盖、`rclone sync` 或本地磁盘上传功能（严格维持 v1 非破坏性只读浏览 + 安全不覆盖复制边界）。
- 不重写或破坏 8 个后端 crate 的架构边界与安全契约，也不扩展 `apps/cli`。
- 不在本轮解决非前端壳层的后端/工程遗留项：
  - `CloudPath` 兼容空格/`+`/`@`/非 ASCII remote 名；
  - 跨配置源互拷（`app/*` 与用户 `~/.config/rclone/rclone.conf` 导入远端之间的复制）；
  - Developer ID 正式签名解决真机 Keychain `-34018`；
  - **R5 脱敏诊断导出**（`docs/TASKS.md` 中尚未立项的独立安全波次，本轮不实现诊断导出器）；
  - 为 GPUI 打自定义叉分支补丁（仅使用上游 `gpui-kit = "=0.10.0"` 标准包）。
- 不实现跨栏拖拽（仍属未来 spike 门控增强）或多窗口模式。

### 2.3 反目标（Anti-Goals）
- 严禁重新引入多层顶栏/工具栏/常驻搜索过滤栏/底部双状态栏。
- 严禁在每个页面重复堆砌 `Alert` 合规警告或"绝不覆盖/不删除"标语（安全策略只集中在复制确认弹窗决策点与明确写操作确认处简洁展示一次）。
- 严禁引入未在批准清单中的**全新种类**直接 Cargo 依赖，或破坏 `scripts/check_scaffold.py` 边界隔离。
- 严禁在未于真实 macOS 窗口下截图观察深/浅双模式效果前宣称 GUI 重构完成。

---

## 3. 候选方案对比与所有者选定（Approaches）

| 方案 | 空间结构 | 核心操作流 | 优劣权衡 | 结论 |
| --- | --- | --- | --- | --- |
| **方案 A · Arc 浮岛空间** | 半透明通栏侧栏承接红绿灯 + `12px` 圆角浮岛卡片 + 双栏分屏双卡 + 右下动态胶囊 | 启动即网盘列表 → 侧栏切云盘 → `⌘K` 全局直达 → 胶囊控传输 | 牺牲 `8px` 外缘间距换取明确的景深层次、呼吸感与 ArcMD 式专注沉浸 | **所有者选定** |
| **方案 B · 极简 Finder+ 工作台** | 贴边 `1px` 细线铺满 + 顶部居中“路径/搜索”双态栏 + `28px` 微状态栏 | 地址栏双态切搜索 → 全铺列表 → 底部展开传输 | 横向空间利用率最高，但贴边细线偏工具感，缺少 Arc 呼吸质感 | 未选用 |
| **方案 C · 双擎云桥工作室** | `56px` 极窄导轨 + 默认双栏 + 中央桥接复制柱 + 底部遥测条 | 左选右放 → 中央按钮一键跨云复制 | 高频跨云搬运极快，但日常单盘找文件时界面偏重 | 未选用 |

---

## 4. Wave 0 — 技术栈与依赖全量升级（独立前置提交）

经实时核查 `crates.io`（2026-11-20），在不引入任何新类别依赖的前提下，将现有已批准工具链与直接依赖升级至最新稳定版，并作为独立可回滚的 **Wave 0** 前置完成、全量跑绿后再启动 Wave 1 界面重塑：

| 依赖项 | 当前版本 | 升级目标（最新稳定版） | 影响评估与验证点 |
| --- | --- | --- | --- |
| **Rust 工具链** | `1.99.1`（`rust-toolchain.toml`） | 保持 `1.99.1` | 仓库已激活 `1.99.1`（高于系统默认 `stable 1.94.1`），`rustfmt`/`clippy` 齐备 |
| **`gpui-kit`** | `=0.9.0` | **`=0.10.0`**（默认后端，非 `gpui-fast`） | 同步升级至 `gpui-pre 0.3.12`；修复 CVE-2026-111943；同步更新 `apps/desktop/Cargo.toml` 与 `scripts/check_scaffold.py` 锁定检查；核查 `0.10.0` 破坏性变更（仅影响 `TextareaMode::Extras` 与 `EditorState::text_gutter_margin`，本项目均未使用）并可直接利用 `#3881` 减弱动效、`Command::highlight_matches`、`SidebarGroup::suffix`、`TableRow::id/hover` |
| **`rusqlite`** | `=0.41.1` | **`=0.43.0`** | 升级内嵌最新版 SQLite；重点验证 `crates/catalog` FTS5 与 `contentless_delete=1` 73 个测试 |
| **`sha2`** | `=0.10.9` | **`=0.11.1`** | 如 `digest 0.11` trait 签名调整，仅微调 `crates/oauth` PKCE S256 哈希调用并保持 68 测试全绿 |
| **`base64`** | `=0.22.1` | **`=0.23.1`** | 验证 `crates/oauth` URL-safe base64 编码兼容性 |
| **`rand`** | `0.9` | **`0.10`**（`0.10.4`） | 如 `rand 0.10` API 有微调，适配 `crates/oauth` 与 `apps/oauth-spike` |
| **其余直接依赖** | `ureq =3.5.2`, `url =2.5.8`, `unicode-normalization =0.1.26`, `security-framework-sys 2.17`, `core-foundation 0.10`, `zeroize 1`, `serde 1`, `serde_json 1` | 保持最新兼容小版本（`cargo update` 刷新 `Cargo.lock`） | 保持全部安全边界与无新直接依赖原则 |

### Wave 0 硬性门控与回退策略
- **Wave 0 验收门槛**：`python3 scripts/check_scaffold.py`、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全部通过，且拉取 `gpui-kit 0.10.0` 后第一时间核实 `Root::register_plugin`、`WindowState::style`、`WindowBackgroundAppearance::Blurred`、`with_spring` 与 `gpui_kit::base::motion` 的精确签名，再进入 Wave 1。
- **兼容性安全阀**：若某后端 crate 的主/次版本（如 `rusqlite 0.43` 或 `sha2 0.11`）存在阻塞性生态冲突（如传递依赖无法解析），保留该 crate 的最高兼容稳定版并在 `docs/DECISIONS.md` 诚实记录，不拖慢整体重构。
- **ADR 同步**：在 `docs/DECISIONS.md` 为 ADR-0001 与 ADR-0008 追加 2026-11-20 升级记录。

---

## 5. 详细架构与交互设计（方案 A）

### 5.1 窗口选项与后置根插件（`main.rs` + `theme/root_plugin.rs`）

1. **窗口创建（`apps/desktop/src/main.rs`）**：
   - 保持 `gpui_kit::application().with_assets(assets::AllAssets)`、`gpui_kit::init(cx)` 与 `gpui_kit::open_window(...)`（满足 `scripts/check_scaffold.py`）。
   - `WindowOptions` 配置：
     - `window_background: WindowBackgroundAppearance::Blurred`（启用 macOS 原生毛玻璃底层）
     - `titlebar: Some(TitlebarOptions { title: Some("Olyvo".into()), appears_transparent: true, traffic_light_position: Some(point(px(14.), px(14.))) })`
     - `app_owns_titlebar_drag: true`
     - `window_min_size: Some(size(px(960.), px(600.)))`，默认 `1180×760`。
2. **后置 `OlyvoRootPlugin`（`theme/root_plugin.rs`）**：
   - 必须在 `gpui_kit::init(cx)` **之后**调用 `gpui_kit::base::Root::register_plugin::<OlyvoRootPlugin>(cx, OlyvoRootPlugin::new)`。
   - **原理**：`gpui_component` 注册的 `WindowState` 插件会在 `Root::render` 的 `style` 阶段强制把根表面涂成不透明的 `cx.theme().tokens.background`（遮死毛玻璃）。将 `OlyvoRootPlugin` 注册在后，使其 `prepare` 与 `style` 在 `WindowState` 之后运行：
     - `style`：将根表面设为 `.bg(gpui_kit::transparent_black())` 透出 macOS `Blurred` 毛玻璃（同时保留 `theme.tokens.background` 供内部弹出层使用），设置 `line_height(relative(1.4))` 替代默认 `1.618`，并安装系统字体栈 + `PingFang SC` 中文字体回退。
     - `prepare`：同步系统外观（`cx.observe_window_appearance`）与 `rem_size = 16px`（所有业务文字显式使用 `13px` 正文 / `11-12px` 元信息 / `15px` 标题，不改变 Kit 内部尺寸基数）。

### 5.2 色彩系统与 WCAG 对比度修复（`theme/palette.rs`）

建立线程局部缓存 `Palette::current(cx)`（以 `(ThemeMode, accent)` 为键，零每帧分配），并在启动及每次主题切换时通过 `Theme::update(cx, |theme| ...)` 同步 Kit 全部底层色板（`table`、`list`、`popover`、`border`、`muted`、`accent`、`button_primary`、`list.highlight.foreground` 等），彻底消除 `#0a0a0a` 死黑抠图感：

| 语义角色 | 深色毛玻璃模式（Dark Vibrant） | 浅色毛玻璃模式（Light Vibrant） | 说明与对比度约束 |
| --- | --- | --- | --- |
| 窗口根表面 | `transparent`（`Blurred` 底层） | `transparent`（`Blurred` 底层） | 透出系统桌面模糊质感 |
| 侧栏半透明底 | `rgba(24, 25, 30, 0.56)` | `rgba(238, 241, 246, 0.64)` | 与浮岛主卡形成柔和景深对比 |
| 侧栏选中项 | `rgba(255, 255, 255, 0.10)` | `rgba(15, 23, 42, 0.08)` | 柔和玻璃选中胶囊 |
| 浮岛主卡片面 | `#1b1c20`（不透明） | `#ffffff`（不透明） | 保证文件列表文字锐利高对比 |
| 抬升/表头/弹窗面 | `#23252b` | `#f6f7f9` | 清晰分层，消除原 `#262626` 倒挂 |
| 行悬停 / 行选中 | `rgba(255,255,255,0.055)` / `rgba(34,211,238,0.14)` | `rgba(15,23,42,0.045)` / `rgba(14,116,144,0.11)` | 统一青色系选中反馈 |
| 1px 细线边框 | `rgba(255, 255, 255, 0.085)` | `rgba(15, 23, 42, 0.09)` | 强边框 `0.15` / `0.16` |
| 主文字 / 次文字 / 弱文字 | `#f4f4f5` / `#a1a1aa` / `#71717a` | `#18181b` / `#52525b` / `#71717a` | 远超 WCAG 4.5:1 |
| 品牌主按钮填充 & 前景 | `#22d3ee` + **`#09090b`**（>11:1） | `#0e7490` + **`#ffffff`**（>5.3:1） | **彻底修复原白字亮青 1.67:1 不可读缺陷** |
| 状态色（已校验 / 冲突 / 失败） | `#34d399` / `#fbbf24` / `#fb7185` | `#047857` / `#b45309` / `#dc2626` | 状态必配图标或文字，不单靠颜色 |

阴影纪律：菜单、Tooltip、Popover 统一 `.shadow_none()` + `1px` 细线边框；环境阴影（注意 GPUI blur shader 取常规 CSS 模糊半径一半，如 `blur_radius: px(10.)`）仅用于浮岛主卡与带 scrim 遮罩的弹窗。

### 5.3 空间解剖与核心交互流（含 Builder Check 全部闭环决策）

```
┌──────────────────────────────────────────────────────────────────────────────┐
│ Sidebar 220px (半透明毛玻璃，可 ⌘\ 收起)   │ 8px Arc 呼吸留白               │
│  ● ● ●  (原生红绿灯融入左上 14,14)    [◧] │ ┌──────────────────────────────┐ │
│  [ 🔍 跨云搜文件…               ⌘K ]     │ │ 44px 统一顶栏 (可拖拽移动窗口)  │ │
│                                            │ │ ‹ ›  Google Drive / 设计稿   │ │
│  我的云盘                              [+] │ │           [⌘F] [↻] [双栏] [ℹ] │ │
│   ● 个人 Google Drive               (绿点) │ ├──────────────────────────────┤ │
│   ● 工作 OneDrive                   (绿点) │ │ 名称          大小    修改时间 │ │
│   ● 家用 NAS · WebDAV               (灰点) │ │ 📁 原型稿      —    今天 14:20 │ │
│   ● 归档存储 · SFTP                 (灰点) │ │ 📄 路线图.pdf 14.8 MB [↗][⧉][ℹ]│ │
│                                            │ │ ... (uniform_list 虚拟滚动)  │ │
│  视图                                      │ │                              │ │
│   ◷ 最近文件                               │ │           ┌────────────────┐ │ │
│   ⇅ 传输历史                               │ │           │ ● 复制 68% 展开 │ │ │
│  ────────────────────────────────────────  │ │           └────────────────┘ │ │
│  [ + 添加网盘 ]        任务 0      [ ⚙ ]   │ └──────────────────────────────┘ │
└──────────────────────────────────────────────────────────────────────────────┘
```

#### 1. 启动探测策略、云盘可见性与欢迎页门控（Builder Check #1 决策）
- **欢迎页显示条件**：仅当三类配置源（OAuth 托管、`app-owned rclone.conf`、`imported` 用户配置）中**已配置云盘总数为 0**，或 `rclone` 缺失/版本低于 `>=1.76.0` 时，才在浮岛工作区展示克制居中引导卡（提供 `+ 添加网盘` 或 `rclone` 安装指引）。
- **所有已配置云盘立即可见 + 诚实探测状态**：修复现版 `ConfigSinkEffect::RefreshRemotes` 因未探测导致 `verified_app_owned` 为空从而被 `SessionState::visible_remotes()` 隐藏的缺陷。所有已发现的 app-owned 与 imported 远端启动即以 `ProbeStatus::Unprobed`（**中性灰色点，绝不伪造绿色“已在线”**）出现在侧栏。
- **按需/首屏惰性探测**：当存在 ≥1 个已配置云盘时，启动直接自动进入上次访问（或首个已配置）云盘的 Browse 列表；该盘的首屏目录列举（`lsjson --max-depth 1`）同时充当其实时探测——成功即转绿点，鉴权或网络失败转琥珀/错误态；侧栏其余云盘保持灰点待探测状态，用户点击切换到该盘或点击刷新时才发起探测，避免启动瞬间对多个外部云端发起并发连接风暴。

#### 2. 非 OAuth 云盘的协议色彩与友好名称（Builder Check #5 决策）
- **OAuth 托管账号**（`olyvo_{google,onedrive,dropbox}_*`）：继续由 `accounts_model` 解析精确协议色点与显示名。
- **App-owned 通用配置远端**（通过内置 71 协议表单创建/更新）：在 Olyvo 数据目录维护一个极简非敏感伴生文件 `remotes_meta.json`（权限 `0600`，复用已有 `serde_json`，零新依赖），仅记录 `(remote_name -> backend_type, optional friendly_label)`——**严禁存入任何密码、Token、URL 凭据或参数**，并在创建、更新、回滚与删除时同步更新。借此，WebDAV/S3/SFTP/NAS 均可在侧栏展示清晰协议圆点与友好名。
- **用户导入远端（Imported）**：严格遵守 ADR-0012，绝不读取 `~/.config/rclone/rclone.conf`；侧栏使用沉稳中性灰蓝圆点 + raw remote 名称，Tooltip 标注 `已导入的 rclone 远端`。

#### 3. 取消顶部浏览器 TabBar，聚焦 Arc 单窗空间
- 移除 M52/M53 引入的顶部 `TabBar` 与多标签控件池（`OlyvoApp::controls`），释放宝贵垂直空间与内存。多处目录对比由 ArcMD 双栏分屏承载。
- 侧栏精简为：`⌘K` 搜索入口 + `我的云盘`（可使用 GPUI Kit 0.10.0 `SidebarGroup::suffix` 放 `[+]` 添加图标）+ 辅助视图 `最近文件`、`传输历史` + 底部单行操作区（`+ 添加网盘`、任务徽标、`⚙` 设置）。

#### 4. 浮岛工作区、统一 44px 顶栏与 ArcMD 双栏分屏
- 外围 `p(px(8.))`（侧栏展开时 `pl(px(0.))`），卡片圆角 `12px` + `1px` 边框 + `1px` 顶部内高光；顶栏空白区为 `WindowControlArea::Drag`，双击最大化/还原。
- 顶栏左区：侧栏折叠时的 `76px` 红绿灯让位区与展开按钮 + `‹`/`›` 历史导航 + 可点击面包屑。
- 顶栏右区：可折叠 `⌘F` 过滤胶囊（未激活为放大镜图标，激活后平滑展开 `180px` 输入框，`Esc` 清空收起）+ `⌘R` 刷新 + `双栏对比` + `详情 ⌘I`。
- **双栏分屏**：主区域切换为**两张独立 `12px` 圆角浮岛卡片**，中间 `10px` 透底分隔槽（内置悬停显隐拖拽条，最小宽度 `320px`，双击回弹 `50/50`）。活动卡片带 `2px` 品牌青色焦点描边，每张卡片自有 `40px` 紧凑顶栏（网盘选择器 + 面包屑 + 过滤/刷新），且活动卡片顶栏右侧直接放高对比 **`复制到对侧 →`** 主按钮 + `退出双栏` + `详情`，无额外横栏。

#### 5. 虚拟化文件列表与悬停微操作（`views/file_list.rs`）
- 以 GPUI `uniform_list` 彻底替代 `DataTable` + `EchoTracker`，直接从 `SessionState` 读取多选状态。
- 目录/排序/过滤变更时预计算 `Vec<RowDisplayData>`（含 `SharedString`、格式化大小 `tnum`、短时间 `tnum`、图标类型），渲染帧零字符串/时间分配。
- `36px` 默认舒适行高（设置可切换 `28px` 紧凑），`TextOverflow::TruncateMiddle` 保留文件扩展名，`250ms` 悬停滞留后才显示完整路径 Tooltip。
- `group()` + `group_hover()` 在悬停或选中行右侧平滑淡入 3 个图标按钮：`打开/进入`、`复制到…`、`详情`。
- 完整键盘操作：单击、`Cmd` 多选、`Shift` 连选、`Cmd+A`、方向键与 `Shift+导航`、`Enter`、`Backspace`、首字母跳转、`Cmd+Shift+C`、`Cmd+C`/`Cmd+V`。

#### 6. 右侧滑入详情抽屉（`views/inspector.rs`）
- `280px` 宽（默认关闭 `0px`，`⌘I` 触发 `200ms` 弹簧滑入），展示摘要卡片、类型/大小/时间/路径、M35 探测的真实校验能力等级、快捷操作按钮，及默认折叠的 `技术信息`。

#### 7. `⌘K` 全局跨云搜索浮层（`views/command_search.rs`）
- 居中的 `640px` 模态面板（可基于 GPUI Kit 0.10.0 `Command` 的 `highlight_matches` 或统一自定义列表实现关键字高亮）。
- 严格遵守本地索引默认关闭契约：未开启时浮层内展示诚实隐私说明与一键启用；开启后对接双线程 `CatalogService`（150ms 防抖、过期 `SearchRequestId` 丢弃），按云盘分组展示结果与 `stale`/`partial`/`truncated` 状态，任何行操作（定位/打开/复制）前必先实时列举父目录校对。
- 关闭或跳转弹窗前显式清除输入焦点，防止 macOS 中文拼音输入法候选框残留。

#### 8. 传输历史主视图、右下角动态胶囊与诚实回执（`views/transfers.rs` + `views/transfer_pill.rs` + `views/sheets/receipt_sheet.rs`）（Builder Check #3 决策）
- **传输历史视图 `views/transfers.rs`**：作为与 `views/recent.rs` 并列的浮岛内缓存主视图（替代旧 `transfers.rs`），点击侧栏 `传输历史` 即可查看。
- **诚实回执与日志边界**：不改动 `crates/journal` 持久化格式。**当次会话内存任务**（`TransferService` 持有，上限 16）可打开完整逐文件 `TransferReceipt` 弹窗（`copied — unverified`、`verified — size`、`verified — SHA-256`、`skipped — same name`、`failed — reason` + 部分产物清单）；**历史会话由 `transfers.jsonl` 加载的记录**诚实展示摘要状态、项数、问题路径与 `重试`（重新进入 `copy_sheet.rs` 确认）。
- **右下角动态胶囊 `views/transfer_pill.rs`**：空闲且无未读中断任务时自动隐身；运行中、刚完成或启动发现崩溃 `Interrupted` 任务时自动浮现（`36px` 胶囊 ↔ `380px` 展开卡）。验证前最高 99%，取消需等待子进程 kill+reap 后才显示 `已取消`。

#### 9. 两步式安全复制确认弹窗与轻量按需弹窗（`views/sheets/`）（Builder Check #2 & #4 决策）
- **`copy_sheet.rs`（合并替代原 `copy_plan.rs` + `destination_picker.rs`）**：
  - **两步一体化状态机**：
    - 当从**双栏模式**发起复制时，默认跳过第一步，直接预填对侧云盘与当前目录进入**第二步：规划与审批**（顶部仍留 `更改目标` 链接可回退选目录）；
    - 当从**单栏悬停、`⌘K` 搜索、`最近文件`、`详情面板` 或 `Cmd+Shift+C`** 发起复制时，先进入**第一步：选择兼容目标云盘与目录**（自动按 `source.is_app_owned() == dest.is_app_owned()` 过滤可写目标，并诚实提示跨配置源暂不支持的原因），选定文件夹后进入第二步执行 `plan_remote_with_client`。
  - **第二步（纯审批界面）**：展示逐文件/空目录展开摘要与同名冲突数、**唯一一处**简洁安全策略提示（“默认跳过同名文件 · 绝不覆盖或删除”）、M35 探测得到的校验等级，确认后交给 `TransferService` 后台运行（关闭弹窗绝不中断任务）。
- **`add_cloud_sheet.rs`**：分段式抽屉（`快捷连接 OAuth` | `全部 71 种协议 (rclone)` | `已连接与回滚`），保留 Keychain `probe_write` 门控与 ADR-0012 全量暴露确认/掩码/回滚机制。
- **`download_sheet.rs`**：复用 `DownloadService`（`0700` 临时目录 + kill/reap 取消 + 后台 `open`）。
- **`settings_sheet.rs`**：外观（跟随系统/深色/浅色 + 舒适/紧凑行高）、索引与隐私（开关/扫描/一键物理删库清空）、基础诊断信息（rclone 二进制路径与版本、数据目录路径、应用隔离配置回滚状态）。**本轮不包含未立项的 R5 脱敏诊断导出按钮（已明确延后至独立 R5 任务）**。
- **`help_sheet.rs`**：由真实快捷键注册表生成（修正原 `help.rs` 仍写着"Cmd-K 即将支持"的过时描述）。

---

## 6. 动效、零空闲唤醒与模块化架构

### 6.1 动效规范（`motion.rs`）
- **临界阻尼弹簧**：侧栏折叠、Inspector 滑入、传输胶囊展开使用 `with_spring` + `SpringConfig::new(380.0, 32.0, 1.0)`（约 200–220ms 稳态收敛，无反弹晃动）。
- **曲线过渡（`gpui_kit::base::motion::{transition, Presence}`）**：行按钮显隐/切换/聚焦框 `135ms` `ease_out(0.22, 1.0, 0.36, 1.0)`；`⌘K` 搜索与确认弹窗 `160ms`；Tooltip/预览防抖 `250ms`；刷新图标按 `Instant` 执行一次性旋转并停在 `Pose::REST`（静止后 0 帧重绘）。
- **减弱动态效果**：全部辅助函数检查 `cx.reduce_motion()`（含 GPUI Kit `0.10.0` 新增显式减弱动效偏好），开启时直接跳变至终态。

### 6.2 零空闲唤醒与零 UI 阻塞
- **零依赖异步信号桥（`async_signal.rs`）**：约 35 行纯 `std` 的 `SignalSender` / `AsyncSignal`（`Arc<(AtomicBool, Mutex<Option<Waker>>)>` 实现 `Future<Output = ()>`）。`TransferService`、`CatalogService`、`DownloadService` 保持现有 `mpsc` 与单元测试，仅在发事件时触发 `signal.notify()`；`OlyvoApp` 用 `cx.spawn` 挂起等待，**仅在有活跃传输/下载任务时才开启 1 秒已耗时刷新定时器**，彻底消灭空闲时每秒 16.6 次的无效轮询。
- **6 个 `.cached()` 区域实体**：`SidebarView`、`WorkspaceHeaderView`、`FileListView`（左右各自独立）、`RecentView`、`TransfersView`、`InspectorView`、`TransferPillView`。
- **消除全部 UI 线程同步 I/O**：`open_with_default_app`（`Command::new("open")`）、`rollback_state()` 目录扫描、`settings.txt`/`window.txt` 写入全部移至后台线程执行；配置写入通过 `olyvo_journal::ensure_data_dir()` + `ensure_private_file_mode()` 强制锁定 `0600`（闭合遗留 F4/G-DATA 缺口）。

### 6.3 源码模块收敛与测试迁移
- **保留模型与服务**：`session.rs`、`store.rs`、`transfer_service.rs`、`catalog_service.rs`、`download_service.rs`、`rclone_backend.rs`、`app_owned_config.rs`、`account_gateway.rs`、`accounts_model.rs`、`backend_config_model.rs`、`search_model.rs`、`index_model.rs`、`recent_model.rs`、`download_model.rs`、`setup_model.rs`、`receipt.rs`、`feedback.rs`、`onboarding_service.rs`、`settings.rs`。
- **全新桌面表现层**：
  - `theme/{mod.rs, palette.rs, root_plugin.rs}`
  - `motion.rs`、`async_signal.rs`
  - `shell/mod.rs`（薄根壳层 + 动作路由 + 弹窗宿主）
  - `views/{mod.rs, sidebar.rs, header.rs, file_list.rs, recent.rs, transfers.rs, inspector.rs, transfer_pill.rs, command_search.rs}`
  - `views/sheets/{mod.rs, copy_sheet.rs, add_cloud_sheet.rs, settings_sheet.rs, download_sheet.rs, receipt_sheet.rs, help_sheet.rs}`
- **`session.rs` 迁移**：保留 `Route` 解析以兼容旧 `window.txt`（若读到 `Home`/`Search`/`Accounts`/`Settings`，自动平滑映射到 `Browse` + 打开对应浮层），精简移除多标签 `TabBar` 逻辑与多标签专用测试，并补充单窗浮岛状态、折叠侧栏、过滤框显隐与两步复制流的状态机单元测试。

---

## 7. 验证标准与真机验收清单

1. **自动化门禁（Wave 0 与 Wave 1+ 各自必过）**：
   - `python3 scripts/check_scaffold.py` PASS
   - `cargo fmt --all -- --check` PASS
   - `cargo clippy --workspace --all-targets -- -D warnings` PASS
   - `cargo test --workspace` PASS（含新增 WCAG ≥ 4.5 对比度断言、`Reduce Motion` 测试、`RowDisplayData` 快照测试、`settings.txt`/`window.txt` `0600` 权限测试、`remotes_meta.json` 无凭据约束测试与哨兵 Token 脱敏测试）
   - 含 `gpui_kit::*` glob 导入的模块，单元测试独立放于显式导入子模块，防止 `#[test]` 被 GPUI 宏遮蔽。
2. **真实 macOS GUI 截图验收（深色毛玻璃 + 浅色毛玻璃双模式必测）**：
   - 首屏毛玻璃侧栏集成红绿灯 + 圆角浮岛文件列表（含无账号欢迎态与有账号直达态）；
   - 侧栏 `⌘\` 折叠/展开与 `⌘F` 页内过滤平滑过渡；
   - 万行虚拟滚动流畅度与悬停行动作胶囊显隐；
   - ArcMD 双栏分屏、活动焦点环与中间分割拖拽条；
   - `⌘K` 全局跨云搜索 + 中文拼音 IME 输入切换至复制弹窗无候选窗残留；
   - `⌘I` 右侧详情抽屉与两步式安全复制弹窗；
   - 右下角动态传输胶囊（运行/中断/取消 reap/回执弹窗）、`最近文件`、`传输历史`、`+ 添加网盘`（71 协议搜索与掩码确认）及 `⚙ 设置` 深浅切换。

---

## 8. 留给实现者决定的细节（Left to Builder）
- `RowDisplayData` 与视图实体的内部字段命名、子组件拆分粒度；
- 弹窗内部间距 ±2px 微调（前提是不降低对比度、字号层级与核心交互流）；
- 是否在根 `Cargo.toml` 合理配置 `[profile.dev.package."*"] opt-level = 2` 以保障开发调试期帧率流畅（不新增任何依赖）。

---

## 9. 我方为您代作的决策摘要（请一并确认）

1. **Wave 0 率先将 `gpui-kit` 升至 `=0.10.0` 并刷新全量工作区依赖到最新稳定版**：采用默认稳定后端（不启用实验性 `gpui-fast`），先单独验证通过再改 UI 壳层，控制风险且同步修复 CVE-2026-111943。
2. **启动探测与欢迎页策略**：只要存在任意已配置云盘，启动即直接打开首个/上次云盘列表并借其列举完成实时探测（其余侧栏云盘先灰点显示“待探测”，点击时再探测）；仅 0 个云盘或 rclone 异常时展示欢迎页。
3. **非双栏下的复制路径与 App-owned 协议显示**：保留流畅的目标选择器——将目标选择整合进 `copy_sheet.rs` 的第一步（双栏模式自动跳过直接预填对侧）；在数据目录增设 `0600` 无凭据 `remotes_meta.json` 让自建 WebDAV/S3 等远端也拥有协议色点与友好名。
4. **移除多标签 TabBar、保留独立 `传输历史` 视图、延后 R5 诊断导出**：避免顶栏臃肿并保持极薄单窗；历史记录诚实区分内存当次精细回执与日志摘要；未开工的 R5 脱敏诊断导出移出本轮设置弹窗，保持重构聚焦。
5. **文档与 ADR 同步**：随实施落地同步更新 `docs/DECISIONS.md`、`docs/DESIGN.md`、`docs/TASKS.md` 与 `CHANGELOG.md`。
