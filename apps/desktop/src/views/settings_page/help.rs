//! Plain-Chinese hover-help copy for every settings item on the 5 pages.
//!
//! Each constant explains what the setting does and, where the item offers
//! choices, what each option changes. The copy lives in one module so the
//! coverage test can verify every item has non-empty guidance.

pub(super) const THEME: &str = "决定界面使用浅色、深色还是随 macOS 系统外观自动切换（默认跟随系统）：跟随系统会随系统深浅色即时变化，并在选项下方显示当前系统解析结果；浅色与深色会固定当前外观并立即生效，无需重启。";

pub(super) const MOTION: &str = "控制页面切换、侧栏、弹层与过渡动画（默认跟随系统）。跟随系统尊重 macOS 的「减弱动态效果」；始终开启保留完整过渡；始终减弱会取消或缩短动画，界面响应更直接，适合对运动敏感时使用。";

pub(super) const ROW_DENSITY: &str = "调整文件列表每行高度（默认舒适）。舒适模式行距宽松易读；紧凑模式在同一屏显示更多条目、减少滚动，适合浏览大文件夹。";

pub(super) const FONT_SIZE: &str = "调整整个界面文字与控件的基础字号（默认 16px）。可在 12px 至 20px 之间按档位选择（12px、13px、14px、15px、16px、17px、18px、20px）；字号越大越易读，但同屏内容更少，修改后立即生效。";

pub(super) const FONT_WEIGHT: &str = "设置界面文字的基础字重（默认常规）。常规最均衡；中等与半粗更醒目，适合大字号或希望更清晰时使用，但密集列表会显得更厚重。";

pub(super) const TEXT_CONTRAST: &str = "调整说明文字、时间戳等次要信息的对比度（默认标准）。柔和更低调但较淡；标准适合大多数场景；清晰会加深次要文字以便阅读，但主次层次更接近。";

pub(super) const DEFAULT_LAYOUT: &str = "设置进入文件浏览时默认使用单栏还是双栏分屏（默认单栏）。单栏视野更宽、操作简单；双栏可并排查看两个位置，便于跨位置对照，也可随时在顶部切换。修改后会立即切换当前浏览布局，并保存为下次启动的默认值。";

pub(super) const STARTUP_PAGE: &str = "选择每次打开 Olyvo 时首先显示的页面（默认首页概览）。首页概览汇总最近文件与状态；恢复上次页面回到上次的浏览位置；文件浏览直接进入文件列表。修改后会在下次打开 Olyvo 时生效，不会立即切换当前页面。";

pub(super) const SHOW_HIDDEN: &str = "控制文件列表是否显示文件名以「.」开头的隐藏文件与文件夹（如 .git、.DS_Store）。开启后会显示但不会自动选中；关闭后列表更整洁。只影响浏览显示，不会修改云端文件。";

pub(super) const SORT_COLUMN: &str = "选择文件列表默认按名称、大小或修改时间排序。名称便于查找；大小便于定位大文件；修改时间便于查看最近变动。修改会应用到当前浏览视图并保存为默认。";

pub(super) const SORT_DIRECTION: &str = "决定排序字段的排列方向。升序按 A → Z 或由小到大；降序按 Z → A 或由新到旧（按修改时间时最新项在前）。与排序字段配合生效。";

pub(super) const BANDWIDTH_LIMIT: &str = "限制 Olyvo 发起的复制任务（跨云复制与同账号复制）占用的网络带宽，避免占满连接；「下载查看」暂不受此限制。不限速最快；选择具体上限会降低复制速度但为其他应用留出带宽，只影响本机 Olyvo 发起的传输，不改变云端账号设置。";

pub(super) const CAPABILITY_PROBE: &str = "开启后，复制前会读取远端服务端能力与哈希支持情况，用于在回执中给出更准确的校验说明。开启更透明但会多一次远端探测、稍慢；关闭可跳过探测直接复制。无论开关如何，Olyvo 都不会覆盖同名文件。";

