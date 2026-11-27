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
    RecheckAccounts,
    OpenSettings,
    OpenAddCloud,
    ExportDiagnostics,
    CompactIndex,
}

impl CommandAction {
    pub(crate) const ALL: [Self; 10] = [
        Self::ToggleTheme,
        Self::ToggleRowDensity,
        Self::NewTab,
        Self::ReopenClosedTab,
        Self::ComparePanes,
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
    pub english: &'static str,
    /// Curated Chinese aliases and pinyin initials keep matching dependency-free.
    pub aliases: &'static str,
}

const COMMAND_ACTION_SPECS: [CommandActionSpec; 10] = [
    CommandActionSpec {
        action: CommandAction::ToggleTheme,
        title: "切换深色/浅色主题",
        description: "在深色与浅色外观之间切换",
        english: "toggle dark light theme appearance",
        aliases: "主题 深浅 暗色 亮色 外观 qhsqszt qhqszt qszt",
    },
    CommandActionSpec {
        action: CommandAction::ToggleRowDensity,
        title: "切换舒适/紧凑行高",
        description: "在舒适与紧凑列表密度之间切换",
        english: "toggle comfortable compact row height density",
        aliases: "行高 密度 列表 qhssjchg hg hgld",
    },
    CommandActionSpec {
        action: CommandAction::NewTab,
        title: "新建标签页",
        description: "打开一个新的工作标签",
        english: "new tab",
        aliases: "新标签 标签 xjbq xj bq",
    },
    CommandActionSpec {
        action: CommandAction::ReopenClosedTab,
        title: "恢复刚关闭的标签页",
        description: "恢复最近一次关闭的标签",
        english: "reopen restore closed tab",
        aliases: "恢复标签 重新打开标签 hfgb bq hf gb bq",
    },
    CommandActionSpec {
        action: CommandAction::ComparePanes,
        title: "对比两栏目录",
        description: "只读比较左右两栏当前目录",
        english: "compare two pane folders directory diff",
        aliases: "双栏对比 比较两侧 dbll db ll ml",
    },
    CommandActionSpec {
        action: CommandAction::RecheckAccounts,
        title: "全部重新检测账号",
        description: "重新检查所有已配置云盘的健康状态",
        english: "recheck all accounts probe health",
        aliases: "重新检测 检测云盘 账号检查 qbcxjczh cx jc zh jk",
    },
    CommandActionSpec {
        action: CommandAction::OpenSettings,
        title: "打开设置",
        description: "打开外观、浏览、索引与诊断设置",
        english: "open settings preferences",
        aliases: "设置 偏好 dksz sz ph",
    },
    CommandActionSpec {
        action: CommandAction::OpenAddCloud,
        title: "打开添加云盘",
        description: "连接新的云端账号或网盘",
        english: "open add cloud drive connect",
        aliases: "添加网盘 连接账号 dktjyp dtj typ tjyp tj wp lj zh",
    },
    CommandActionSpec {
        action: CommandAction::ExportDiagnostics,
        title: "导出脱敏诊断",
        description: "生成可分享诊断摘要并复制到剪贴板",
        english: "export redacted diagnostics report",
        aliases: "诊断摘要 分享排障 dctmzd zys pz",
    },
    CommandActionSpec {
        action: CommandAction::CompactIndex,
        title: "整理并压缩索引库",
        description: "清理已移除账号并压缩本地索引数据库",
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
        assert_eq!(CommandAction::ALL.len(), 10);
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
    fn selection_wraps_and_clamps_after_filtering() {
        assert_eq!(move_command_selection(0, 10, false), 9);
        assert_eq!(move_command_selection(9, 10, true), 0);
        assert_eq!(move_command_selection(4, 10, true), 5);
        assert_eq!(move_command_selection(0, 0, true), 0);
        assert_eq!(selected_command(&[], 0), None);
        assert_eq!(
            selected_command(&CommandAction::ALL, usize::MAX),
            Some(CommandAction::CompactIndex)
        );
    }
}
