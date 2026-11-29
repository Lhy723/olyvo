//! User-triggered list and receipt export actions. Formatting stays in
//! `olyvo-domain`; this module only handles the explicit clipboard/save choice
//! and the private `0600` write.

use super::*;
use olyvo_domain::{
    DuplicateExportRow, ExportFormat, ExportRow, ReceiptExportRow, render_csv,
    render_duplicate_csv, render_duplicate_markdown, render_markdown, render_receipt_csv,
    render_receipt_markdown,
};
use std::path::PathBuf;

impl OlyvoApp {
    pub(super) fn export_listing(
        &mut self,
        rows: Vec<ExportRow>,
        format: ExportFormat,
        save: bool,
        cx: &mut Context<Self>,
    ) {
        let text = match format {
            ExportFormat::Csv => render_csv(&rows),
            ExportFormat::Markdown => render_markdown(&rows),
        };
        if !save {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.push_toast(
                &format!("已复制 {} 清单（{} 项）", format.label(), rows.len()),
                cx,
            );
            return;
        }

        let directory = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let suggested = crate::infra::list_export::suggested_name(format);
        let receiver = cx.prompt_for_new_path(&directory, Some(&suggested));
        let owner = cx.entity().downgrade();
        cx.spawn(async move |_this, cx| {
            let selected = match receiver.await {
                Ok(Ok(Some(path))) => Some(path),
                _ => None,
            };
            let Some(path) = selected else {
                return;
            };
            let work = cx.background_spawn(async move {
                crate::infra::list_export::write_private(&path, &text).map(|()| path)
            });
            let result = work.await;
            let _ = owner.update(cx, |app, cx| match result {
                Ok(path) => {
                    let reveal_path = path.clone();
                    let handler: ToastActionHandler =
                        Rc::new(move |_, cx| cx.reveal_path(&reveal_path));
                    app.push_toast_with_action(
                        &format!("已保存 {} 清单（{} 项）", format.label(), rows.len()),
                        "在 Finder 中显示",
                        handler,
                        cx,
                    );
                }
                Err(_) => app.push_toast(
                    "清单保存失败：目标文件已存在或目录不可写；没有覆盖任何文件。",
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Saves one receipt export through the native save panel.
    ///
    /// The rows are already redacted (`views::export::receipt_rows`): only
    /// destination-relative paths, status buckets and typed causes. Formatting
    /// and formula-injection escaping come from `olyvo_domain::export`; the file
    /// is a brand-new `0600` write through the single private helper, so an
    /// existing path is never overwritten. Nothing is written until the user
    /// picks a target.
    pub(super) fn export_receipt(
        &mut self,
        rows: Vec<ReceiptExportRow>,
        format: ExportFormat,
        cx: &mut Context<Self>,
    ) {
        let text = match format {
            ExportFormat::Csv => render_receipt_csv(&rows),
            ExportFormat::Markdown => render_receipt_markdown(&rows),
        };
        let directory = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let suggested = crate::infra::list_export::suggested_receipt_name(format);
        let receiver = cx.prompt_for_new_path(&directory, Some(&suggested));
        let row_count = rows.len();
        let owner = cx.entity().downgrade();
        cx.spawn(async move |_this, cx| {
            let selected = match receiver.await {
                Ok(Ok(Some(path))) => Some(path),
                _ => None,
            };
            let Some(path) = selected else {
                return;
            };
            let work = cx.background_spawn(async move {
                crate::infra::list_export::write_private(&path, &text).map(|()| path)
            });
            let result = work.await;
            let _ = owner.update(cx, |app, cx| match result {
                Ok(path) => {
                    let reveal_path = path.clone();
                    let handler: ToastActionHandler =
                        Rc::new(move |_, cx| cx.reveal_path(&reveal_path));
                    app.push_toast_with_action(
                        &format!("已导出收据（{} {} 项）", row_count, format.label()),
                        "在 Finder 中显示",
                        handler,
                        cx,
                    );
                }
                Err(_) => app.push_toast(
                    "收据导出失败：目标文件已存在或目录不可写；没有覆盖任何文件。",
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Saves the Home duplicate-candidate report through the native save panel.
    ///
    /// The rows are already privacy-safe (`views::home::duplicate_export_rows`):
    /// only the group basename, each copy's remote-relative path and its reported
    /// facts — no account name, remote name or local path. Formatting and
    /// formula-injection escaping come from `olyvo_domain::export`; the file is a
    /// brand-new `0600` write through the single private helper, so an existing
    /// path is never overwritten. Nothing is written until the user picks a
    /// target.
    pub(super) fn export_duplicate_report(
        &mut self,
        rows: Vec<DuplicateExportRow>,
        format: ExportFormat,
        cx: &mut Context<Self>,
    ) {
        let text = match format {
            ExportFormat::Csv => render_duplicate_csv(&rows),
            ExportFormat::Markdown => render_duplicate_markdown(&rows),
        };
        let directory = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let suggested = crate::infra::list_export::suggested_duplicate_report_name(format);
        let receiver = cx.prompt_for_new_path(&directory, Some(&suggested));
        let row_count = rows.len();
        let owner = cx.entity().downgrade();
        cx.spawn(async move |_this, cx| {
            let selected = match receiver.await {
                Ok(Ok(Some(path))) => Some(path),
                _ => None,
            };
            let Some(path) = selected else {
                return;
            };
            let work = cx.background_spawn(async move {
                crate::infra::list_export::write_private(&path, &text).map(|()| path)
            });
            let result = work.await;
            let _ = owner.update(cx, |app, cx| match result {
                Ok(path) => {
                    let reveal_path = path.clone();
                    let handler: ToastActionHandler =
                        Rc::new(move |_, cx| cx.reveal_path(&reveal_path));
                    app.push_toast_with_action(
                        &format!("已导出重复候选报告（{row_count} 行 {}）", format.label()),
                        "在 Finder 中显示",
                        handler,
                        cx,
                    );
                }
                Err(_) => app.push_toast(
                    "重复候选报告导出失败：目标文件已存在或目录不可写；没有覆盖任何文件。",
                    cx,
                ),
            });
        })
        .detach();
    }
}
