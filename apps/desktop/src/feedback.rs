//! One failure template for search actions and transfers.
//!
//! Every failure shown to the user answers four questions: what happened,
//! what state was preserved, what the next step is, and whether a retry can be
//! offered. Search action failures and transfer receipts share these strings,
//! so the two surfaces cannot drift into different vocabularies.
//!
//! Nothing here reads a path from the index or treats history as proof of a
//! write; the transfer side is derived from domain `TransferReceipt` evidence.

use crate::search_model::SearchNotice;
use gpui_kit::component::{ActiveTheme as _, alert::Alert, h_flex, v_flex};
use gpui_kit::*;
use olyvo_domain::{ErrorObject, FailureCause, NextStep, ReceiptSummary, TransferReceipt};

/// Localized presentation of the single error template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FailurePanel {
    pub(crate) title: SharedString,
    pub(crate) happened: SharedString,
    pub(crate) preserved: SharedString,
    pub(crate) next_step: SharedString,
    /// True only when the next step is "retry unfinished items"; the caller
    /// still re-opens the approval dialog before anything is written.
    pub(crate) retry: bool,
}

/// Transfer failure derived from a receipt's error template.
pub(crate) fn receipt_failure(receipt: &TransferReceipt) -> Option<FailurePanel> {
    let template = receipt.error_template()?;
    let object = match &template.object {
        ErrorObject::Run {
            source,
            destination,
        } => format!("{source} → {destination}"),
        ErrorObject::Item { relative_path } => relative_path.clone(),
    };
    Some(FailurePanel {
        title: SharedString::from("这次复制未完成"),
        happened: SharedString::from(format!(
            "{object}：{} {}",
            cause_label(template.cause),
            cause_explanation(template.cause)
        )),
        preserved: SharedString::from(format!("已保留：{}", summary_label(template.preserved))),
        next_step: SharedString::from(format!(
            "下一步：{}；备选：{}",
            next_step_label(template.next_step),
            next_step_label(template.secondary_step)
        )),
        retry: template.next_step == NextStep::RetryUnfinished,
    })
}

/// Search action failure. `None` for informational notices such as "path
/// copied", which are not failures.
pub(crate) fn search_failure(notice: SearchNotice) -> Option<FailurePanel> {
    match notice {
        SearchNotice::PathCopied => None,
        SearchNotice::NoDestination => Some(FailurePanel {
            title: SharedString::from("复制目标还没有准备好"),
            happened: SharedString::from(notice.message()),
            preserved: SharedString::from("已保留：没有写入任何云端文件。"),
            next_step: SharedString::from(
                "下一步：在浏览页打开双栏，并把另一栏切换到目标文件夹后重试。",
            ),
            retry: false,
        }),
        SearchNotice::ListingFailed => Some(FailurePanel {
            title: SharedString::from("无法读取云端文件夹"),
            happened: SharedString::from(notice.message()),
            preserved: SharedString::from("已保留：没有写入任何云端文件。"),
            next_step: SharedString::from("下一步：检查网络与账号授权后，重新点击“复制到目标栏”。"),
            retry: false,
        }),
        SearchNotice::Failure(failure) => Some(FailurePanel {
            title: SharedString::from("搜索操作没有开始"),
            happened: SharedString::from(notice.message()),
            preserved: SharedString::from("已保留：没有写入任何云端文件。"),
            next_step: SharedString::from(format!("下一步：{}", action_next_step(failure))),
            retry: false,
        }),
    }
}

pub(crate) fn action_next_step(failure: crate::search_model::SearchActionFailure) -> &'static str {
    use crate::search_model::SearchActionFailure;
    match failure {
        SearchActionFailure::UnsupportedAccount => {
            "暂时在 rclone 中直接操作该账号，或换一个账号搜索。"
        }
        SearchActionFailure::Missing => "重新执行搜索，确认文件仍在后再复制。",
        SearchActionFailure::KindChanged => "回到浏览页刷新该文件夹，确认类型后再复制。",
    }
}

pub(crate) fn cause_label(cause: FailureCause) -> &'static str {
    match cause {
        FailureCause::Auth => "登录已失效",
        FailureCause::Network => "网络中断",
        FailureCause::Quota => "目标空间不足",
        FailureCause::Permission => "没有写入权限",
        FailureCause::NotFound => "文件已不存在",
        FailureCause::DestinationConflict => "目标位置有冲突",
        FailureCause::Verification => "校验不一致",
        FailureCause::Unknown => "未能分类的失败",
    }
}

pub(crate) fn cause_explanation(cause: FailureCause) -> &'static str {
    match cause {
        FailureCause::Auth => "授权在复制完成前失效或被撤销。",
        FailureCause::Network => "网络中断，或无法连接存储服务。",
        FailureCause::Quota => "目标账号的空间已满。",
        FailureCause::Permission => "该账号不允许写入这个目标位置。",
        FailureCause::NotFound => "源或目标对象已经不存在。",
        FailureCause::DestinationConflict => "目标已有同名或路径冲突的项；Olyvo 不会覆盖。",
        FailureCause::Verification => "复制后的对象与源不一致。",
        FailureCause::Unknown => "存储服务报告了 Olyvo 无法分类的失败。",
    }
}

