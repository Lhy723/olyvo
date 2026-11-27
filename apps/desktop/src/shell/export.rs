//! User-triggered list export actions. Formatting stays in `olyvo-domain`;
//! this module only handles the explicit clipboard/save choice and private I/O.

use super::*;
use olyvo_domain::{ExportFormat, ExportRow, render_csv, render_markdown};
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
}
