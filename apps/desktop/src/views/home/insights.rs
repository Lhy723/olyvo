use super::HomeSummaryViewModel;
use super::HomeView;
use crate::models::index_model::IndexFailure;
use crate::models::search_model::{hit_cloud_path, preview_from_hit};
use crate::session::{
    Command, FileComparePair, FileCompareTarget, WorkspaceView, duplicate_compare_pair,
};
use crate::theme::palette::{Palette, tabular_figures};
use crate::views::command_search::format_epoch_utc;
use crate::views::components::{compact_empty_box, section_card};
use crate::views::format::human_bytes;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_catalog::{DuplicateCopy, DuplicateGroup, LargestFile, SearchHit, StorageInsights};
use olyvo_domain::{DuplicateExportRow, ExportFormat};

/// Shown on every insights panel while the index is partial or stale, so a
/// number read from an unfinished scan is never presented as the whole picture.
pub(super) const SNAPSHOT_LABEL: &str = "仅基于当前本地索引快照";

/// One indexed file the insights lists can act on.
///
/// `name`/`account` are the display strings; the `Debug` implementation prints
/// lengths only so a diagnostic line can never carry a filename.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct InsightFileRow {
    pub name: SharedString,
    pub account: SharedString,
    pub size_label: SharedString,
    pub modified_label: SharedString,
    /// Identity the existing reveal action consumes. Only account, path and name
    /// are read from it; the row ids are unused by that action, exactly like the
    /// Recent view's adapter.
    pub hit: SearchHit,
}

impl std::fmt::Debug for InsightFileRow {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("InsightFileRow")
            .field("size_label", &self.size_label)
            .field("modified_label", &self.modified_label)
            .finish_non_exhaustive()
    }
}

/// One group of rows that share a normalized name and a size.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct DuplicateGroupRow {
    pub name: SharedString,
    pub size_label: SharedString,
    /// Exact reported size, shared by every copy. Kept beside the display
    /// label so the exported report never has to parse a human string.
    pub size_bytes: u64,
    pub copies: Vec<InsightFileRow>,
    /// The catalog bounded the copies it returned; more exist.
    pub truncated: bool,
}

impl std::fmt::Debug for DuplicateGroupRow {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DuplicateGroupRow")
            .field("size_label", &self.size_label)
            .field("size_bytes", &self.size_bytes)
            .field("copies", &self.copies.len())
            .field("truncated", &self.truncated)
            .finish_non_exhaustive()
    }
}

/// Builds the minimal identity the existing search/reveal actions consume.
fn action_hit(
    account: &str,
    path: &str,
    name: &str,
    size_bytes: Option<u64>,
    modified_at: Option<i64>,
    indexed_at: i64,
) -> SearchHit {
    SearchHit {
        entry_id: 0,
        account_id: 0,
        account: account.to_owned(),
        path: path.to_owned(),
        name: name.to_owned(),
        is_dir: false,
        size_bytes,
        modified_at,
        indexed_at,
        tier: olyvo_catalog::RankTier::Prefix,
    }
}

impl InsightFileRow {
    pub(super) fn from_largest(file: &LargestFile) -> Self {
        Self {
            name: SharedString::from(file.name.clone()),
            account: SharedString::from(file.account.clone()),
            size_label: human_bytes(file.size_bytes),
            modified_label: modified_label(file.modified_at),
            hit: action_hit(
                &file.account,
                &file.path,
                &file.name,
                Some(file.size_bytes),
                file.modified_at,
                0,
            ),
        }
    }

    pub(super) fn from_copy(group: &DuplicateGroup, copy: &DuplicateCopy) -> Self {
        Self {
            name: SharedString::from(copy.name.clone()),
            account: SharedString::from(copy.account.clone()),
            size_label: human_bytes(group.size_bytes),
            modified_label: modified_label(copy.modified_at),
            hit: action_hit(
                &copy.account,
                &copy.path,
                &copy.name,
                Some(group.size_bytes),
                copy.modified_at,
                copy.indexed_at,
            ),
        }
    }
}

/// `修改于 2026-11-09 15:52 UTC`, or an honest "provider did not report a time".
fn modified_label(modified_at: Option<i64>) -> SharedString {
    match modified_at {
        Some(seconds) => SharedString::from(format!("修改于 {}", format_epoch_utc(seconds))),
        None => SharedString::from("修改时间未报告"),
    }
}

