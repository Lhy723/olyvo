//! Static, implemented actions for the `⌘K >` command palette.
//!
//! This module is deliberately pure: it owns the searchable catalogue and
//! keyboard selection helpers, but no I/O, preferences or GPUI entities.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommandAction {
    ToggleTheme,
    ToggleRowDensity,
    NewTab,
    ReopenClosedTab,
    ComparePanes,
    CompareSelectedFiles,
    GoToPath,
    ExportDirectoryCsv,
    ClearThumbnailCache,
    RecheckAccounts,
    OpenSettings,
    OpenAddCloud,
    ExportDiagnostics,
    CompactIndex,
}

impl CommandAction {
    /// Every action exposed by `⌘K >`. Each one is wired to real behaviour in
    /// `shell::command_actions`; nothing may be listed here before it works.
    pub(crate) const ALL: [Self; 14] = [
        Self::ToggleTheme,
        Self::ToggleRowDensity,
        Self::NewTab,
        Self::ReopenClosedTab,
        Self::ComparePanes,
        Self::CompareSelectedFiles,
        Self::GoToPath,
        Self::ExportDirectoryCsv,
        Self::ClearThumbnailCache,
        Self::RecheckAccounts,
        Self::OpenSettings,
        Self::OpenAddCloud,
        Self::ExportDiagnostics,
        Self::CompactIndex,
    ];

