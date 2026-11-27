use super::HomeView;
use super::overview::HomeSummaryViewModel;
use crate::motion::{effective_reduce_motion, micro_transition};
use crate::session::Command;
use crate::theme::palette::{Palette, tabular_figures};
use crate::views::command_search::FilterChip;
use crate::views::components::section_card;
use crate::views::format::human_bytes;
use gpui_kit::assets::IconName;
use gpui_kit::base::transition;
use gpui_kit::component::chart::{BarChart, PieChart};
use gpui_kit::component::{
    Sizable as _, StyledExt as _, button::Button, h_flex, spinner::Spinner, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_catalog::FileKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HomePieMetric {
    QuotaUsed,
    IndexedFiles,
    FileTypes,
    Connectivity,
}

impl HomePieMetric {
    pub(crate) const ALL: [Self; 4] = [
        Self::QuotaUsed,
        Self::IndexedFiles,
        Self::FileTypes,
        Self::Connectivity,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::QuotaUsed => "已用空间",
            Self::IndexedFiles => "索引文件数",
            Self::FileTypes => "文件类型",
            Self::Connectivity => "连通状态",
        }
    }
}

/// Chinese label for one indexed kind. The catalog crate owns the stable
/// [`FileKind`] tokens; the wording of them belongs to the view.
pub(crate) const fn kind_label(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Image => "图片",
        FileKind::Video => "视频",
        FileKind::Audio => "音频",
        FileKind::Document => "文档",
        FileKind::Archive => "压缩包",
        FileKind::Code => "代码",
        FileKind::Other => "其他",
    }
}

pub(super) fn kind_chip(kind: FileKind) -> Option<FilterChip> {
    match kind {
        FileKind::Image => Some(FilterChip::Image),
        FileKind::Video => Some(FilterChip::Video),
        FileKind::Audio => Some(FilterChip::Audio),
        FileKind::Document => Some(FilterChip::Document),
        FileKind::Archive => Some(FilterChip::Archive),
        FileKind::Code => Some(FilterChip::Code),
        FileKind::Other => None,
    }
}