impl DuplicateGroupRow {
    pub(super) fn from_group(group: &DuplicateGroup) -> Self {
        Self {
            name: SharedString::from(group.normalized_name.clone()),
            size_label: human_bytes(group.size_bytes),
            size_bytes: group.size_bytes,
            copies: group
                .copies
                .iter()
                .map(|copy| InsightFileRow::from_copy(group, copy))
                .collect(),
            truncated: group.truncated,
        }
    }

    /// The first two copies as the read-only compare pair, when the group really
    /// holds two distinct files. A one-copy group, an unreadable location, or
    /// two rows that resolve to the same cloud file all yield `None`, so the
    /// "对比前两项" button stays off instead of opening an empty comparison.
    pub(crate) fn compare_pair(&self) -> Option<FileComparePair> {
        let mut copies = self.copies.iter();
        let left = copies
            .next()
            .and_then(|row| FileCompareTarget::from_hit(&row.hit));
        let right = copies
            .next()
            .and_then(|row| FileCompareTarget::from_hit(&row.hit));
        duplicate_compare_pair(left, right)
    }

    /// One report row per copy, tagged with the group's 1-based position.
    fn export_rows(&self, group_index: usize) -> Vec<DuplicateExportRow> {
        let copy_count = self.copies.len();
        self.copies
            .iter()
            .enumerate()
            .map(|(index, copy)| DuplicateExportRow {
                group_index,
                name: self.name.to_string(),
                copy_index: index + 1,
                copy_count,
                // `hit.path` is the remote-relative path; never the account or a
                // local filesystem path.
                relative_path: copy.hit.path.clone(),
                size_bytes: self.size_bytes,
                modified_at: copy
                    .hit
                    .modified_at
                    .map(|seconds| format_epoch_utc(seconds).to_string()),
            })
            .collect()
    }
}

/// Builds the privacy-safe report rows for every duplicate group currently on
/// screen. Only the group basename, each copy's remote-relative path, its size
/// and modified time leave the app — no account name, remote name or local path.
pub(crate) fn duplicate_export_rows(groups: &[DuplicateGroupRow]) -> Vec<DuplicateExportRow> {
    groups
        .iter()
        .enumerate()
        .flat_map(|(index, group)| group.export_rows(index + 1))
        .collect()
}

/// Why the insights read produced no snapshot. Both variants are actionable and
/// neither invents a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InsightsFailure {
    /// The catalog read itself failed; `IndexFailure` already carries an
    /// actionable message.
    Catalog(IndexFailure),
    /// The read worker stopped without answering.
    WorkerStopped,
}

impl InsightsFailure {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Catalog(failure) => failure.message(),
            Self::WorkerStopped => {
                "本地索引洞察的读取线程已停止，未读到任何数据；请重新打开窗口后再试。"
            }
        }
    }
}

/// The Home view's own copy of the last insights answer.
///
/// `snapshot` is `None` until the first answer arrives; an empty *indexed*
/// snapshot (an index with no rows) is a real answer and must not be confused
/// with "nothing was read yet".
#[derive(Debug, Default)]
pub(crate) struct HomeInsightsState {
    pub(crate) snapshot: Option<StorageInsights>,
    pub(crate) loading: bool,
    pub(crate) failure: Option<InsightsFailure>,
}

impl HomeView {
    /// The honesty badge every insights panel carries while the index is partial
    /// or stale. The text is fixed so a screenshot cannot claim a whole picture.
    pub(super) fn render_snapshot_note(palette: &Palette) -> Div {
        div()
            .flex_shrink_0()
            .px_1p5()
            .py_0p5()
            .rounded(px(5.))
            .bg(palette.amber_soft)
            .text_xs()
            .text_color(palette.amber)
            .child(SNAPSHOT_LABEL)
    }

    /// `定位到目录`: dispatches the existing reveal action, which navigates to
    /// the containing folder in Browse and selects the row there after the live
    /// re-listing. Home revalidates nothing on its own.
    fn reveal_row(&mut self, hit: &SearchHit, cx: &mut Context<Self>) {
        let hit = hit.clone();
        self.insight_notice = None;
        self.store.update(cx, |store, cx| {
            let pane = store.state().active_pane();
            store.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
            store.dispatch(Command::RevealHit { pane, hit }, cx);
        });
        cx.notify();
    }

    /// `复制路径`: copies the account-qualified cloud path of one indexed row.
    /// Clipboard only — no network call and no filesystem access.
    fn copy_row_path(&mut self, hit: &SearchHit, cx: &mut Context<Self>) {
        match hit_cloud_path(hit) {
            Ok(path) => {
                cx.write_to_clipboard(ClipboardItem::new_string(path.to_string()));
                self.insight_notice = Some("已复制该文件的云端路径");
            }
            Err(_) => {
                self.insight_notice = Some("这个账号名无法组成云端路径，未复制任何内容。");
            }
        }
        cx.notify();
    }