pub(super) const CAPABILITY_TIMEOUT: &str = "限制单次远端能力与哈希探测的最长等待时间。2 秒更快，但慢速网络可能超时；3 秒（推荐）较均衡；5 秒适合高延迟云盘。超时后按能力未知保守处理，不会放宽安全防线。仅在上方探测开关开启时可用。";

pub(super) const SAFETY_GUARDRAIL: &str = "说明 Olyvo 的写入保护边界（含经批准的受保护例外）：普通复制始终使用 --ignore-existing，仅创建计划内空目录；单层改名只允许同云端同目录且先做实时冲突检查，目录改名在非原子后端会提示风险；编辑写回只允许小文本/代码，先保存本机备份并确认远端基线未变化，失败时保留原文件与备份。所有写入前先记录本机日志；sync、delete、purge、跨云端 move、静默覆盖与 rclone RC 永久禁用，本页设置无法关闭这些限制。";

pub(super) const PROXY_MODE: &str = "控制 Olyvo 调用 rclone 时使用的网络代理方式。使用系统代理会读取 macOS 系统代理设置与例外，未检测到系统代理时自动直连；手动填写会对 HTTP/HTTPS 使用下方填写的代理地址，地址无效时不会保存并按直连处理；关闭（直连）会清除继承的代理变量、始终直连，并在「云盘管理」中停用每个云盘的「使用代理」开关。切换后新发起的 rclone 操作立即按新模式连接。";

pub(super) const PROXY_URL: &str = "填写手动代理地址，需以 http://、https://、socks5:// 或 socks5h:// 开头且不含空格（例如 http://127.0.0.1:7890 或 socks5://127.0.0.1:7890）。仅当代理模式选择「手动填写代理地址」时可编辑并生效；按回车或离开输入框后才保存到本机设置并用于后续 rclone 连接，格式无效时不会保存；留空表示不使用手动代理。";

pub(super) const PROXY_STATUS: &str = "显示当前实际生效的代理状态与保存结果：使用系统代理时列出检测到的系统代理地址，未检测到则说明将直连；手动模式说明地址是否有效（无效时不保存并按直连处理）；直连模式说明「云盘管理」中每个云盘的「使用代理」开关已停用。保存进行中时在此单独标出待保存的目标（保存完成后才生效），保存失败时会提示并恢复为上次保存的设置。";

pub(super) const ENABLE_INDEX: &str = "总开关：默认关闭。开启后只在本机 SQLite 索引库记录已启用云盘的文件名、相对路径、大小与修改时间，供 Cmd+K 快速搜索；绝不读取文件内容、哈希、缩略图或 OCR，不上传任何数据，日志不记录任何查询词或路径，索引库仅当前电脑账户可读写。关闭会立即停止当前扫描并停止更新索引；已建立的索引库可在下方另行清除。";

pub(super) const AUTO_INDEX_REFRESH: &str = "在开启索引后，空闲时按周期自动增量刷新已启用账号的索引；总开关关闭时此项不可更改，所选周期会在开启索引后生效。定时刷新只覆盖已完成首次扫描的已启用账号，新纳入的账号需先点击「立即扫描已启用账号」完成一次扫描。关闭只在手动点击「立即扫描已启用账号」时更新；每 6 / 12 / 24 小时越短索引越新，但会更频繁访问云端并占用少量资源。";

pub(super) const INDEX_STATUS: &str = "显示索引当前状态、已收录文件数、已开启账号数与定时刷新设置，并提供「立即扫描已启用账号」「整理并压缩索引库」「清除本地索引库」。扫描只读取文件名元数据，不读取文件内容、哈希、缩略图或 OCR，日志不记录查询词或路径；整理只压缩本机数据库；清除会物理删除本机 SQLite 索引库（DB / WAL / SHM），不会修改或删除任何云端文件。";