impl HomeView {
    pub(super) fn drilldown_kind(
        &self,
        kind: FileKind,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = kind_chip(kind)
            .and_then(FilterChip::token)
            .unwrap_or_default();
        self.store.update(cx, |store, cx| {
            store.dispatch(Command::OpenSearchWithQuery(query), cx)
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BarUnit {
    KiB,
    MiB,
    GiB,
}

impl BarUnit {
    pub(super) fn choose(max_bytes: u64) -> Self {
        const GIB: u64 = 1024 * 1024 * 1024;
        const MIB: u64 = 1024 * 1024;
        if max_bytes >= GIB {
            Self::GiB
        } else if max_bytes >= MIB {
            Self::MiB
        } else {
            Self::KiB
        }
    }

    pub(crate) fn scale(self, bytes: u64) -> f64 {
        let divisor = match self {
            Self::KiB => 1024.0,
            Self::MiB => 1024.0 * 1024.0,
            Self::GiB => 1024.0 * 1024.0 * 1024.0,
        };
        bytes as f64 / divisor
    }

    pub(crate) const fn suffix(self) -> &'static str {
        match self {
            Self::KiB => "KB",
            Self::MiB => "MB",
            Self::GiB => "GB",
        }
    }
}

/// Severity for a quota reported by `rclone about`. An absent or non-positive
/// total cannot establish a usage percentage, so it stays neutral.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuotaWarningLevel {
    Normal,
    Elevated,
    Critical,
    Unknown,
}

impl QuotaWarningLevel {
    pub(crate) const fn from_ratio(ratio: f32) -> Self {
        if ratio >= 0.95 {
            Self::Critical
        } else if ratio >= 0.85 {
            Self::Elevated
        } else {
            Self::Normal
        }
    }

    pub(crate) fn color(self, palette: &Palette) -> Hsla {
        match self {
            Self::Normal => palette.accent,
            Self::Elevated => palette.amber,
            Self::Critical => palette.danger,
            Self::Unknown => palette.text_subtle,
        }
    }
}

/// A real usage percentage and its warning level. `ratio` stays in `0..=1`
/// for display, while the severity uses the uncapped percentage so an
/// over-reported `used` value can never be downgraded below critical.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct QuotaUsage {
    pub ratio: Option<f32>,
    pub level: QuotaWarningLevel,
}

pub(crate) fn quota_usage(used_bytes: Option<u64>, total_bytes: Option<u64>) -> QuotaUsage {
    let Some(used) = used_bytes else {
        return QuotaUsage {
            ratio: None,
            level: QuotaWarningLevel::Unknown,
        };
    };
    let Some(total) = total_bytes.filter(|total| *total > 0) else {
        return QuotaUsage {
            ratio: None,
            level: QuotaWarningLevel::Unknown,
        };
    };

    // Comparing in basis points avoids rounding 84.99% or 94.99% up across a
    // warning boundary. u128 keeps even u64::MAX inputs exact.
    let percentage_bps = u128::from(used) * 10_000 / u128::from(total);
    let level = if percentage_bps >= 9_500 {
        QuotaWarningLevel::Critical
    } else if percentage_bps >= 8_500 {
        QuotaWarningLevel::Elevated
    } else {
        QuotaWarningLevel::Normal
    };
    let ratio = (used as f64 / total as f64).clamp(0.0, 1.0) as f32;

    QuotaUsage {
        ratio: Some(ratio),
        level,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct QuotaBarDatum {
    pub raw_name: String,
    pub label: SharedString,
    pub used_bytes: u64,
    pub total_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    pub scaled_used: f64,
    pub warning_level: QuotaWarningLevel,
    pub color_slot: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PieSliceDatum {
    pub label: SharedString,
    pub value: f32,
    pub detail: SharedString,
    pub color_slot: usize,
    /// Present only for file-type slices.
    pub kind: Option<FileKind>,
}

pub(crate) fn quota_tooltip(datum: &QuotaBarDatum) -> SharedString {
    if let Some(total) = datum.total_bytes.filter(|total| *total > 0) {
        let percent = (datum.used_bytes as f64 / total as f64) * 100.0;
        let level = quota_usage(Some(datum.used_bytes), Some(total)).level;
        let warning = match level {
            QuotaWarningLevel::Normal => "正常",
            QuotaWarningLevel::Elevated => "注意",
            QuotaWarningLevel::Critical => "危险",
            QuotaWarningLevel::Unknown => unreachable!("valid quota has a level"),
        };
        SharedString::from(format!(
            "{} / {} · {percent:.2}% · {warning}",
            human_bytes(datum.used_bytes),
            human_bytes(total)
        ))
    } else if let Some(total) = datum.total_bytes {
        SharedString::from(format!(
            "{} / {} · 总容量无效，无法计算使用率",
            human_bytes(datum.used_bytes),
            human_bytes(total)
        ))
    } else {
        SharedString::from(format!(
            "{} · 未报告总容量，无法计算使用率",
            human_bytes(datum.used_bytes)
        ))
    }
}

pub(crate) fn quota_bar_color(datum: &QuotaBarDatum, palette: &Palette) -> Hsla {
    if datum.total_bytes.is_some_and(|total| total > 0) {
        datum.warning_level.color(palette)
    } else {
        palette.text_subtle
    }
}

impl HomeView {
    fn slot_color(slot: usize, palette: &Palette) -> Hsla {
        match slot % 5 {
            0 => palette.accent,
            1 => palette.success,
            2 => palette.amber,
            3 => palette.danger,
            _ => palette.text_subtle,
        }
    }

    pub(super) fn render_bar_chart_card(
        &self,
        vm: &HomeSummaryViewModel,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let unit_suffix = vm.bar_unit.suffix();
        let card = section_card(palette).h_full().child(
            h_flex()
                .w_full()
                .min_h(px(38.))
                .items_start()
                .justify_between()
                .gap_2()
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .text_color(palette.text)
                                .child(format!("云盘已用空间对比 ({unit_suffix})")),
                        )
                        .child(div().text_xs().text_color(palette.text_muted).child(
                            if vm.quota_reported_count > 0 {
                                format!(
                                    "仅统计已通过 rclone about 实测返回容量数据的 {} 个云盘",
                                    vm.quota_reported_count
                                )
                            } else {
                                "仅展示真实探测到的云盘容量，绝不猜测或凑数".to_owned()
                            },
                        )),
                )
                .when(vm.quota_probing_count > 0, |row| {
                    row.child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(Spinner::new().small())
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child("探测中…"),
                            ),
                    )
                }),
        );

        if vm.quota_bars.is_empty() {
            return card.child(
                v_flex()
                    .w_full()
                    .h(px(210.))
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .rounded(px(8.))
                    .bg(palette.card_bg)
                    .border_1()
                    .border_color(palette.border)
                    .child(div().text_xs().text_color(palette.text_muted).child(
                        if vm.total_remotes == 0 {
                            "添加并连接云盘后，这里会展示真实容量柱状图"
                        } else if vm.quota_unsupported_count == vm.total_remotes {
                            "当前所有云盘协议均未提供配额接口"
                        } else {
                            "暂无可用配额数字，可点击探测当前存储容量"
                        },
                    ))
                    .when(vm.total_remotes > 0, |box_div| {
                        box_div.child(
                            Button::new("home-bar-probe-now")
                                .small()
                                .icon(IconName::RefreshCw)
                                .label("探测存储容量")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |s, cx| {
                                        s.dispatch(
                                            Command::RefreshQuotas {
                                                only_unprobed: false,
                                            },
                                            cx,
                                        );
                                    });
                                })),
                        )
                    }),
            );
        }

        let p_copy = *palette;
        let chart = BarChart::new(vm.quota_bars.clone())
            .id("home-quota-bar-chart")
            .name("已用空间")
            .band(|d| d.label.clone())
            .value(|d| d.scaled_used)
            .value_axis(true)
            .value_tick_count(4)
            .value_tick_format(move |v| format!("{v:.1} {unit_suffix}"))
            .tooltip_value(|d, _| quota_tooltip(d))
            .fill(move |d, _, _, _| quota_bar_color(d, &p_copy))
            .corner_radii(Corners {
                top_left: px(6.),
                top_right: px(6.),
                bottom_left: px(0.),
                bottom_right: px(0.),
            })
            .max_band_width(px(44.))
            .min_length(vm.quota_bar_min_length);

        card.child(div().w_full().h(px(210.)).child(chart))
    }

    pub(super) fn render_pie_chart_card(
        &self,
        vm: &HomeSummaryViewModel,
        palette: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let active_metric = vm.effective_pie_metric(self.selected_pie_metric);
        let phase = transition(
            SharedString::from(format!("home-pie-{}", active_metric.label())),
            1.0_f32,
            micro_transition(effective_reduce_motion(
                crate::infra::settings::MotionPreference::System,
                cx.reduce_motion(),
            )),
            window,
            cx,
        );
        let slices = vm.slices_for(active_metric).to_vec();

        let mut metric_tabs = h_flex()
            .gap_1()
            .p(px(2.))
            .rounded(px(7.))
            .bg(palette.card_bg);
        for metric in HomePieMetric::ALL {
            let active = metric == active_metric;
            metric_tabs = metric_tabs.child(
                div()
                    .id(SharedString::from(format!("home-pie-{}", metric.label())))
                    .px_2()
                    .py_0p5()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_xs()
                    .when(active, |d| {
                        d.bg(palette.selected_bg)
                            .font_semibold()
                            .text_color(palette.accent_text)
                    })
                    .when(!active, |d| {
                        d.text_color(palette.text_muted)
                            .hover(|s| s.bg(palette.hover_bg).text_color(palette.text))
                    })
                    .child(metric.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_pie_metric = Some(metric);
                        cx.notify();
                    })),
            );
        }

        let card = section_card(palette).h_full().child(
            h_flex()
                .w_full()
                .min_h(px(38.))
                .items_start()
                .justify_between()
                .gap_2()
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .text_color(palette.text)
                                .child("空间与状态分布"),
                        )
                        .child(div().text_xs().text_color(palette.text_muted).child(
                            if active_metric == HomePieMetric::FileTypes {
                                SharedString::from(format!(
                                    "{} · 点击类型打开 ⌘K 并筛选",
                                    vm.file_type_total
                                ))
                            } else {
                                SharedString::from(
                                    "按已用空间、索引文件数、文件类型或连通状态占比展示",
                                )
                            },
                        )),
                )
                .child(metric_tabs),
        );

        if slices.is_empty() {
            return card.child(
                div()
                    .w_full()
                    .h(px(210.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.))
                    .bg(palette.card_bg)
                    .border_1()
                    .border_color(palette.border)
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(vm.empty_slice_text(active_metric)),
                    ),
            );
        }

        let p_copy = *palette;
        let pie = PieChart::new(slices.clone())
            .id(SharedString::from(format!(
                "home-pie-chart-{}",
                active_metric.label()
            )))
            .inner_radius_ratio(0.62)
            .pad_angle(0.03)
            .value(|d| d.value)
            .color(move |d| Self::slot_color(d.color_slot, &p_copy))
            .tooltip_name(|d| d.label.clone())
            .tooltip_value(|d, _, pct| SharedString::from(format!("{} ({pct:.1}%)", d.detail)));

        let mut legend = v_flex().flex_1().min_w_0().gap_2().justify_center();
        for slice in &slices {
            let kind = slice.kind;
            let row = h_flex()
                .id(SharedString::from(format!(
                    "home-pie-legend-{}",
                    slice.label
                )))
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    h_flex()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .size(px(8.))
                                .rounded_full()
                                .flex_shrink_0()
                                .bg(Self::slot_color(slice.color_slot, palette)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(palette.text)
                                .child(slice.label.clone()),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .font_features(tabular_figures())
                        .text_color(palette.text_muted)
                        .child(slice.detail.clone()),
                );
            legend = legend.child(row.when(active_metric == HomePieMetric::FileTypes, |row| {
                row.cursor_pointer()
                    .hover(|row| row.bg(palette.hover_bg))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.drilldown_kind(kind.unwrap_or(FileKind::Other), window, cx);
                    }))
            }));
        }

        card.child(
            div().opacity(phase).mt(px((1.0 - phase) * 4.0)).child(
                h_flex()
                    .w_full()
                    .h(px(210.))
                    .items_center()
                    .gap_4()
                    .child(div().w(px(190.)).h(px(190.)).flex_shrink_0().child(pie))
                    .child(legend),
            ),
        )
        .when(
            active_metric == HomePieMetric::FileTypes && vm.insight_snapshot_label,
            |card| card.child(Self::render_snapshot_note(palette)),
        )
    }
}