    pub(crate) fn spec(self) -> &'static CommandActionSpec {
        COMMAND_ACTION_SPECS
            .iter()
            .find(|spec| spec.action == self)
            .expect("every command action has a static specification")
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CommandActionSpec {
    pub action: CommandAction,
    pub title: &'static str,
    pub description: &'static str,
    /// Human-facing English name shown beside the Chinese title.
    pub english_title: &'static str,
    pub english: &'static str,
    /// Curated Chinese aliases and pinyin initials keep matching dependency-free.
    pub aliases: &'static str,
}

const COMMAND_ACTION_SPECS: [CommandActionSpec; 14] = [
    CommandActionSpec {
        action: CommandAction::ToggleTheme,
        title: "切换深色/浅色主题",
        description: "在深色与浅色外观之间切换",
        english_title: "Toggle Theme",
        english: "toggle dark light theme appearance",
        aliases: "主题 深浅 暗色 亮色 外观 qhsqszt qhqszt qszt",
    },
    CommandActionSpec {
        action: CommandAction::ToggleRowDensity,
        title: "切换舒适/紧凑行高",
        description: "在舒适与紧凑列表密度之间切换",
        english_title: "Toggle Row Density",
        english: "toggle comfortable compact row height density",
        aliases: "行高 密度 列表 qhssjchg hg hgld",
    },
    CommandActionSpec {
        action: CommandAction::NewTab,
        title: "新建标签页",
        description: "打开一个新的工作标签",
        english_title: "New Tab",
        english: "new tab",
        aliases: "新标签 标签 xjbq xj bq",
    },
    CommandActionSpec {
        action: CommandAction::ReopenClosedTab,
        title: "恢复刚关闭的标签页",
        description: "恢复最近一次关闭的标签",
        english_title: "Reopen Closed Tab",
        english: "reopen restore closed tab",
        aliases: "恢复标签 重新打开标签 hfgb bq hf gb bq",
    },
    CommandActionSpec {
        action: CommandAction::ComparePanes,
        title: "对比两栏目录",
        description: "只读比较左右两栏当前目录",
        english_title: "Compare Two Panes",
        english: "compare two pane folders directory diff",
        aliases: "双栏对比 比较两侧 dbll db ll ml",
    },
    CommandActionSpec {
        action: CommandAction::CompareSelectedFiles,
        title: "对比所选两文件",
        description: "只读并排对比左右两栏各选中的一个文件",
        english_title: "Compare Selected Files",
        english: "compare two selected files side by side",
        aliases: "对比文件 对比两文件 dbsxwj wjdb",
    },
    CommandActionSpec {
        action: CommandAction::GoToPath,
        title: "跳转到路径",
        description: "输入 remote:path 直接跳转（⇧⌘G）",
        english_title: "Go to Path",
        english: "go to path jump location",
        aliases: "跳转路径 前往路径 tzlj qwlj gopath",
    },
    CommandActionSpec {
        action: CommandAction::ExportDirectoryCsv,
        title: "导出当前目录清单（CSV）",
        description: "把当前目录的可见列表另存为新的 CSV 文件",
        english_title: "Export Directory CSV",
        english: "export current directory listing csv",
        aliases: "导出清单 目录清单 dcdqdc dqdc dqcsv csv",
    },
    CommandActionSpec {
        action: CommandAction::ClearThumbnailCache,
        title: "清空缩略图缓存",
        description: "删除本机临时缩略图文件并释放占用空间",
        english_title: "Clear Thumbnail Cache",
        // "cached thumbnails" keeps `thumbnail`/`cache`/`clear` searchable
        // without the bare `t h m e` run that would make the theme query
        // `ThMe` also claim this command.
        english: "clear cached thumbnails",
        aliases: "缩略图缓存 清空缓存 sltthc sltt qkhc",
    },
    CommandActionSpec {
        action: CommandAction::RecheckAccounts,
        title: "全部重新检测账号",
        description: "重新检查所有已配置云盘的健康状态",
        english_title: "Recheck Accounts",
        english: "recheck all accounts probe health",
        aliases: "重新检测 检测云盘 账号检查 qbcxjczh cx jc zh jk",
    },
    CommandActionSpec {
        action: CommandAction::OpenSettings,
        title: "打开设置",
        description: "打开外观、浏览、索引与诊断设置",
        english_title: "Open Settings",
        english: "open settings preferences",
        aliases: "设置 偏好 dksz sz ph",
    },
    CommandActionSpec {
        action: CommandAction::OpenAddCloud,
        title: "打开云盘管理",
        description: "管理已连接云盘，或添加新的云端账号",
        english_title: "Add Cloud Storage",
        english: "open add cloud drive connect",
        aliases: "添加网盘 连接账号 dktjyp dtj typ tjyp tj wp lj zh",
    },
    CommandActionSpec {
        action: CommandAction::ExportDiagnostics,
        title: "导出脱敏诊断",
        description: "生成可分享诊断摘要并复制到剪贴板",
        english_title: "Export Diagnostics",
        english: "export redacted diagnostics report",
        aliases: "诊断摘要 分享排障 dctmzd zys pz",
    },
    CommandActionSpec {
        action: CommandAction::CompactIndex,
        title: "整理并压缩索引库",
        description: "清理已移除账号并压缩本地索引数据库",
        english_title: "Compact Index",
        english: "vacuum compact index database",
        aliases: "压缩索引 整理数据库 zlbysk zlysk yszk",
    },
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum CommandMode {
    #[default]
    Files,
    Commands,
}

pub(crate) fn command_mode(input: &str) -> CommandMode {
    if input.starts_with('>') {
        CommandMode::Commands
    } else {
        CommandMode::Files
    }
}

pub(crate) fn command_keyword(input: &str) -> &str {
    input.strip_prefix('>').unwrap_or(input).trim()
}

/// Case-insensitive subsequence matching over Chinese, English and the static
/// pinyin/alias terms. Multiple whitespace-separated terms must all match.
pub(crate) fn filter_commands(query: &str) -> Vec<CommandAction> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|term| term.chars().flat_map(char::to_lowercase).collect())
        .collect();
    CommandAction::ALL
        .into_iter()
        .filter(|action| {
            let spec = action.spec();
            let haystack = format!(
                "{} {} {} {}",
                spec.title, spec.description, spec.english, spec.aliases
            )
            .chars()
            .flat_map(char::to_lowercase)
            .collect::<String>();
            terms
                .iter()
                .all(|term| is_subsequence(term.chars(), haystack.chars()))
        })
        .collect()
}

fn is_subsequence(
    needle: impl Iterator<Item = char>,
    mut haystack: impl Iterator<Item = char>,
) -> bool {
    needle
        .into_iter()
        .all(|wanted| haystack.by_ref().any(|candidate| candidate == wanted))
}

