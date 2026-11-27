//! Copy approval summary: honest pending/skip totals and bandwidth lower bounds.

use super::*;

pub(super) fn plan_stats(
    plan: &TransferPlan,
    bandwidth_limit: TransferBandwidthLimit,
    palette: &Palette,
) -> Div {
    let manifest = plan.manifest();
    let summary = CopyPlanSummary::from_manifest(manifest);
    let pending_size = if summary.pending_unknown_files == 0 {
        format_bytes_human_up_to_gb(summary.pending_known_bytes)
    } else {
        format!(
            "已知 {}",
            format_bytes_human_up_to_gb(summary.pending_known_bytes)
        )
    };
    let saved_size = if summary.skipped_unknown_files == 0 {
        format_bytes_human_up_to_gb(summary.skipped_known_bytes)
    } else {
        format!(
            "至少 {}",
            format_bytes_human_up_to_gb(summary.skipped_known_bytes)
        )
    };
    let mut copy = format!(
        "待复制 {} 个文件（{}）· 跳过同名 {} 个（已省 {}）",
        summary.pending_files, pending_size, summary.skipped_items, saved_size,
    );
    if summary.pending_unknown_files > 0 {
        copy.push_str(&format!(
            " · 另含 {} 个未知大小文件",
            summary.pending_unknown_files
        ));
    }
    if summary.skipped_unknown_files > 0 {
        copy.push_str(&format!(
            " · 跳过项另含 {} 个未知大小文件",
            summary.skipped_unknown_files
        ));
    }
    if let Some(seconds) = summary.minimum_duration_seconds(bandwidth_limit.kibps()) {
        copy.push_str(&format!(
            " · 按当前 {} 限速，理论至少需约 {}",
            bandwidth_limit.label(),
            format_duration_compact(std::time::Duration::from_secs(seconds))
        ));
    }

    v_flex()
        .w_full()
        .gap_2()
        .child(
            div()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .border_1()
                .border_color(palette.border)
                .bg(palette.elevated_bg)
                .text_xs()
                .text_color(palette.text)
                .child(copy),
        )
        .child(
            h_flex()
                .w_full()
                .items_end()
                .gap_4()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .border_1()
                .border_color(palette.border)
                .bg(palette.elevated_bg)
                .child(stat(
                    "文件",
                    SharedString::from(manifest.files.len().to_string()),
                    palette,
                ))
                .child(stat(
                    "空文件夹",
                    SharedString::from(manifest.empty_directories.len().to_string()),
                    palette,
                ))
                .child(stat(
                    "同名跳过",
                    SharedString::from(manifest.conflicts().len().to_string()),
                    palette,
                ))
                .child(div().flex_1())
                .child(stat(
                    "待复制已知大小",
                    SharedString::from(format_bytes_human_up_to_gb(summary.pending_known_bytes)),
                    palette,
                )),
        )
}