pub(super) const INDEX_ACCOUNTS: &str = "按云盘账号分别决定是否纳入本机文件名索引。打开某账号的开关后，扫描与搜索只覆盖已开启的账号；从未纳入的账号显示「未纳入索引」。关闭只停止该账号的索引更新，不影响其文件浏览或云端数据。总开关关闭或扫描进行中时开关会禁用，并在列表上方说明原因。";

pub(super) const DOWNLOAD_CACHE: &str = "扫描并清理「下载查看」在系统临时目录留下的下载缓存目录。扫描只匹配 Olyvo 自己的缓存目录并自动跳过仍在下载或对应进程存活的目录；确认清理会永久删除这些本机临时文件以释放空间，不会触碰系统其他临时文件或任何云端数据。";

pub(super) const THUMBNAIL_BUDGET: &str = "设置本机缩略图缓存最多可占用的磁盘空间。32 MiB 节省磁盘、64 MiB 推荐、128 MiB 可缓存更多缩略图。预算越小越早淘汰最久未用的缩略图，节省空间；预算越大重复下载更少，但占用更多磁盘。修改即时生效并回收超额缓存。";

pub(super) const THUMBNAIL_STATS: &str = "显示当前已缓存的缩略图数量、实际占用与预算上限。缩略图缓存保存在系统临时目录，仅当前电脑账户可读；清空缩略图缓存只删除本机临时预览图并释放磁盘空间，之后查看时需重新生成或下载，不会删除、移动或修改任何云端文件。";

pub(super) const DATA_DIR: &str = "显示 Olyvo 私有数据目录、本机解析路径，以及按类别展示的磁盘占用可视化：传输历史日志、本机文件名索引、配置与元数据，以及其余文件（设置、更新暂存、备份等，按总计扣除前三类如实计算）。如果无法读取数据目录，会明确提示未能统计，不会显示为 0 B。刷新占用统计只读取本机文件大小；前往「已连接」可管理配置备份与恢复。本面板不会修改任何文件。";

pub(super) const DIAGNOSTICS: &str = "显示 rclone 检测状态与版本、配置备份与恢复状态，并可导出仅含版本、连接状态与计数的排障摘要（不含账号、路径、令牌或查询）。检测到 rclone 时可通过本机 Homebrew 检查更新；检测到 Homebrew 时可安装或升级 rclone，未检测到 Homebrew 时会在面板中直接说明。重新检测会刷新 rclone 状态，刷新备份状态会重新读取配置备份信息。";

pub(super) const AUTO_UPDATE_CHECK: &str = "开启后，Olyvo 启动时会在后台检查是否有新版本，发现新版本后会在「应用设置 → 更新」中提示，不会自动下载或安装；关闭后仅在你点击「检查更新」时联网检查。检查只读取更新清单，不上传任何本地或云端数据。";