/// Splits a command's English display name into `(segment, highlighted)` runs
/// for a query. Each whitespace term matches as a case-insensitive subsequence
/// (the same rule as [`filter_commands`]), so non-contiguous letters highlight
/// individually.
pub(crate) fn split_command_english_segments(text: &str, query: &str) -> Vec<(String, bool)> {
    let chars: Vec<char> = text.chars().collect();
    let mut matched = vec![false; chars.len()];
    for term in query.split_whitespace() {
        let needle: Vec<char> = term.chars().flat_map(char::to_lowercase).collect();
        if needle.is_empty() {
            continue;
        }
        let mut ti = 0;
        let mut hits = Vec::new();
        for (ix, ch) in chars.iter().enumerate() {
            if matched[ix] {
                continue;
            }
            if ch.to_ascii_lowercase() == needle[ti] {
                hits.push(ix);
                ti += 1;
                if ti == needle.len() {
                    break;
                }
            }
        }
        if ti == needle.len() {
            for ix in hits {
                matched[ix] = true;
            }
        }
    }
    let mut segments = Vec::new();
    let mut idx = 0;
    while idx < chars.len() {
        let is_match = matched[idx];
        let mut run = String::new();
        while idx < chars.len() && matched[idx] == is_match {
            run.push(chars[idx]);
            idx += 1;
        }
        segments.push((run, is_match));
    }
    segments
}

pub(crate) fn move_command_selection(current: usize, count: usize, down: bool) -> usize {
    if count == 0 {
        return 0;
    }
    if down {
        (current + 1) % count
    } else {
        (current + count - 1) % count
    }
}

