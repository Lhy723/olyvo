use crate::infra::media_meta::MediaMetadata;
use crate::theme::palette::{Palette, tabular_figures};
use crate::views::sheets::preview_helpers::step_index;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::PreviewSheet;

pub(super) fn render_image_view(
    sheet: &PreviewSheet,
    local_path: PathBuf,
    meta: &MediaMetadata,
    p: &Palette,
    cx: &mut Context<PreviewSheet>,
) -> AnyElement {
    let mut pills = h_flex().w_full().flex_wrap().gap_1p5();
    if let Some(res) = meta.resolution_label() {
        pills = pills.child(meta_badge(res, p));
    }
    if let Some(cam) = meta.camera_label() {
        pills = pills.child(meta_badge(cam, p));
    }
    if let Some(dt) = &meta.taken_at {
        pills = pills.child(meta_badge(format!("拍摄 {dt}"), p));
    }
    if let Some(params) = meta.shooting_params_label() {
        pills = pills.child(meta_badge(params, p));
    }
    if let Some(gps) = &meta.gps_coords {
        pills = pills.child(meta_badge(gps.clone(), p));
    }
    let mut image = img(local_path.clone()).object_fit(ObjectFit::Contain);
    if sheet.image_actual
        && let Some((width, height)) = meta.dimensions
    {
        image = image
            .w(px(width as f32 * sheet.image_zoom))
            .h(px(height as f32 * sheet.image_zoom));
    } else {
        image = image.w_full().h_full();
    }
    let can_previous = step_index(sheet.siblings.len(), sheet.sibling_index, -1).is_some();
    let can_next = step_index(sheet.siblings.len(), sheet.sibling_index, 1).is_some();
    let image_focus = sheet.image_focus.clone();
    let toolbar = h_flex()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap_1()
        .child(
            Button::new("preview-image-prev")
                .ghost()
                .xsmall()
                .icon(IconName::ChevronLeft)
                .disabled(!can_previous)
                .accessibility_label("上一张图片")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.step_sibling(-1, cx);
                })),
        )
        .child(
            Button::new("preview-image-next")
                .ghost()
                .xsmall()
                .icon(IconName::ChevronRight)
                .disabled(!can_next)
                .accessibility_label("下一张图片")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.step_sibling(1, cx);
                })),
        )
        .child(
            Button::new("preview-image-zoom-out")
                .ghost()
                .xsmall()
                .icon(IconName::Minus)
                .accessibility_label("缩小图片")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.adjust_image_zoom(-0.25, cx);
                })),
        )
        .child(
            div()
                .text_xs()
                .font_features(tabular_figures())
                .text_color(p.text_muted)
                .child(if sheet.image_actual {
                    format!("{:.0}%", sheet.image_zoom * 100.0)
                } else {
                    "适应窗口".to_owned()
                }),
        )
        .child(
            Button::new("preview-image-zoom-in")
                .ghost()
                .xsmall()
                .icon(IconName::Plus)
                .accessibility_label("放大图片")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.adjust_image_zoom(0.25, cx);
                })),
        )
        .child(
            Button::new("preview-image-fit")
                .ghost()
                .xsmall()
                .label("适应")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.reset_image_zoom(cx);
                })),
        )
        .child(
            Button::new("preview-image-actual")
                .ghost()
                .xsmall()
                .label("1:1")
                .selected(sheet.image_actual)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_image_actual(cx);
                })),
        )
        .child(
            Button::new("preview-image-rotate-left")
                .ghost()
                .xsmall()
                .icon(IconName::RotateCcw)
                .accessibility_label("逆时针旋转 90 度")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.rotate_image(-90, cx);
                })),
        )
        .child(
            Button::new("preview-image-rotate-right")
                .ghost()
                .xsmall()
                .icon(IconName::RotateCw)
                .accessibility_label("顺时针旋转 90 度")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.rotate_image(90, cx);
                })),
        );
    v_flex()
        .w_full()
        .gap_2p5()
        .child(toolbar)
        .child(
            div()
                .id("preview-image-stage")
                .w_full()
                .h(px(380.))
                .rounded(px(10.))
                .bg(p.sidebar_bg)
                .border_1()
                .border_color(p.border)
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .track_focus(&image_focus)
                .on_click(cx.listener(move |_, _, window, cx| {
                    image_focus.focus(window, cx);
                }))
                .p_2()
                .child(image)
                .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                    let delta = match event.delta {
                        ScrollDelta::Pixels(point) => point.y / px(40.),
                        ScrollDelta::Lines(point) => point.y,
                    };
                    if delta.abs() > 0.01 {
                        this.adjust_image_zoom(-delta * 0.1, cx);
                    }
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.modifiers.secondary(cx) {
                        match event.keystroke.key.as_str() {
                            "+" | "=" => this.adjust_image_zoom(0.25, cx),
                            "-" => this.adjust_image_zoom(-0.25, cx),
                            "0" => this.reset_image_zoom(cx),
                            _ => {}
                        }
                    } else {
                        match event.keystroke.key.as_str() {
                            "left" => this.step_sibling(-1, cx),
                            "right" => this.step_sibling(1, cx),
                            _ => {}
                        }
                    }
                }))
                .with_animation(
                    "preview-image-reveal",
                    Animation::new(crate::motion::effective_duration_ms(
                        crate::motion::MICRO_MS,
                        crate::motion::effective_reduce_motion(
                            crate::infra::settings::MotionPreference::System,
                            cx.reduce_motion(),
                        ),
                    ))
                    .with_easing(gpui_kit::ease_out_quint()),
                    |el, d| el.opacity(d.clamp(0.0, 1.0)),
                ),
        )
        .when_some(sheet.image_notice.clone(), |col, notice| {
            col.child(div().text_xs().text_color(p.amber).child(notice))
        })
        .when(!meta.is_empty(), |col| col.child(pills))
        .into_any_element()
}

pub(super) fn rotate_private_copy(
    source: &Path,
    degrees: u32,
) -> Result<(PathBuf, PathBuf), String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "olyvo-preview-rotate-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).map_err(|_| "无法创建私有旋转预览目录。".to_owned())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    let target = dir.join("rotated.png");
    let output = Command::new("/usr/bin/sips")
        .args(["-r", &degrees.to_string()])
        .arg(source)
        .arg("--out")
        .arg(&target)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map_err(|_| "系统图片旋转工具不可用。".to_owned())?;
    if !output.status.success() || !target.is_file() {
        let _ = fs::remove_dir_all(&dir);
        return Err("图片旋转失败。".to_owned());
    }
    let _ = olyvo_journal::ensure_private_file_mode(&target);
    Ok((dir, target))
}

pub(super) fn meta_badge(text: String, p: &Palette) -> Div {
    div()
        .px_2()
        .py_0p5()
        .rounded(px(6.))
        .bg(p.elevated_bg)
        .border_1()
        .border_color(p.border)
        .text_xs()
        .font_features(tabular_figures())
        .text_color(p.text_muted)
        .child(text)
}