pub(super) const UPDATE_PANEL: &str = "查看当前版本并手动检查、下载或安装签名更新。检查只读取经内嵌公钥验证的更新清单；下载后核对 SHA-256；点击「安装并重启」后会先显示确认，确认后才退出并重启，安装会短暂替换 Olyvo.app，启动确认失败会自动恢复旧版本。非 Olyvo.app 开发构建仅支持检查更新，下载与安装已禁用。";

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_setting_item_has_plain_chinese_hover_help() {
        let entries = [
            ("appearance.theme", THEME),
            ("appearance.motion", MOTION),
            ("appearance.row_density", ROW_DENSITY),
            ("appearance.font_size", FONT_SIZE),
            ("appearance.font_weight", FONT_WEIGHT),
            ("appearance.text_contrast", TEXT_CONTRAST),
            ("appearance.default_layout", DEFAULT_LAYOUT),
            ("appearance.startup_page", STARTUP_PAGE),
            ("transfer.show_hidden", SHOW_HIDDEN),
            ("transfer.sort_column", SORT_COLUMN),
            ("transfer.sort_direction", SORT_DIRECTION),
            ("transfer.bandwidth_limit", BANDWIDTH_LIMIT),
            ("transfer.capability_probe", CAPABILITY_PROBE),
            ("transfer.capability_timeout", CAPABILITY_TIMEOUT),
            ("transfer.safety_guardrail", SAFETY_GUARDRAIL),
            ("transfer.proxy_mode", PROXY_MODE),
            ("transfer.proxy_url", PROXY_URL),
            ("transfer.proxy_status", PROXY_STATUS),
            ("indexing.enable", ENABLE_INDEX),
            ("indexing.auto_refresh", AUTO_INDEX_REFRESH),
            ("indexing.status", INDEX_STATUS),
            ("indexing.accounts", INDEX_ACCOUNTS),
            ("storage.download_cache", DOWNLOAD_CACHE),
            ("storage.thumbnail_budget", THUMBNAIL_BUDGET),
            ("storage.thumbnail_stats", THUMBNAIL_STATS),
            ("storage.data_dir", DATA_DIR),
            ("storage.diagnostics", DIAGNOSTICS),
            ("updates.auto_check", AUTO_UPDATE_CHECK),
            ("updates.panel", UPDATE_PANEL),
        ];
        assert_eq!(entries.len(), 29);
        let mut seen = BTreeSet::new();
        for (key, text) in entries {
            assert!(seen.insert(key), "duplicate tooltip key: {key}");
            let trimmed = text.trim();
            assert!(
                trimmed.chars().count() >= 20,
                "{key} tooltip is too short: {trimmed}"
            );
            assert_eq!(trimmed, text, "{key} tooltip has stray whitespace");
            assert!(
                trimmed
                    .chars()
                    .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "{key} tooltip must be plain Chinese"
            );
        }
    }

    #[test]
    fn option_tooltips_name_the_available_choices() {
        use crate::theme::typography::{UiFontSize, UiFontWeight, UiTextContrast};
        assert!(THEME.contains("浅色") && THEME.contains("深色") && THEME.contains("跟随系统"));
        assert!(MOTION.contains("减弱") && MOTION.contains("动画"));
        for size in UiFontSize::ALL {
            assert!(
                FONT_SIZE.contains(size.label()),
                "missing size {}",
                size.label()
            );
        }
        assert!(FONT_SIZE.contains("默认 16px"));
        assert!(FONT_SIZE.contains("12px 至 20px"));
        for name in ["紧凑", "标准", "较大", "特大"] {
            assert!(
                !FONT_SIZE.contains(name),
                "font size help should be numeric only, found {name}"
            );
        }
        for weight in UiFontWeight::ALL {
            assert!(
                FONT_WEIGHT.contains(weight.label()),
                "missing weight {}",
                weight.label()
            );
        }
        for contrast in UiTextContrast::ALL {
            assert!(
                TEXT_CONTRAST.contains(contrast.label()),
                "missing contrast {}",
                contrast.label()
            );
        }
        assert!(DEFAULT_LAYOUT.contains("单栏") && DEFAULT_LAYOUT.contains("双栏"));
        assert!(STARTUP_PAGE.contains("首页概览") && STARTUP_PAGE.contains("文件浏览"));
        assert!(SORT_COLUMN.contains("名称") && SORT_COLUMN.contains("大小"));
        assert!(BANDWIDTH_LIMIT.contains("不限速") && BANDWIDTH_LIMIT.contains("带宽"));
        assert!(BANDWIDTH_LIMIT.contains("复制"));
        assert!(BANDWIDTH_LIMIT.contains("下载查看"));
        assert!(BANDWIDTH_LIMIT.contains("不受"));
        assert!(CAPABILITY_TIMEOUT.contains("2 秒") && CAPABILITY_TIMEOUT.contains("5 秒"));
        assert!(PROXY_MODE.contains("使用系统代理") && PROXY_MODE.contains("关闭（直连）"));
        assert!(PROXY_URL.contains("http://"));
        assert!(PROXY_URL.contains("socks5://"));
        assert!(PROXY_URL.contains("回车"));
        assert!(PROXY_STATUS.contains("保存失败"));
        assert!(PROXY_STATUS.contains("保存完成后才生效"));
        assert!(AUTO_INDEX_REFRESH.contains("6") && AUTO_INDEX_REFRESH.contains("24"));
        assert!(AUTO_INDEX_REFRESH.contains("总开关关闭时此项不可更改"));
        assert!(AUTO_INDEX_REFRESH.contains("首次扫描"));
        assert!(INDEX_ACCOUNTS.contains("未纳入索引"));
        assert!(INDEX_ACCOUNTS.contains("说明原因"));
        assert!(THUMBNAIL_BUDGET.contains("32 MiB") && THUMBNAIL_BUDGET.contains("128 MiB"));
        assert!(AUTO_UPDATE_CHECK.contains("不会自动下载或安装"));
        assert!(AUTO_UPDATE_CHECK.contains("应用设置 → 更新"));
        assert!(UPDATE_PANEL.contains("开发构建仅支持检查更新"));
        assert!(UPDATE_PANEL.contains("下载与安装已禁用"));
        assert!(UPDATE_PANEL.contains("先显示确认"));
        assert!(DATA_DIR.contains("设置、更新暂存、备份"));
        assert!(!DATA_DIR.contains("缩略图缓存"));
        assert!(DATA_DIR.contains("配置备份与恢复"));
        assert!(DIAGNOSTICS.contains("配置备份与恢复"));
        assert!(THUMBNAIL_STATS.contains("系统临时目录"));
        for text in [
            DOWNLOAD_CACHE,
            THUMBNAIL_BUDGET,
            THUMBNAIL_STATS,
            DATA_DIR,
            DIAGNOSTICS,
        ] {
            assert!(!text.contains("回滚"), "internal jargon in {text}");
            assert!(!text.contains("应用独占"), "internal jargon in {text}");
            assert!(
                !text.contains("0700") && !text.contains("0600"),
                "mode jargon in {text}"
            );
        }
    }

    #[test]
    fn appearance_help_copy_states_defaults_and_effective_timing() {
        for text in [
            THEME,
            MOTION,
            ROW_DENSITY,
            FONT_SIZE,
            FONT_WEIGHT,
            TEXT_CONTRAST,
            DEFAULT_LAYOUT,
            STARTUP_PAGE,
        ] {
            assert!(
                text.contains("默认"),
                "appearance help must name its default: {text}"
            );
        }
        assert!(DEFAULT_LAYOUT.contains("立即切换当前浏览布局"));
        assert!(DEFAULT_LAYOUT.contains("下次启动"));
        assert!(STARTUP_PAGE.contains("下次打开 Olyvo 时生效"));
        assert!(STARTUP_PAGE.contains("不会立即切换当前页面"));
    }
    #[test]
    fn safety_guardrail_copy_matches_approved_exceptions_and_permanent_bans() {
        let text = SAFETY_GUARDRAIL;
        assert!(text.contains("经批准的受保护例外"));
        assert!(!text.contains("ADR-0014"));
        assert!(text.contains("改名"));
        assert!(text.contains("写回"));
        assert!(text.contains("备份"));
        assert!(text.contains("本机日志"));
        assert!(text.contains("--ignore-existing"));
        assert!(text.contains("同云端同目录"));
        assert!(text.contains("基线未变化"));
        for banned in [
            "sync",
            "delete",
            "purge",
            "跨云端 move",
            "静默覆盖",
            "rclone RC",
        ] {
            assert!(text.contains(banned), "missing permanent ban: {banned}");
        }
        assert!(!text.contains("不提供"));
        assert!(!text.contains("只读与不覆盖"));
    }
}