pub(crate) fn selected_command(
    actions: &[CommandAction],
    selected: usize,
) -> Option<CommandAction> {
    actions
        .get(selected.min(actions.len().saturating_sub(1)))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greater_than_prefix_switches_to_command_mode() {
        assert_eq!(command_mode("report"), CommandMode::Files);
        assert_eq!(command_mode(">"), CommandMode::Commands);
        assert_eq!(command_mode("> theme"), CommandMode::Commands);
        assert_eq!(command_keyword(">  qhqszt "), "qhqszt");
        assert_eq!(command_keyword("theme"), "theme");
    }

    #[test]
    fn empty_query_lists_exactly_the_implemented_actions() {
        assert_eq!(filter_commands(""), CommandAction::ALL.to_vec());
        assert_eq!(filter_commands("   "), CommandAction::ALL.to_vec());
        assert_eq!(CommandAction::ALL.len(), 14);
        // Every listed action must carry a spec: `spec()` panics otherwise, and
        // the palette would render a blank row instead of a real command.
        for action in CommandAction::ALL {
            assert_eq!(action.spec().action, action);
            assert!(!action.spec().title.is_empty());
        }
    }

    #[test]
    fn filters_chinese_english_and_pinyin_initials_fuzzily() {
        assert_eq!(filter_commands("主题"), vec![CommandAction::ToggleTheme]);
        assert_eq!(filter_commands("ThMe"), vec![CommandAction::ToggleTheme]);
        assert_eq!(filter_commands("qhqszt"), vec![CommandAction::ToggleTheme]);
        assert_eq!(
            filter_commands("dark theme"),
            vec![CommandAction::ToggleTheme]
        );
        assert_eq!(
            filter_commands("qhssjchg"),
            vec![CommandAction::ToggleRowDensity],
            "the corrected density initials must match"
        );
        assert!(
            filter_commands("dktjyp").contains(&CommandAction::OpenAddCloud),
            "open-add-cloud must be reachable by its full initials"
        );
        assert!(
            filter_commands("tjyp").contains(&CommandAction::OpenAddCloud),
            "open-add-cloud must be reachable by 添加云盘 initials"
        );
        assert!(
            filter_commands("dctm").contains(&CommandAction::ExportDiagnostics),
            "diagnostics aliases must remain reachable"
        );
        assert_eq!(filter_commands("zlysk"), vec![CommandAction::CompactIndex]);
        assert!(filter_commands("not-a-command").is_empty());
    }

    #[test]
    fn a_single_letter_z_alias_no_longer_spuriously_matches_diagnostics() {
        // The old `ExportDiagnostics` alias list carried a bare `z`, so one
        // typed letter could claim the command. Every alias term is now at
        // least two characters; a reintroduced single-letter `z` would bring the
        // false match back.
        assert!(
            CommandAction::ExportDiagnostics
                .spec()
                .aliases
                .split_whitespace()
                .all(|alias| alias.chars().count() >= 2),
            "the single-letter `z` alias must not come back"
        );
    }

    #[test]
    fn no_action_carries_a_single_character_alias() {
        // Generalises the `z` regression above to all 14 actions: a one-letter
        // term is a subsequence of almost every haystack, so it would make one
        // keystroke claim several commands.
        for action in CommandAction::ALL {
            for alias in action.spec().aliases.split_whitespace() {
                assert!(
                    alias.chars().count() >= 2,
                    "{} alias `{alias}` is too short",
                    action.spec().title
                );
            }
        }
    }

    #[test]
    fn every_action_is_pinned_down_by_at_least_one_exclusive_alias() {
        // "No over-broad matching" in the concrete: each command must have one
        // curated alias that resolves to it *and nothing else*, so the palette
        // never leaves the user guessing between two rows.
        for action in CommandAction::ALL {
            let exclusive = action
                .spec()
                .aliases
                .split_whitespace()
                .find(|alias| filter_commands(alias) == vec![action]);
            assert!(
                exclusive.is_some(),
                "{} has no alias that selects only itself ({})",
                action.spec().title,
                action.spec().aliases
            );
        }
    }

    #[test]
    fn the_four_v8_actions_are_searchable_by_chinese_and_pinyin() {
        let expected = [
            (
                "跳转到路径",
                CommandAction::GoToPath,
                ["tzlj", "gopath", "jump"],
            ),
            (
                "对比所选两文件",
                CommandAction::CompareSelectedFiles,
                ["wjdb", "dbsxwj", "selected"],
            ),
            (
                "清空缩略图缓存",
                CommandAction::ClearThumbnailCache,
                ["sltthc", "qkhc", "thumbnail"],
            ),
            (
                "导出当前目录清单（CSV）",
                CommandAction::ExportDirectoryCsv,
                ["dqcsv", "dqdc", "csv"],
            ),
        ];
        for (title, action, queries) in expected {
            assert_eq!(action.spec().title, title);
            assert_eq!(filter_commands(title), vec![action], "{title} by title");
            for query in queries {
                let matches = filter_commands(query);
                assert!(
                    matches.contains(&action),
                    "`{query}` must find {title}, got {matches:?}"
                );
            }
        }
    }

    #[test]
    fn each_new_alias_resolves_to_exactly_one_action() {
        // The curated initials are the "no over-broad matching" contract: each
        // one must return its own command and nothing else, so pressing Enter
        // after typing it can never run a neighbouring action.
        for (query, action) in [
            ("tzlj", CommandAction::GoToPath),
            ("jump", CommandAction::GoToPath),
            ("wjdb", CommandAction::CompareSelectedFiles),
            ("dbsxwj", CommandAction::CompareSelectedFiles),
            ("selected", CommandAction::CompareSelectedFiles),
            ("sltthc", CommandAction::ClearThumbnailCache),
            ("qkhc", CommandAction::ClearThumbnailCache),
            ("thumbnail", CommandAction::ClearThumbnailCache),
            ("dqcsv", CommandAction::ExportDirectoryCsv),
            ("dqdc", CommandAction::ExportDirectoryCsv),
            ("csv", CommandAction::ExportDirectoryCsv),
        ] {
            assert_eq!(
                filter_commands(query),
                vec![action],
                "`{query}` must resolve to exactly one action"
            );
        }
        // A broad shared word stays broad but honest: only the two comparison
        // commands, in palette order, and nothing unrelated.
        assert_eq!(
            filter_commands("对比"),
            vec![
                CommandAction::ComparePanes,
                CommandAction::CompareSelectedFiles
            ]
        );
    }

    #[test]
    fn selection_wraps_and_clamps_after_filtering() {
        assert_eq!(move_command_selection(0, 14, false), 13);
        assert_eq!(move_command_selection(13, 14, true), 0);
        assert_eq!(move_command_selection(4, 14, true), 5);
        assert_eq!(move_command_selection(0, 0, true), 0);
        assert_eq!(selected_command(&[], 0), None);
        assert_eq!(
            selected_command(&CommandAction::ALL, usize::MAX),
            Some(CommandAction::CompactIndex)
        );
    }

    #[test]
    fn english_title_highlights_matched_subsequence_letters() {
        let highlighted = |text: &str, query: &str| -> String {
            split_command_english_segments(text, query)
                .into_iter()
                .filter(|(_, hit)| *hit)
                .map(|(segment, _)| segment)
                .collect()
        };
        assert_eq!(highlighted("Go to Path", "go"), "Go");
        assert_eq!(highlighted("Go to Path", "gp"), "GP");
        assert_eq!(highlighted("Toggle Theme", "thme"), "Thme");
        assert_eq!(highlighted("Toggle Theme", "zzz"), "");
        assert_eq!(highlighted("New Tab", ""), "");
        assert_eq!(highlighted("New Tab", "tab"), "Tab");
    }
}