pub(crate) fn next_step_label(step: NextStep) -> &'static str {
    match step {
        NextStep::RetryUnfinished => "重试未完成项（会重新确认）",
        NextStep::Reauthorize => "重新授权账号",
        NextStep::ChooseAnotherDestination => "换一个目标文件夹",
        NextStep::Refresh => "刷新该位置",
        NextStep::ReviewReceipt => "查看逐项回执",
        NextStep::CopyDiagnostics => "复制诊断信息",
    }
}

/// Preserved-state counts, never claiming verification the receipt lacks.
pub(crate) fn summary_label(summary: ReceiptSummary) -> String {
    let mut label = format!(
        "已写入 {} 项（其中已验证 {} 项）· 跳过 {} 项 · 失败 {} 项 · 未开始 {} 项",
        summary.written(),
        summary.verified(),
        summary.skipped,
        summary.failed,
        summary.not_started
    );
    if summary.copied_unverified > 0 {
        label.push_str(&format!("；{} 个已写入项未验证", summary.copied_unverified));
    }
    label
}

/// Renders the template with the Kit Alert plus the preserved-state and
/// next-step lines. Callers pass a stable element id.
pub(crate) fn render_failure_panel(id: &'static str, panel: &FailurePanel, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .gap_1()
        .child(Alert::error(id, panel.happened.clone()).title(panel.title.clone()))
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(panel.preserved.clone()),
        )
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(panel.next_step.clone()),
        )
}

#[cfg(test)]
mod tests {
    // Explicit imports only: the parent glob imports GPUI's `test` macro,
    // which would shadow the standard `#[test]` attribute.
    use super::{next_step_label, receipt_failure, search_failure, summary_label};
    use crate::search_model::{SearchActionFailure, SearchNotice};
    use olyvo_domain::{
        CloudPath, CopyItemStatus, CopyPreviewItem, FailureCause, HashCapability, ReceiptState,
        ReceiptSummary, TransferFile, TransferManifest, TransferReceipt, VerificationLevel,
    };
    use std::collections::HashMap;

    fn receipt(state: ReceiptState, status: CopyItemStatus) -> TransferReceipt {
        let manifest = TransferManifest::new(
            CloudPath::parse("drive:docs").unwrap(),
            CloudPath::parse("backup:docs").unwrap(),
            vec![CopyPreviewItem {
                name: "a.txt".to_owned(),
                is_dir: false,
                bytes: Some(5),
            }],
            vec![TransferFile {
                relative_path: "a.txt".to_owned(),
                bytes: Some(5),
                status,
                verification: VerificationLevel::Size,
            }],
            Vec::new(),
        )
        .unwrap();
        TransferReceipt::from_manifest(
            "run-1",
            state,
            &manifest,
            HashCapability::Unavailable,
            &HashMap::new(),
        )
        .unwrap()
    }

    #[test]
    fn summary_never_promotes_unverified_writes_to_verified() {
        let label = summary_label(ReceiptSummary {
            copied_unverified: 2,
            verified_size: 1,
            verified_sha256: 0,
            skipped: 1,
            failed: 1,
            not_started: 3,
        });
        assert!(label.contains("已写入 3 项（其中已验证 1 项）"), "{label}");
        assert!(label.contains("2 个已写入项未验证"), "{label}");
        assert!(label.contains("失败 1 项"), "{label}");
        assert!(label.contains("未开始 3 项"), "{label}");
        assert!(!label.contains("100%"), "{label}");
    }

    #[test]
    fn transfer_failure_uses_the_template_and_offers_retry_only_when_safe() {
        let failed = receipt(ReceiptState::Failed, CopyItemStatus::Failed);
        let panel = receipt_failure(&failed).expect("failed run has a template");
        assert_eq!(panel.title, "这次复制未完成");
        assert!(panel.happened.contains("未能分类的失败"));
        assert!(panel.preserved.contains("失败 1 项"));
        assert!(panel.next_step.contains("重试未完成项"));
        assert!(panel.retry, "unknown failure defaults to retry unfinished");

        let completed = receipt(ReceiptState::Completed, CopyItemStatus::Copied);
        assert!(receipt_failure(&completed).is_none());
    }

    #[test]
    fn search_failures_share_the_template_and_preserve_no_write() {
        let panel = search_failure(SearchNotice::Failure(SearchActionFailure::Missing))
            .expect("missing hit is a failure");
        assert_eq!(panel.title, "搜索操作没有开始");
        assert!(panel.preserved.contains("没有写入任何云端文件"));
        assert!(panel.next_step.contains("重新执行搜索"));
        assert!(!panel.retry, "search failures retry through a fresh action");

        assert!(search_failure(SearchNotice::PathCopied).is_none());
        let listing = search_failure(SearchNotice::ListingFailed).unwrap();
        assert!(listing.next_step.contains("重新点击"));
    }

    #[test]
    fn every_next_step_has_a_user_facing_label() {
        for step in [
            olyvo_domain::NextStep::RetryUnfinished,
            olyvo_domain::NextStep::Reauthorize,
            olyvo_domain::NextStep::ChooseAnotherDestination,
            olyvo_domain::NextStep::Refresh,
            olyvo_domain::NextStep::ReviewReceipt,
            olyvo_domain::NextStep::CopyDiagnostics,
        ] {
            let label = next_step_label(step);
            assert!(!label.is_empty());
            assert!(!label.contains("_"), "{label} must not leak a token");
        }
        assert_eq!(
            FailureCause::Unknown.primary_next_step(),
            olyvo_domain::NextStep::RetryUnfinished
        );
    }
}