    /// One indexed row with read-only preview, reveal and copy-path actions.
    /// Preview goes through the session command so the shell owns the shared
    /// thumbnail store and download callbacks.
    fn render_insight_row(
        &self,
        card: &'static str,
        row: &InsightFileRow,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let reveal = row.hit.clone();
        let copy = row.hit.clone();
        let preview = row.hit.clone();
        let key = format!("{}/{}", row.hit.account, row.hit.path);
        h_flex()
            .w_full()
            .items_center()
            .gap_3()
            .px_2()
            .py_1p5()
            .border_t_1()
            .border_color(palette.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(palette.text)
                    .child(row.name.clone()),
            )
            .child(
                div()
                    .w(px(120.))
                    .flex_shrink_0()
                    .truncate()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(row.account.clone()),
            )
            .child(
                div()
                    .w(px(88.))
                    .flex_shrink_0()
                    .text_right()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text)
                    .child(row.size_label.clone()),
            )
            .child(
                div()
                    .w(px(196.))
                    .flex_shrink_0()
                    .truncate()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .child(row.modified_label.clone()),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_1()
                    .when_some(preview_from_hit(&preview), |this, (parent, entry)| {
                        this.child(
                            Button::new(SharedString::from(format!(
                                "home-insight-preview-{card}-{key}"
                            )))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Eye)
                            .tooltip("预览")
                            .accessibility_label(format!("预览 {}", row.name))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.store.update(cx, |store, cx| {
                                        store.dispatch(
                                            Command::RequestPreview {
                                                parent: parent.clone(),
                                                entry: entry.clone(),
                                            },
                                            cx,
                                        );
                                    });
                                },
                            )),
                        )
                    })
                    .child(
                        Button::new(SharedString::from(format!(
                            "home-insight-reveal-{card}-{key}"
                        )))
                        .ghost()
                        .xsmall()
                        .icon(IconName::FolderSearch)
                        .tooltip("定位到目录")
                        .accessibility_label(format!("在浏览中定位 {}", row.name))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.reveal_row(&reveal, cx);
                        })),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "home-insight-copy-{card}-{key}"
                        )))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Copy)
                        .tooltip("复制路径")
                        .accessibility_label(format!("复制 {} 的云端路径", row.name))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.copy_row_path(&copy, cx);
                        })),
                    ),
            )
    }

    /// A compact honest empty/failure box for an insights panel.
    fn insight_empty_box(palette: &Palette, message: impl Into<SharedString>) -> Div {
        compact_empty_box(message, palette)
    }

    fn render_insights_header(
        &self,
        title: &'static str,
        subtitle: SharedString,
        refresh_id: &'static str,
        vm: &HomeSummaryViewModel,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        h_flex()
            .w_full()
            .items_start()
            .justify_between()
            .gap_2()
            .child(
                v_flex()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(subtitle),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .when(vm.insight_snapshot_label, |row| {
                        row.child(Self::render_snapshot_note(palette))
                    })
                    .when(vm.insight_loading, |row| row.child(Spinner::new().small()))
                    .child(
                        Button::new(refresh_id)
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("刷新洞察")
                            .accessibility_label(format!("刷新洞察：{title}"))
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_insights(cx))),
                    ),
            )
    }

    pub(super) fn render_top_files_card(
        &self,
        vm: &HomeSummaryViewModel,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut card = section_card(palette).child(self.render_insights_header(
            "全云盘最大文件 Top 20",
            SharedString::from("点击行定位 · 空格预览 · 仅本地索引"),
            "home-insights-refresh-top-files",
            vm,
            palette,
            cx,
        ));

        if let Some(error) = vm.insight_error {
            return card.child(Self::insight_empty_box(palette, error));
        }
        if let Some(notice) = self.insight_notice {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .child(notice),
            );
        }
        if !vm.insight_indexed {
            return card.child(Self::insight_empty_box(
                palette,
                "本地索引未开启，Olyvo 不读取任何文件信息。可在「设置 → 索引」开启本地索引后重建快照。",
            ));
        }
        if vm.top_files.is_empty() {
            return card.child(Self::insight_empty_box(
                palette,
                if vm.insight_loading {
                    "正在读取本地索引快照…"
                } else {
                    "本地索引中还没有报告过文件大小的记录"
                },
            ));
        }

        let mut list = v_flex().w_full().pt_1();
        for row in &vm.top_files {
            list = list.child(self.render_insight_row("top", row, palette, cx));
        }
        card.child(list)
            .child(div().text_xs().text_color(palette.text_subtle).child(
                if vm.top_files_truncated {
                    format!(
                        "仅显示最大的 {} 个文件，索引中还有更小的记录",
                        vm.top_files.len()
                    )
                } else {
                    format!("索引中报告过大小的 {} 个文件全部列出", vm.top_files.len())
                },
            ))
    }

    pub(super) fn render_duplicate_candidates_card(
        &self,
        vm: &HomeSummaryViewModel,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut card = section_card(palette).child(self.render_insights_header(
            "跨云同名同大小文件（只读检视）",
            SharedString::from("按文件名与大小聚合的候选副本 · 不自动删除"),
            "home-insights-refresh-duplicates",
            vm,
            palette,
            cx,
        ));

        if let Some(error) = vm.insight_error {
            return card.child(Self::insight_empty_box(palette, error));
        }
        if !vm.insight_indexed {
            return card.child(Self::insight_empty_box(
                palette,
                "本地索引未开启，Olyvo 不读取任何文件信息，因此也没有可检视的候选副本。",
            ));
        }
        if vm.duplicate_groups.is_empty() {
            return card.child(Self::insight_empty_box(
                palette,
                if vm.insight_loading {
                    "正在读取本地索引快照…"
                } else {
                    "当前索引中没有文件名与大小都相同的记录"
                },
            ));
        }

        // One report built from exactly the groups below. Each button captures
        // its own copy because dispatching consumes the rows.
        let export_rows = duplicate_export_rows(&vm.duplicate_groups);
        let csv_rows = export_rows.clone();
        card = card.child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .pt_1()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("报告只含文件名、相对路径与大小，不含账号或凭据；只读导出，不会改动任何文件"),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .child(
                            Button::new("home-duplicate-export-csv")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Download)
                                .label("导出 CSV")
                                .accessibility_label("导出重复候选报告（CSV）")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.store.update(cx, |store, cx| {
                                        store.dispatch(
                                            Command::ExportDuplicateReport {
                                                rows: csv_rows.clone(),
                                                format: ExportFormat::Csv,
                                            },
                                            cx,
                                        );
                                    });
                                })),
                        )
                        .child(
                            Button::new("home-duplicate-export-markdown")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Download)
                                .label("导出 Markdown")
                                .accessibility_label("导出重复候选报告（Markdown）")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.store.update(cx, |store, cx| {
                                        store.dispatch(
                                            Command::ExportDuplicateReport {
                                                rows: export_rows.clone(),
                                                format: ExportFormat::Markdown,
                                            },
                                            cx,
                                        );
                                    });
                                })),
                        ),
                ),
        );

        let mut list = v_flex().w_full().pt_1();
        for group in &vm.duplicate_groups {
            let compare = group.compare_pair();
            let mut status = h_flex().flex_shrink_0().items_center().gap_2().child(
                div()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(format!(
                        "{} · {} 份副本{}",
                        group.size_label,
                        group.copies.len(),
                        if group.truncated {
                            "（还有更多）"
                        } else {
                            ""
                        }
                    ))),
            );
            if let Some(pair) = compare {
                status = status.child(
                    Button::new(SharedString::from(format!(
                        "home-dup-compare-{}-{}",
                        group.name, group.size_bytes
                    )))
                    .ghost()
                    .xsmall()
                    .icon(IconName::GitCompare)
                    .label("对比前两项")
                    .accessibility_label(format!("对比 {} 的前两项副本", group.name))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |store, cx| {
                            store.dispatch(Command::OpenFileCompare { pair: pair.clone() }, cx);
                        });
                    })),
                );
            }
            let mut group_card = v_flex()
                .w_full()
                .gap_1()
                .p_2p5()
                .rounded(px(8.))
                .bg(palette.card_bg)
                .border_1()
                .border_color(palette.border)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_medium()
                                .text_color(palette.text)
                                .child(group.name.clone()),
                        )
                        .child(status),
                );
            for copy in &group.copies {
                group_card =
                    group_card.child(self.render_insight_row("duplicates", copy, palette, cx));
            }
            list = list.child(group_card);
        }
        card.child(list)
            .child(div().text_xs().text_color(palette.text_subtle).child(
                if vm.duplicate_groups_truncated {
                    format!(
                        "仅显示占用最大的 {} 组候选（还有更多组）",
                        vm.duplicate_groups.len()
                    )
                } else {
                    format!("共 {} 组候选", vm.duplicate_groups.len())
                },
            ))
    }
}
